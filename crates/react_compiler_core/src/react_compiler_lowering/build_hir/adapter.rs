//! Function and statement helpers for borrowed frontend adapters.

use super::control_flow::Statement;
use super::patterns::{Assignment, Name, Target};
use super::*;
use crate::EnvironmentConfig;
use crate::react_compiler_hir::environment::CompiledEnvironmentTemplate;
use crate::react_compiler_lowering::identifier_loc_index::IdentifierLocIndex;
use oxc_span::GetSpan;
use rustc_hash::FxHashSet;

/// Directives are part of a function's prologue, even when the parser
/// represents them as ordinary string expression statements.
pub trait BodyStatement<'a>: Statement<'a> {
    fn directive(self) -> Result<Option<FunctionDirective<'a>>, OxcDiagnostic>;
}

pub enum Parameter<P> {
    Pattern(P),
    Rest(P, Span),
    JsxDefault(P, P, Span),
}

pub enum Body<E, B> {
    Block(B, Span),
    Expression(E),
}

pub struct Function<'a, E, P, B> {
    pub name: Option<(Ident<'a>, Span)>,
    pub self_symbol: Option<SymbolId>,
    pub is_async: bool,
    pub generator: bool,
    pub span: Span,
    pub scope: ScopeId,
    pub params: P,
    pub body: Body<E, B>,
}

pub struct Context<'a> {
    pub env: Environment<'a>,
    shared: LowerSharedState<'a>,
    locations: IdentifierLocIndex,
}

impl<'a> Context<'a> {
    pub fn new(allocator: &'a Allocator) -> Self {
        let template =
            CompiledEnvironmentTemplate::for_file(EnvironmentConfig::default(), allocator, false);
        Self::from_template(allocator, &template)
    }

    /// Share a file's configuration and registries across independent root arenas.
    pub fn from_template(
        allocator: &'a Allocator,
        template: &CompiledEnvironmentTemplate<'a>,
    ) -> Self {
        let mut env = Environment::from_template(allocator, template);
        env.fn_type = ReactFunctionType::Component;
        env.allow_outer_lexical_outlining = true;
        Self {
            env,
            shared: LowerSharedState::new(FxHashSet::default()),
            locations: IdentifierLocIndex::default(),
        }
    }

    pub fn declaration(&mut self, symbol: SymbolId, span: Span) {
        self.locations.decl_spans.entry(symbol).or_insert(span);
    }

    /// Record the first reference to a binding for one enclosing function.
    pub fn capture(&mut self, scope: ScopeId, symbol: SymbolId, span: Span, mutable: bool) {
        self.locations.captures_by_fn.entry(scope).or_default().push((
            symbol,
            span.start,
            Some(span),
        ));
        if mutable {
            self.shared.context_identifiers.insert(symbol);
        }
    }

    pub fn lower<'s, E, P, B, T>(
        &'s mut self,
        scopes: &'s E::Scopes<'s>,
        f: Function<'a, E, P, B>,
    ) -> LowerInnerResult<'a>
    where
        E: Syntax<'a>,
        P: IntoIterator<Item = Parameter<T>>,
        T: Target<'a, Expr = E>,
        B: IntoIterator<Item: BodyStatement<'a, Expr = E>>,
    {
        // Match the nested parameter bailout in native lowering. This
        // context runs in compile mode, with captures supplied by the adapter.
        if self.shared.context_identifiers.iter().any(|&id| {
            scopes.binding_kind(id) == AstBindingKind::Param && scopes.symbol_scope(id) != f.scope
        }) {
            self.env.skip_compilation_reason.get_or_insert("Nested mutable parameter capture");
        }
        let builder = HirBuilder::new(
            &mut self.env,
            scopes,
            &mut self.shared,
            f.scope,
            f.scope,
            FxIndexMap::default(),
            None,
            &self.locations,
        );
        lower_body(builder, f)
    }
}

fn declare<'a>(
    builder: &mut HirBuilder<'a, '_, impl Scopes>,
    binding: Name<'a>,
    span: Span,
) -> Result<Place, OxcDiagnostic> {
    let VariableBinding::Identifier { identifier, .. } =
        builder.resolve_identifier(binding.name, binding.span, binding.symbol)?
    else {
        return Err(diagnostics::missing_parameter_binding(binding.name.as_str(), binding.span));
    };
    builder.set_identifier_declaration_span(identifier, binding.span);
    Ok(Place { identifier, effect: Effect::Unknown, reactive: false, span: Some(span) })
}

/// Borrow the parent's environment and binding table for one nested function.
fn lower_closure<'a, S: Scopes>(
    parent: &mut HirBuilder<'a, '_, S>,
    function_scope: ScopeId,
    lower: impl FnOnce(HirBuilder<'a, '_, S>) -> LowerInnerResult<'a>,
) -> Result<LoweredFunction, OxcDiagnostic> {
    let scope = parent.scope();
    let locations = parent.identifier_spans();
    let component = parent.component_scope();
    lower_nested(parent, function_scope, |env, shared, context| {
        lower(HirBuilder::new(
            env,
            scope,
            shared,
            function_scope,
            component,
            context,
            None,
            locations,
        ))
    })
}

pub fn lower_method<'a, 's, E: Syntax<'a>>(
    parent: &mut ExprBuilder<'a, 's, E>,
    key: ObjectPropertyKey<'a>,
    scope: ScopeId,
    span: Span,
    lower: impl FnOnce(HirBuilder<'a, '_, E::Scopes<'s>>) -> LowerInnerResult<'a>,
) -> Result<aggregates::Property<'a, E>, OxcDiagnostic> {
    let func = lower_closure(parent, scope, lower)?;
    Ok(aggregates::Property::Lowered(aggregates::method(parent, key, span, func)?))
}

pub fn lower_function_value<'a, S: Scopes>(
    parent: &mut HirBuilder<'a, '_, S>,
    function_scope: ScopeId,
    span: Span,
    name: Option<(Ident<'a>, Span)>,
    expr_type: FunctionExpressionType,
    lower: impl FnOnce(HirBuilder<'a, '_, S>) -> LowerInnerResult<'a>,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let lowered_func = lower_closure(parent, function_scope, lower)?;
    let (name, name_span) = name.unzip();
    Ok(InstructionValue::FunctionExpression {
        name,
        name_span,
        name_hint: None,
        span: Some(span),
        lowered_func,
        expr_type,
    })
}

pub fn function_declaration<'a>(
    builder: &mut HirBuilder<'a, '_, impl Scopes>,
    scope: ScopeId,
    id: Name<'a>,
    span: Span,
    value: InstructionValue<'a>,
) -> Result<(), OxcDiagnostic> {
    let place = lower_value_to_temporary(builder, value)?;
    let symbol = builder.get_function_declaration_binding(scope, id.name.as_str()).or(id.symbol);
    let binding = builder.resolve_identifier(id.name, id.span, symbol)?;
    store_function_declaration(
        builder,
        binding,
        builder.is_context_identifier(symbol),
        id.name,
        place,
        span,
    )
}

pub fn lower_body<'a, 's, E, P, B, T>(
    mut builder: ExprBuilder<'a, 's, E>,
    f: Function<'a, E, P, B>,
) -> LowerInnerResult<'a>
where
    E: Syntax<'a>,
    P: IntoIterator<Item = Parameter<T>>,
    T: Target<'a, Expr = E>,
    B: IntoIterator<Item: BodyStatement<'a, Expr = E>>,
{
    let alloc = builder.environment().allocator;
    let context = lower_context(&mut builder)?;
    let self_binding = if let (Some((name, span)), Some(symbol)) = (f.name, f.self_symbol) {
        let identifier = builder.resolve_binding_with_span(name, symbol, Some(span))?;
        Some(Place { identifier, effect: Effect::Unknown, reactive: false, span: Some(span) })
    } else {
        None
    };
    let mut params = ArenaVec::new_in(&alloc);
    for param in f.params {
        let param = match param {
            Parameter::JsxDefault(_, original, _)
                if builder.environment().output_mode
                    == crate::react_compiler_hir::environment::OutputMode::Lint =>
            {
                Parameter::Pattern(original)
            }
            other => other,
        };
        let (path, span, place) = match param {
            Parameter::Pattern(path) => {
                let span = path.loc();
                if let Some(id) = path.identifier(&builder) {
                    let loc = id.span;
                    params.push(ParamPattern::Place(declare(&mut builder, id, loc)?));
                    continue;
                }
                let place = build_temporary_place(&mut builder, Some(span));
                promote_temporary(&mut builder, place.identifier);
                params.push(ParamPattern::Place(Place { span: None, ..place }));
                (path, span, place)
            }
            Parameter::JsxDefault(path, _, span) => {
                builder
                    .environment_mut()
                    .skip_compilation_reason
                    .get_or_insert("JSX parameter default");
                let place = build_temporary_place(&mut builder, Some(span));
                promote_temporary(&mut builder, place.identifier);
                params.push(ParamPattern::Place(Place { span: None, ..place }));
                (path, span, place)
            }
            Parameter::Rest(path, span) => {
                let place = build_temporary_place(&mut builder, Some(span));
                params.push(ParamPattern::Spread(SpreadPattern { place, span: Some(span) }));
                (path, span, place)
            }
        };
        path.lower(
            &mut builder,
            Assignment {
                span,
                kind: InstructionKind::Let,
                value: place,
                style: AssignmentStyle::Destructure,
            },
        )?;
    }
    let mut directives = ArenaVec::new_in(&alloc);
    let body_span = match f.body {
        Body::Block(statements, span) => {
            let mut prologue = true;
            for stmt in statements {
                if prologue {
                    if let Some(directive) = stmt.directive()? {
                        directives.push(directive);
                        continue;
                    }
                    prologue = false;
                }
                stmt.lower(&mut builder, None)?;
            }
            Some(span)
        }
        Body::Expression(expr) => {
            lower_implicit_return(&mut builder, expr)?;
            None
        }
    };
    let (id, id_span) = f.name.unzip();
    let is_top_level = f.scope == builder.component_scope();
    finish_function(
        builder,
        FunctionHeader {
            span: f.span,
            body_span,
            id,
            id_span,
            self_binding,
            is_top_level,
            hir_params: params,
            context,
            generator: f.generator,
            is_async: f.is_async,
            directives,
        },
    )
}

pub fn hoist<'a>(
    builder: &mut HirBuilder<'a, '_, impl Scopes>,
    symbol: SymbolId,
    first_ref: Span,
) -> Result<(), OxcDiagnostic> {
    let name = builder.scope().symbol_ident_in(symbol, builder.environment().allocator);
    let kind = match builder.scope().binding_kind(symbol) {
        AstBindingKind::Hoisted => InstructionKind::HoistedFunction,
        AstBindingKind::Let => InstructionKind::HoistedLet,
        AstBindingKind::Const | AstBindingKind::Var => InstructionKind::HoistedConst,
        _ => return Err(OxcDiagnostic::error("Unsupported hoisted binding")),
    };
    declare_hoisted(builder, symbol, name, kind, first_ref)
}

pub fn local<'a, 's, P: Target<'a>>(
    builder: &mut ExprBuilder<'a, 's, P::Expr>,
    path: P,
    kind: AstBindingKind,
    span: Span,
    init: Option<P::Expr>,
) -> Result<(), OxcDiagnostic> {
    let kind = match kind {
        AstBindingKind::Let => InstructionKind::Let,
        AstBindingKind::Const if init.is_some() => InstructionKind::Const,
        _ => return Err(OxcDiagnostic::error("Invalid local binding")),
    };
    if let Some(init) = init {
        let value = lower_expression_to_temporary(builder, init)?;
        path.lower(builder, Assignment { span, kind, value, style: AssignmentStyle::Destructure })?;
    } else {
        let Some(id) = path.identifier(builder) else {
            return Err(OxcDiagnostic::error("Expected initializer for binding pattern"));
        };
        let captured = builder.is_context_identifier(id.symbol);
        let loc = id.span;
        let place = declare(builder, id, loc)?;
        let lvalue = LValue { place, kind };
        let span = Some(loc);
        let declaration = if captured {
            InstructionValue::DeclareContext { lvalue, span }
        } else {
            InstructionValue::DeclareLocal { lvalue, span }
        };
        lower_value_to_temporary(builder, declaration)?;
    }
    Ok(())
}

// Both parsers read the same source file. The range identifies the
// complete preserved declaration, including opaque enum initializers.
impl std::fmt::Debug for PreservedEnum<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Oxc(node) => node.span.fmt(f),
            Self::Frontend(span) => span.fmt(f),
        }
    }
}

pub fn using_declaration(builder: &mut HirBuilder<'_, '_, impl Scopes>) {
    builder
        .environment_mut()
        .skip_compilation_reason
        .get_or_insert("using or await using declaration");
}

pub fn enum_declaration(
    builder: &mut HirBuilder<'_, '_, impl Scopes>,
    span: Span,
    skip: bool,
) -> Result<(), OxcDiagnostic> {
    if skip {
        builder
            .environment_mut()
            .skip_compilation_reason
            .get_or_insert("TypeScript enum scope or capture");
    }
    lower_value_to_temporary(
        builder,
        InstructionValue::TSEnumDeclaration {
            declaration: PreservedEnum::Frontend(span),
            span: Some(span),
        },
    )?;
    Ok(())
}

/// An assertion on an identifier assignment uses the wrapper's span
/// for the store and the inner name for resolution.
pub fn typed_assignment<'a, 's, E: Syntax<'a>>(
    builder: &mut ExprBuilder<'a, 's, E>,
    id: Name<'a>,
    span: Span,
    right: E,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let value = lower_expression_to_temporary(builder, right)?;
    let place = Assignment {
        span,
        kind: InstructionKind::Reassign,
        value,
        style: AssignmentStyle::Destructure,
    }
    .name(builder, id)?
    .unwrap_or(value);
    Ok(InstructionValue::LoadLocal { place, span: place.span })
}

// Compare annotations by their position in the same source, cast form
// and HIR category. Native node IDs and AST debug formats are parser-specific.
impl std::fmt::Debug for TypeCast<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (annotation, category, satisfies) = match *self {
            Self::As(t) | Self::Satisfies(t) => {
                (t.span(), classify_ts_type(t), matches!(self, Self::Satisfies(_)))
            }
            Self::Frontend { annotation, category, satisfies } => (annotation, category, satisfies),
        };
        f.debug_struct(if satisfies { "Satisfies" } else { "As" })
            .field("annotation", &annotation)
            .field("category", &category)
            .finish()
    }
}

pub fn unsafe_reorderable(
    builder: &mut HirBuilder<'_, '_, impl Scopes>,
    kind: &str,
    loc: Span,
) -> Result<(), OxcDiagnostic> {
    builder.record_error(diagnostics::unsafe_reorderable_expression(kind, loc))
}

/// Syntax for which the compiler records a diagnostic and continues with
/// an undefined value. Class diagnostics cover only the keyword and name.
pub enum UnsupportedExpression {
    Yield,
    NewTarget,
    Class(Option<u32>),
    Super,
    This,
}

pub fn unsupported_expression<'a>(
    builder: &mut HirBuilder<'a, '_, impl Scopes>,
    kind: UnsupportedExpression,
    loc: Span,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let span = Some(loc);
    builder.record_error(match kind {
        UnsupportedExpression::Yield => diagnostics::todo_build_hir_lower_expression_handle_yield_expression_expressions(span),
        UnsupportedExpression::NewTarget => diagnostics::todo_build_hir_lower_expression_handle_meta_property_expressions_other_than_import_meta(span),
        UnsupportedExpression::Class(name_end) => {
            let end = name_end.unwrap_or_else(|| loc.start.saturating_add(5).min(loc.end));
            diagnostics::todo_build_hir_lower_expression_handle_class_expression_expressions(Some(Span::new(loc.start,end)))
        }
        UnsupportedExpression::Super => diagnostics::todo_build_hir_lower_expression_handle_super_expressions(span),
        UnsupportedExpression::This => diagnostics::todo_build_hir_lower_expression_handle_this_expression_expressions(span),
    })?;
    Ok(InstructionValue::Primitive { value: PrimitiveValue::Undefined, span })
}

pub fn invalid_delete<'a>(
    builder: &mut HirBuilder<'a, '_, impl Scopes>,
    loc: Span,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let span = Some(loc);
    builder.record_error(diagnostics::syntax_only_object_properties_can_deleted(span))?;
    Ok(InstructionValue::Primitive { value: PrimitiveValue::Undefined, span })
}

pub fn dynamic_import<'a, 's, E: Syntax<'a>>(
    builder: &mut ExprBuilder<'a, 's, E>,
    args: E::Args,
    span: Span,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let callee =
        lower_import_keyword_to_temporary(builder, &Some(Span::new(span.start, span.start + 6)))?;
    let args = lower_arguments::<E>(builder, args)?;
    Ok(InstructionValue::CallExpression { callee, args, span: Some(span) })
}

pub fn type_cast<'a, 's, E: Syntax<'a>>(
    builder: &mut ExprBuilder<'a, 's, E>,
    expression: E,
    span: Span,
    annotation: Span,
    category: RawTypeCategory,
    satisfies: bool,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    lower_cast(builder, expression, span, category, |_| TypeCast::Frontend {
        annotation,
        category,
        satisfies,
    })
}

pub fn expression_value<'a, 's, E: Syntax<'a>>(
    builder: &mut ExprBuilder<'a, 's, E>,
    expr: E,
) -> Result<Place, OxcDiagnostic> {
    lower_expression_to_temporary(builder, expr)
}

pub fn bind_value<'a, 's, P: Target<'a>>(
    builder: &mut ExprBuilder<'a, 's, P::Expr>,
    path: P,
    span: Span,
    value: Place,
) -> Result<Option<Place>, OxcDiagnostic> {
    path.lower(
        builder,
        Assignment { span, kind: InstructionKind::Let, value, style: AssignmentStyle::Assignment },
    )
}

/// The assignment expression evaluates its RHS exactly once, before any stores.
pub fn reassign<'a, 's, P: Target<'a>>(
    builder: &mut ExprBuilder<'a, 's, P::Expr>,
    target: P,
    rhs: P::Expr,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let value = lower_expression_to_temporary(builder, rhs)?;
    let place = target
        .lower(
            builder,
            Assignment {
                span: target.loc(),
                kind: InstructionKind::Reassign,
                value,
                style: AssignmentStyle::Destructure,
            },
        )?
        .unwrap_or(value);
    Ok(InstructionValue::LoadLocal { place, span: place.span })
}

impl Assignment {
    pub fn is_reassignment(self) -> bool {
        self.kind == InstructionKind::Reassign
    }

    /// A mixed assignment must read all values into temporaries before
    /// committing writes. Check identifiers in source order, as in OXC.
    pub fn direct_target<'a>(
        self,
        builder: &mut HirBuilder<'a, '_, impl Scopes>,
        id: Name<'a>,
        shorthand: bool,
    ) -> Result<bool, OxcDiagnostic> {
        if !shorthand && builder.is_context_identifier(id.symbol) {
            return Ok(false);
        }
        Ok(matches!(
            builder.resolve_identifier(id.name, id.span, id.symbol)?,
            VariableBinding::Identifier { .. }
        ))
    }
}

// Parser adapters supply byte ranges. Keep diagnostic construction, severity
// and labels identical to native lowering.
pub mod syntax_diagnostics {
    pub use crate::diagnostics::{
        invariant_build_hir_lower_assignment_could_not_find_binding_declaration as catch_binding,
        todo_build_hir_lower_assignment_handle_computed_properties_object_pattern as computed_binding,
        todo_build_hir_lower_assignment_handle_computed_properties_object_pattern_2 as computed_assignment,
        todo_build_hir_lower_statement_handle_non_variable_initialization_statement as for_initializer,
        todo_build_hir_lower_statement_handle_try_statement_finalizer_finally_clause as finally_clause,
        todo_build_hir_lower_statement_handle_var_kinds_variable_declaration as var_declaration,
        todo_unsupported_key_type_object_expression as invalid_key, unsupported_inline_class,
        unsupported_object_method, unsupported_object_pattern_rest, unsupported_with_statement,
    };
}

/// Without a catch, OXC reserves the continuation but analyzes the two
/// blocks in sequence for linting. No optimization can use this partial CFG.
pub fn try_without_catch(
    builder: &mut HirBuilder<'_, '_, impl Scopes>,
    start: u32,
    finally: Span,
) -> Result<(), OxcDiagnostic> {
    builder.reserve(BlockKind::Block);
    builder.record_error(
        diagnostics::todo_build_hir_lower_statement_handle_try_statement_without_catch_clause(
            Some(Span::new(start, start + 3)),
            Some(finally),
        ),
    )
}

pub fn assign_iteration_value<'a, 's, P: Target<'a>>(
    builder: &mut ExprBuilder<'a, 's, P::Expr>,
    target: P,
    span: Span,
    value: Place,
) -> Result<Option<Place>, OxcDiagnostic> {
    target.lower(
        builder,
        Assignment {
            span,
            kind: InstructionKind::Reassign,
            value,
            style: AssignmentStyle::Assignment,
        },
    )
}
