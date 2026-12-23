#[cfg(feature = "external_syntax")]
pub mod adapter;
pub mod aggregates;
pub mod control_flow;
pub mod jsx;
pub mod patterns;
pub mod syntax;
pub mod writes;

use crate::scope::Scopes;

use syntax::{Call, ExprBuilder, Key, Member, Syntax, View};

use crate::diagnostics;
use crate::react_compiler_hir::environment::Environment;
use crate::react_compiler_hir::*;
use crate::react_compiler_utils::FxIndexMap;
use crate::scope::BindingKind as AstBindingKind;
use crate::scope::ScopeId;
use crate::scope::SymbolId;

use crate::react_compiler_lowering::hir_builder::{HirBuilder, LowerSharedState};

use oxc_allocator::Allocator;
use oxc_allocator::ArenaVec;
use oxc_ast::ast as oxc;
use oxc_diagnostics::OxcDiagnostic;
use oxc_span::Span;
use oxc_str::{Ident, JSChar, JSStr, JSStrBuilder, format_ident};
use oxc_syntax::operator::BinaryOperator;
use oxc_syntax::xml_entities::{decode_entities, decode_entity};

pub fn build_temporary_place(
    builder: &mut HirBuilder<'_, '_, impl Scopes>,
    span: Option<Span>,
) -> Place {
    let id = builder.make_temporary(span);
    Place { identifier: id, reactive: false, effect: Effect::Unknown, span }
}

/// Promote a temporary identifier to a named identifier (for destructuring).
/// Corresponds to TS `promoteTemporary(identifier)`.
pub fn promote_temporary(
    builder: &mut HirBuilder<'_, '_, impl Scopes>,
    identifier_id: IdentifierId,
) {
    let env = builder.environment_mut();
    let decl_id = env.identifiers[identifier_id].declaration_id;
    env.identifiers[identifier_id].name =
        Some(IdentifierName::Promoted(format_ident!(env.allocator, "#t{}", decl_id.index())));
}

pub fn lower_value_to_temporary<'a>(
    builder: &mut HirBuilder<'a, '_, impl Scopes>,
    value: InstructionValue<'a>,
) -> Result<Place, OxcDiagnostic> {
    // Optimization: if loading an unnamed temporary, skip creating a new instruction
    if let InstructionValue::LoadLocal { ref place, .. } = value {
        let ident = &builder.environment().identifiers[place.identifier];
        if ident.name.is_none() {
            return Ok(*place);
        }
    }
    let span = value.span().cloned();
    let place = build_temporary_place(builder, span);
    builder.push(Instruction {
        id: EvaluationOrder::UNSET,
        lvalue: place,
        value,
        span,
        effects: None,
    });
    Ok(place)
}

pub fn lower_expression_to_temporary<'a, 's, E: Syntax<'a>>(
    builder: &mut ExprBuilder<'a, 's, E>,
    expr: E,
) -> Result<Place, OxcDiagnostic> {
    let value = lower_expression(builder, expr)?;
    lower_value_to_temporary(builder, value)
}

pub fn declare_hoisted<'a>(
    builder: &mut HirBuilder<'a, '_, impl Scopes>,
    symbol: SymbolId,
    name: Ident<'a>,
    hoist_kind: InstructionKind,
    first_ref: Span,
) -> Result<(), OxcDiagnostic> {
    let ref_span = Some(first_ref);
    let identifier = builder.resolve_binding(name, symbol)?;
    let place = Place { effect: Effect::Unknown, identifier, reactive: false, span: ref_span };
    lower_value_to_temporary(
        builder,
        InstructionValue::DeclareContext {
            lvalue: LValue { kind: hoist_kind, place },
            span: ref_span,
        },
    )?;
    builder.environment_mut().add_hoisted_identifier(symbol);
    // Hoisted identifiers also become context identifiers (matching TS addHoistedIdentifier)
    builder.add_context_identifier(symbol);
    Ok(())
}

pub type LowerInnerResult<'a> = Result<HirFunction<'a>, OxcDiagnostic>;

pub fn lower_context<'a>(
    builder: &mut HirBuilder<'a, '_, impl Scopes>,
) -> Result<ArenaVec<'a, Place>, OxcDiagnostic> {
    let alloc = builder.environment().allocator;
    // Build context places from the captured refs without cloning `context_map`.
    let context_len = builder.context().len();
    let mut context = ArenaVec::with_capacity_in(context_len, &alloc);
    for idx in 0..context_len {
        let (&symbol_id, &ctx_span) = builder.context().get_index(idx).unwrap();
        let identifier = builder
            .resolve_binding(builder.scope().symbol_ident_in(symbol_id, alloc), symbol_id)?;
        context.push(Place {
            identifier,
            effect: Effect::Unknown,
            reactive: false,
            span: ctx_span,
        });
    }

    Ok(context)
}

pub fn lower_implicit_return<'a, 's, E: Syntax<'a>>(
    builder: &mut ExprBuilder<'a, 's, E>,
    expr: E,
) -> Result<(), OxcDiagnostic> {
    let fallthrough = builder.reserve(BlockKind::Block);
    let value = lower_expression_to_temporary(builder, expr)?;
    builder.terminate_with_continuation(
        Terminal::Return {
            value,
            return_variant: ReturnVariant::Implicit,
            id: EvaluationOrder::UNSET,
            span: None,
            effects: None,
        },
        fallthrough,
    );
    Ok(())
}

pub struct FunctionHeader<'a> {
    pub span: Span,
    pub body_span: Option<Span>,
    pub id: Option<Ident<'a>>,
    pub id_span: Option<Span>,
    pub self_binding: Option<Place>,
    pub is_top_level: bool,
    pub hir_params: ArenaVec<'a, ParamPattern>,
    pub context: ArenaVec<'a, Place>,
    pub generator: bool,
    pub is_async: bool,
    pub directives: ArenaVec<'a, FunctionDirective<'a>>,
}

pub fn finish_function<'a>(
    mut builder: HirBuilder<'a, '_, impl Scopes>,
    header: FunctionHeader<'a>,
) -> LowerInnerResult<'a> {
    let FunctionHeader {
        span,
        body_span,
        id,
        id_span,
        self_binding,
        is_top_level,
        hir_params,
        context,
        generator,
        is_async,
        directives,
    } = header;
    // Emit final Return(Void, undefined)
    let undefined_value =
        InstructionValue::Primitive { value: PrimitiveValue::Undefined, span: None };
    let return_value = lower_value_to_temporary(&mut builder, undefined_value)?;
    builder.terminate_with_void_return(return_value);

    // Build the HIR
    let has_outer_lexical_reference = builder.has_outer_lexical_reference();
    let (hir_body, instructions, env) = builder.build()?;
    let instructions = ArenaVec::from_iter_in(instructions, &env.allocator);

    // Create the returns place
    let returns =
        crate::react_compiler_lowering::hir_builder::create_temporary_place(env, Some(span));

    Ok(HirFunction {
        span: Some(span),
        body_span,
        id,
        id_span,
        self_binding,
        name_hint: None,
        fn_type: if is_top_level { env.fn_type } else { ReactFunctionType::Other },
        params: hir_params,
        returns,
        context,
        has_outer_lexical_reference,
        body: hir_body,
        instructions,
        generator,
        is_async,
        is_memo_callback: false,
        preserve_memo_callback_scope: false,
        directives,
        aliasing_effects: None,
    })
}

// =============================================================================
// lower_expression / lower_statement — Stage 1a skeleton catch-all arms.
//
// Arms are ported incrementally from `git show HEAD:.../build_hir.rs` + the
// convert-ast reference. Until an arm lands, the catch-all bails to an undefined
// primitive / no-op so the crate compiles and the differential green-set grows.
// =============================================================================

// =============================================================================
// lower_identifier
// =============================================================================

/// Resolve an identifier to a Place. Local/context identifiers return a Place
/// referencing the binding; globals/imports emit a LoadGlobal. AST-agnostic.
pub fn lower_identifier<'a>(
    builder: &mut HirBuilder<'a, '_, impl Scopes>,
    name: Ident<'a>,
    span: Span,
    symbol: Option<SymbolId>,
) -> Result<Place, OxcDiagnostic> {
    let binding = builder.resolve_identifier(name, span, symbol)?;
    match binding {
        VariableBinding::Identifier { identifier, .. } => {
            Ok(Place { identifier, effect: Effect::Unknown, reactive: false, span: Some(span) })
        }
        _ => {
            let non_local_binding = match binding {
                VariableBinding::Global { name } => {
                    match name.as_str() {
                        "eval" => builder.record_error(diagnostics::unsupported_eval(span))?,
                        "arguments" => {
                            builder
                                .record_error(diagnostics::unsupported_implicit_arguments(span))?;
                        }
                        _ => {}
                    }
                    NonLocalBinding::Global { name }
                }
                VariableBinding::ImportDefault { name, module } => {
                    NonLocalBinding::ImportDefault { name, module }
                }
                VariableBinding::ImportSpecifier { name, module, imported } => {
                    NonLocalBinding::ImportSpecifier { name, module, imported }
                }
                VariableBinding::ImportNamespace { name, module } => {
                    NonLocalBinding::ImportNamespace { name, module }
                }
                VariableBinding::ModuleLocal { name } => NonLocalBinding::ModuleLocal { name },
                VariableBinding::Identifier { .. } => unreachable!(),
            };
            let instr_value =
                InstructionValue::LoadGlobal { binding: non_local_binding, span: Some(span) };
            lower_value_to_temporary(builder, instr_value)
        }
    }
}

pub fn convert_unary_operator(op: oxc_syntax::operator::UnaryOperator) -> UnaryOperator {
    use oxc_syntax::operator::UnaryOperator as O;
    match op {
        O::UnaryNegation => UnaryOperator::Minus,
        O::UnaryPlus => UnaryOperator::Plus,
        O::LogicalNot => UnaryOperator::Not,
        O::BitwiseNot => UnaryOperator::BitwiseNot,
        O::Typeof => UnaryOperator::TypeOf,
        O::Void => UnaryOperator::Void,
        O::Delete => unreachable!("delete is handled in the UnaryExpression arm"),
    }
}

enum MemberProperty<'a> {
    Literal(PropertyLiteral<'a>),
    Computed(Place),
}

struct LoweredMemberExpression<'a> {
    object: Place,
    property: MemberProperty<'a>,
    computed: bool,
    property_span: Option<Span>,
    value: InstructionValue<'a>,
}

/// Lower a member access (oxc's Static / Computed / PrivateField variants) into a
/// receiver place + property + load value.
fn lower_member_expression<'a, 's, M: Member<'a>>(
    builder: &mut ExprBuilder<'a, 's, M::Expr>,
    member: M,
) -> Result<LoweredMemberExpression<'a>, OxcDiagnostic> {
    lower_member_expression_impl(builder, member, None)
}

/// The longest member expression chain the compiler lowers. Each member's
/// dependency path extends its object's, so later passes take quadratic time
/// and memory in the chain length. Longer chains come from generated code; the
/// function is left as written, as Babel does once its stack runs out.
const MAX_MEMBER_CHAIN_LENGTH: usize = 500;

/// Lower the object of `member` to a temporary. A member chain `a.b.c` is
/// walked iteratively rather than recursing once per member, so long
/// generated chains cannot overflow the stack.
fn lower_member_object<'a, 's, M: Member<'a>>(
    builder: &mut ExprBuilder<'a, 's, M::Expr>,
    member: M,
) -> Result<Place, OxcDiagnostic> {
    let mut chain = Vec::new();
    let mut object = member.object();
    while let Some(inner) = object.member() {
        if chain.len() + 1 == MAX_MEMBER_CHAIN_LENGTH {
            return Err(diagnostics::todo_member_expression_chain_too_long(
                member.member_span(),
                MAX_MEMBER_CHAIN_LENGTH,
            ));
        }
        chain.push(inner);
        object = inner.object();
    }
    let mut place = lower_expression_to_temporary(builder, object)?;
    for inner in chain.into_iter().rev() {
        let lowered = lower_member_expression_impl(builder, inner, Some(place))?;
        place = lower_value_to_temporary(builder, lowered.value)?;
    }
    Ok(place)
}

fn lower_member_expression_impl<'a, 's, M: Member<'a>>(
    builder: &mut ExprBuilder<'a, 's, M::Expr>,
    member: M,
    lowered_object: Option<Place>,
) -> Result<LoweredMemberExpression<'a>, OxcDiagnostic> {
    let object = match lowered_object {
        Some(object) => object,
        None => lower_member_object(builder, member)?,
    };
    lower_member_key(builder, member, object, None)
}

fn lower_member_key<'a, 's, M: Member<'a>>(
    builder: &mut ExprBuilder<'a, 's, M::Expr>,
    member: M,
    object: Place,
    reuse: Option<bool>,
) -> Result<LoweredMemberExpression<'a>, OxcDiagnostic> {
    let span = Some(member.member_span());
    match member.key() {
        Key::Static(name, property_span) => {
            let property_span = Some(property_span);
            let prop_literal = PropertyLiteral::String(name);
            let value = InstructionValue::PropertyLoad {
                object,
                property: prop_literal,
                computed: false,
                property_span,
                span,
            };
            Ok(LoweredMemberExpression {
                object,
                property: MemberProperty::Literal(prop_literal),
                computed: false,
                property_span,
                value,
            })
        }
        Key::Computed(key) => {
            // A numeric computed index is treated as a PropertyLoad (matches TS).
            if let View::Number(n, key_span) = key.view() {
                let property_span = Some(key_span);
                let prop_literal = PropertyLiteral::Number(FloatValue::new(n));
                let value = InstructionValue::PropertyLoad {
                    object,
                    property: prop_literal,
                    computed: true,
                    property_span,
                    span,
                };
                return Ok(LoweredMemberExpression {
                    object,
                    property: MemberProperty::Literal(prop_literal),
                    computed: true,
                    property_span,
                    value,
                });
            }
            let property = match reuse {
                Some(capture) => writes::lower_reused_operand(builder, key, capture)?,
                None => lower_expression_to_temporary(builder, key)?,
            };
            let value = InstructionValue::ComputedLoad { object, property, span };
            Ok(LoweredMemberExpression {
                object,
                property: MemberProperty::Computed(property),
                computed: true,
                property_span: property.span,
                value,
            })
        }
        Key::Private(_) => {
            // TODO(stage1a-arms): private field access needs a private-name property
            // load + OriginalNode bail; defer to a later batch.
            builder.record_error(if reuse.is_some() {
                diagnostics::todo_build_hir_lower_member_expression_handle_private_field_property_2(
                    span,
                )
            } else {
                diagnostics::todo_build_hir_lower_member_expression_handle_private_field_property(
                    span,
                )
            })?;
            Ok(LoweredMemberExpression {
                object,
                property: MemberProperty::Literal(PropertyLiteral::String(Ident::empty())),
                computed: false,
                property_span: None,
                value: InstructionValue::Primitive { value: PrimitiveValue::Undefined, span },
            })
        }
    }
}

/// Lower the `import` keyword callee of an `ImportExpression`. The original Babel
/// path treats this as the `Import` node, which bails (records an error) and
/// returns an undefined primitive that is then loaded to a temporary.
pub fn lower_import_keyword_to_temporary(
    builder: &mut HirBuilder<'_, '_, impl Scopes>,
    span: &Option<Span>,
) -> Result<Place, OxcDiagnostic> {
    builder.record_error(
        diagnostics::todo_build_hir_lower_expression_handle_import_expressions(*span),
    )?;
    lower_value_to_temporary(
        builder,
        InstructionValue::Primitive { value: PrimitiveValue::Undefined, span: *span },
    )
}

/// Lower a `PrivateName` operand (e.g. the left side of `#f in obj`). The original
/// Babel path bails (records an error) and returns an undefined primitive that is
/// then loaded to a temporary.
pub fn lower_private_name_to_temporary(
    builder: &mut HirBuilder<'_, '_, impl Scopes>,
    span: oxc_span::Span,
) -> Result<Place, OxcDiagnostic> {
    let span = Some(span);
    builder.record_error(
        diagnostics::todo_build_hir_lower_expression_handle_private_name_expressions(span),
    )?;
    lower_value_to_temporary(
        builder,
        InstructionValue::Primitive { value: PrimitiveValue::Undefined, span },
    )
}

/// Coarse classification of an oxc TS type, mirroring `lower_type_annotation`
/// (array / primitive / everything else).
pub fn classify_ts_type(ty: &oxc::TSType) -> crate::react_compiler_hir::RawTypeCategory {
    use crate::react_compiler_hir::RawTypeCategory;
    match ty {
        oxc::TSType::TSArrayType(_) => RawTypeCategory::Array,
        oxc::TSType::TSTypeReference(r) => match &r.type_name {
            oxc::TSTypeName::IdentifierReference(id) if id.name == "Array" => {
                RawTypeCategory::Array
            }
            _ => RawTypeCategory::Other,
        },
        oxc::TSType::TSBooleanKeyword(_)
        | oxc::TSType::TSNullKeyword(_)
        | oxc::TSType::TSNumberKeyword(_)
        | oxc::TSType::TSStringKeyword(_)
        | oxc::TSType::TSSymbolKeyword(_)
        | oxc::TSType::TSUndefinedKeyword(_)
        | oxc::TSType::TSVoidKeyword(_) => RawTypeCategory::Primitive,
        _ => RawTypeCategory::Other,
    }
}

/// Type casts carry syntax for codegen. Only the fallback category
/// allocates a fresh type variable, which affects subsequent HIR IDs.
pub fn lower_cast<'a, 's, E: Syntax<'a>>(
    builder: &mut ExprBuilder<'a, 's, E>,
    expression: E,
    span: Span,
    category: RawTypeCategory,
    cast: impl FnOnce(&'a Allocator) -> TypeCast<'a>,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let value = lower_expression_to_temporary(builder, expression)?;
    if category == RawTypeCategory::Other {
        builder.make_type();
    }
    Ok(InstructionValue::TypeCastExpression {
        value,
        cast: cast(builder.environment().allocator),
        span: Some(span),
    })
}

/// Bind `value` to a promoted temporary so that codegen emits it as a
/// declaration at this point instead of inlining it at each use.
fn bind_temporary(
    builder: &mut HirBuilder<'_, '_, impl Scopes>,
    kind: InstructionKind,
    value: Place,
    span: Option<Span>,
) -> Result<Place, OxcDiagnostic> {
    let binding = build_temporary_place(builder, span);
    promote_temporary(builder, binding.identifier);
    lower_value_to_temporary(
        builder,
        InstructionValue::StoreLocal { lvalue: LValue { kind, place: binding }, value, span },
    )?;
    Ok(binding)
}

fn lower_arguments<'a, 's, E: Syntax<'a>>(
    builder: &mut ExprBuilder<'a, 's, E>,
    args: E::Args,
) -> Result<ArenaVec<'a, PlaceOrSpread>, OxcDiagnostic> {
    let alloc = builder.environment().allocator;
    let mut result = ArenaVec::new_in(&alloc);
    for (expr, spread) in E::arguments(args) {
        let place = lower_expression_to_temporary(builder, expr)?;
        result.push(match spread {
            Some(span) => PlaceOrSpread::Spread(SpreadPattern { place, span: Some(span) }),
            None => PlaceOrSpread::Place(place),
        });
    }
    Ok(result)
}

/// Result of resolving an identifier for assignment.
pub enum IdentifierForAssignment<'a> {
    Place(Place),
    Global { name: Ident<'a> },
}

/// Resolve an identifier as an assignment target. AST-agnostic. Returns None if
/// the binding could not be found (error recorded).
pub fn lower_identifier_for_assignment<'a>(
    builder: &mut HirBuilder<'a, '_, impl Scopes>,
    span: Span,
    ident_span: Span,
    kind: InstructionKind,
    name: Ident<'a>,
    symbol: Option<SymbolId>,
) -> Result<Option<IdentifierForAssignment<'a>>, OxcDiagnostic> {
    let mut binding = builder.resolve_identifier(name, ident_span, symbol)?;
    if !matches!(binding, VariableBinding::Identifier { .. })
        && kind != InstructionKind::Reassign
        && let Some(symbol_id) =
            builder.scope().find_binding_in_descendants(name.as_str(), builder.function_scope())
    {
        let bk = crate::react_compiler_lowering::convert_binding_kind(
            &builder.scope().binding_kind(symbol_id),
        );
        let identifier = builder.resolve_binding_with_span(name, symbol_id, Some(ident_span))?;
        binding = VariableBinding::Identifier { identifier, binding_kind: bk };
    }
    match binding {
        VariableBinding::Identifier { identifier, binding_kind, .. } => {
            if kind != InstructionKind::Reassign {
                builder.set_identifier_declaration_span(identifier, ident_span);
            }
            if binding_kind == BindingKind::Const && kind == InstructionKind::Reassign {
                let declaration_span =
                    symbol.and_then(|symbol_id| builder.declaration_span(symbol_id));
                builder.record_error(diagnostics::const_reassignment(
                    name.as_str(),
                    span,
                    declaration_span,
                ))?;
                return Ok(None);
            }
            Ok(Some(IdentifierForAssignment::Place(Place {
                identifier,
                effect: Effect::Unknown,
                reactive: false,
                span: Some(span),
            })))
        }
        VariableBinding::Global { name: gname } => {
            if kind == InstructionKind::Reassign {
                Ok(Some(IdentifierForAssignment::Global { name: gname }))
            } else {
                builder.record_error(diagnostics::invariant_could_not_find_binding_declaration(
                    span,
                ))?;
                Ok(None)
            }
        }
        _ => {
            if kind == InstructionKind::Reassign {
                Ok(Some(IdentifierForAssignment::Global { name }))
            } else {
                builder.record_error(
                    diagnostics::invariant_could_not_find_binding_declaration_2(span),
                )?;
                Ok(None)
            }
        }
    }
}

/// The style of assignment (used internally by the lower-assignment helpers).
/// Mirrors the original `AssignmentStyle`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AssignmentStyle {
    /// Assignment via `=`
    Assignment,
    /// Destructuring assignment
    Destructure,
}

/// Lower the default-value ternary `value === undefined ? default : value` into a
/// fresh temporary and return it. Shared by the `AssignmentPattern` arm and by the
/// default-parameter (`FormalParameter.initializer`) lowering, which in Babel was a
/// single `AssignmentPattern` param node.
pub fn lower_default_to_temp<'a, 's, S: Scopes>(
    builder: &mut HirBuilder<'a, 's, S>,
    pat_span: Span,
    default: impl FnOnce(&mut HirBuilder<'a, 's, S>) -> Result<Place, OxcDiagnostic>,
    value: Place,
) -> Result<Place, OxcDiagnostic> {
    let temp = build_temporary_place(builder, Some(pat_span));

    let test_block = builder.reserve(BlockKind::Value);
    let continuation_block = builder.reserve(builder.current_block_kind());
    let continuation_id = continuation_block.id;

    let temp_consequent = temp;
    let consequent = builder.try_enter(BlockKind::Value, |builder, _| {
        let default_value = default(builder)?;
        lower_value_to_temporary(
            builder,
            InstructionValue::StoreLocal {
                lvalue: LValue { place: temp_consequent, kind: InstructionKind::Const },
                value: default_value,
                span: Some(pat_span),
            },
        )?;
        Ok(Terminal::Goto {
            block: continuation_id,
            variant: GotoVariant::Break,
            id: EvaluationOrder::UNSET,
            span: Some(pat_span),
        })
    });

    let temp_alternate = temp;
    let value_alternate = value;
    let alternate = builder.try_enter(BlockKind::Value, |builder, _| {
        lower_value_to_temporary(
            builder,
            InstructionValue::StoreLocal {
                lvalue: LValue { place: temp_alternate, kind: InstructionKind::Const },
                value: value_alternate,
                span: Some(pat_span),
            },
        )?;
        Ok(Terminal::Goto {
            block: continuation_id,
            variant: GotoVariant::Break,
            id: EvaluationOrder::UNSET,
            span: Some(pat_span),
        })
    });

    builder.terminate_with_continuation(
        Terminal::Ternary {
            test: test_block.id,
            fallthrough: continuation_id,
            id: EvaluationOrder::UNSET,
            span: Some(pat_span),
        },
        test_block,
    );

    let undef = lower_value_to_temporary(
        builder,
        InstructionValue::Primitive { value: PrimitiveValue::Undefined, span: Some(pat_span) },
    )?;
    let test = lower_value_to_temporary(
        builder,
        InstructionValue::BinaryExpression {
            left: value,
            operator: BinaryOperator::StrictEquality,
            right: undef,
            span: Some(pat_span),
        },
    )?;
    builder.terminate_with_continuation(
        Terminal::Branch {
            test,
            consequent: consequent?,
            alternate: alternate?,
            fallthrough: continuation_id,
            id: EvaluationOrder::UNSET,
            span: Some(pat_span),
        },
        continuation_block,
    );

    Ok(temp)
}

/// True if any node in the receiver spine carries `optional == true`.
///
/// Mirrors `convert_ast::expr_contains_optional`: in oxc a chain like `a?.b.c` is
/// a single `ChainExpression` where each member/call carries its own `.optional`
/// flag, so a node "is in optional context" iff itself or anything deeper in its
/// receiver spine is optional. This is the predicate Babel used to decide whether
/// a node became `Optional{Member,Call}Expression` (vs a plain member/call).
pub fn expr_contains_optional<'a>(mut expr: impl Syntax<'a>) -> bool {
    loop {
        expr = match expr.view() {
            View::Call(c) if !c.optional => c.callee,
            View::Member(m) if !m.optional() => m.object(),
            View::Member(_) | View::Call(_) => return true,
            // Non-null assertions preserve the optional chain, parentheses end it.
            View::NonNull(inner) => inner,
            _ => return false,
        };
    }
}

/// Lower an expression that appears as a callee/object inside a chain (or wrapped
/// by a chain-context `TSNonNullExpression`), as an `InstructionValue`.
///
/// Faithful to the original: Babel's regular `lower_expression` routed
/// `OptionalMemberExpression`/`OptionalCallExpression` into the optional impls and
/// `TSNonNullExpression` by recursing into its inner expression, while everything
/// else went through normal lowering. The oxc equivalent uses `expr_contains_optional`
/// to detect optional-context member/call nodes.
pub fn lower_chain_subexpr<'a, 's, E: Syntax<'a>>(
    builder: &mut ExprBuilder<'a, 's, E>,
    mut expr: E,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    while let View::NonNull(inner) = expr.view() {
        expr = inner;
    }
    match expr.view() {
        View::Member(member) if expr_contains_optional(expr) => {
            let place = lower_optional_member_expression_impl(builder, member, None)?.1;
            Ok(InstructionValue::LoadLocal { span: place.span, place })
        }
        View::Call(call) if expr_contains_optional(expr) => {
            lower_optional_call_expression_impl(builder, call, None)
        }
        _ => lower_expression(builder, expr),
    }
}

/// Returns `(object, value_place)`. The `value_place` holds the result temporary;
/// the top-level caller wraps it in `LoadLocal`. `member` is one of the three oxc
/// member variants. `parent_alternate` threads the shared null/undefined block so a
/// chain only creates one alternate at the first `?.`.
pub fn lower_optional_member_expression_impl<'a, 's, M: Member<'a>>(
    builder: &mut ExprBuilder<'a, 's, M::Expr>,
    member: M,
    parent_alternate: Option<BlockId>,
) -> Result<(Place, Place), OxcDiagnostic> {
    let optional = member.optional();
    let span = Some(member.member_span());
    let place = build_temporary_place(builder, span);
    let continuation_block = builder.reserve(builder.current_block_kind());
    let continuation_id = continuation_block.id;
    let consequent = builder.reserve(BlockKind::Value);

    // Block to evaluate if the receiver is null/undefined — sets result to undefined.
    // Only create an alternate when first entering an optional subtree.
    let alternate = if let Some(parent_alt) = parent_alternate {
        Ok(parent_alt)
    } else {
        builder.try_enter(BlockKind::Value, |builder, _block_id| {
            let temp = lower_value_to_temporary(
                builder,
                InstructionValue::Primitive { value: PrimitiveValue::Undefined, span },
            )?;
            lower_value_to_temporary(
                builder,
                InstructionValue::StoreLocal {
                    lvalue: LValue { kind: InstructionKind::Const, place },
                    value: temp,
                    span,
                },
            )?;
            Ok(Terminal::Goto {
                block: continuation_id,
                variant: GotoVariant::Break,
                id: EvaluationOrder::UNSET,
                span,
            })
        })
    }?;

    let object_expr = member.object();
    let mut object: Option<Place> = None;
    let test_block = builder.try_enter(BlockKind::Value, |builder, _block_id| {
        object = Some(match object_expr.view() {
            View::Member(inner) if expr_contains_optional(object_expr) => {
                lower_optional_member_expression_impl(builder, inner, Some(alternate))?.1
            }
            View::Call(call) if expr_contains_optional(object_expr) => {
                let value = lower_optional_call_expression_impl(builder, call, Some(alternate))?;
                lower_value_to_temporary(builder, value)?
            }
            View::NonNull(_) => {
                let value = lower_chain_subexpr(builder, object_expr)?;
                lower_value_to_temporary(builder, value)?
            }
            _ => lower_expression_to_temporary(builder, object_expr)?,
        });
        let test_place = *object.as_ref().unwrap();
        Ok(Terminal::Branch {
            test: test_place,
            consequent: consequent.id,
            alternate,
            fallthrough: continuation_id,
            id: EvaluationOrder::UNSET,
            span,
        })
    });

    let obj = object.unwrap();

    // Block to evaluate if the receiver is non-null/undefined.
    builder.try_enter_reserved(consequent, |builder| {
        let lowered = lower_member_expression_impl(builder, member, Some(obj))?;
        let temp = lower_value_to_temporary(builder, lowered.value)?;
        lower_value_to_temporary(
            builder,
            InstructionValue::StoreLocal {
                lvalue: LValue { kind: InstructionKind::Const, place },
                value: temp,
                span,
            },
        )?;
        Ok(Terminal::Goto {
            block: continuation_id,
            variant: GotoVariant::Break,
            id: EvaluationOrder::UNSET,
            span,
        })
    })?;

    builder.terminate_with_continuation(
        Terminal::Optional {
            optional,
            test: test_block?,
            fallthrough: continuation_id,
            id: EvaluationOrder::UNSET,
            span,
        },
        continuation_block,
    );

    Ok((obj, place))
}

/// Lower an oxc optional `CallExpression` (a call link inside a `ChainExpression`).
/// `parent_alternate` threads the shared null/undefined block.
pub fn lower_optional_call_expression_impl<'a, 's, E: Syntax<'a>>(
    builder: &mut ExprBuilder<'a, 's, E>,
    call: Call<'a, E>,
    parent_alternate: Option<BlockId>,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let span = Some(call.span);
    let place = build_temporary_place(builder, span);
    let continuation_block = builder.reserve(builder.current_block_kind());
    let continuation_id = continuation_block.id;
    let consequent = builder.reserve(BlockKind::Value);

    let alternate = if let Some(parent_alt) = parent_alternate {
        Ok(parent_alt)
    } else {
        builder.try_enter(BlockKind::Value, |builder, _block_id| {
            let temp = lower_value_to_temporary(
                builder,
                InstructionValue::Primitive { value: PrimitiveValue::Undefined, span },
            )?;
            lower_value_to_temporary(
                builder,
                InstructionValue::StoreLocal {
                    lvalue: LValue { kind: InstructionKind::Const, place },
                    value: temp,
                    span,
                },
            )?;
            Ok(Terminal::Goto {
                block: continuation_id,
                variant: GotoVariant::Break,
                id: EvaluationOrder::UNSET,
                span,
            })
        })
    }?;

    // Track callee info for building the call in the consequent block.
    enum CalleeInfo {
        CallExpression { callee: Place },
        MethodCall { receiver: Place, property: Place },
    }

    let mut callee_info: Option<CalleeInfo> = None;

    let test_block = builder.try_enter(BlockKind::Value, |builder, _block_id| {
        // A non-null assertion around a member preserves the method receiver.
        // For a wrapped call, lower_chain_subexpr starts its own optional subtree.
        let mut inner = call.callee;
        while let View::NonNull(expr) = inner.view() {
            inner = expr;
        }
        callee_info = Some(if let Some(member) = inner.member() {
            let (receiver, property) = if expr_contains_optional(inner) {
                lower_optional_member_expression_impl(builder, member, Some(alternate))?
            } else {
                let lowered = lower_member_expression(builder, member)?;
                (lowered.object, lower_value_to_temporary(builder, lowered.value)?)
            };
            CalleeInfo::MethodCall { receiver, property }
        } else {
            let value = match call.callee.view() {
                View::Call(nested) if expr_contains_optional(call.callee) => {
                    lower_optional_call_expression_impl(builder, nested, Some(alternate))?
                }
                View::NonNull(_) => lower_chain_subexpr(builder, inner)?,
                _ => lower_expression(builder, call.callee)?,
            };
            CalleeInfo::CallExpression { callee: lower_value_to_temporary(builder, value)? }
        });

        let test_place = match callee_info.as_ref().unwrap() {
            CalleeInfo::CallExpression { callee } => *callee,
            CalleeInfo::MethodCall { property, .. } => *property,
        };

        Ok(Terminal::Branch {
            test: test_place,
            consequent: consequent.id,
            alternate,
            fallthrough: continuation_id,
            id: EvaluationOrder::UNSET,
            span,
        })
    });

    // Block to evaluate if the callee is non-null/undefined.
    builder.try_enter_reserved(consequent, |builder| {
        let args = lower_arguments::<E>(builder, call.args)?;
        let temp = build_temporary_place(builder, span);

        match callee_info.as_ref().unwrap() {
            CalleeInfo::CallExpression { callee } => {
                builder.push(Instruction {
                    id: EvaluationOrder::UNSET,
                    lvalue: temp,
                    value: InstructionValue::CallExpression { callee: *callee, args, span },
                    span,
                    effects: None,
                });
            }
            CalleeInfo::MethodCall { receiver, property } => {
                builder.push(Instruction {
                    id: EvaluationOrder::UNSET,
                    lvalue: temp,
                    value: InstructionValue::MethodCall {
                        receiver: *receiver,
                        property: *property,
                        args,
                        span,
                    },
                    span,
                    effects: None,
                });
            }
        }

        lower_value_to_temporary(
            builder,
            InstructionValue::StoreLocal {
                lvalue: LValue { kind: InstructionKind::Const, place },
                value: temp,
                span,
            },
        )?;
        Ok(Terminal::Goto {
            block: continuation_id,
            variant: GotoVariant::Break,
            id: EvaluationOrder::UNSET,
            span,
        })
    })?;

    builder.terminate_with_continuation(
        Terminal::Optional {
            optional: call.optional,
            test: test_block?,
            fallthrough: continuation_id,
            id: EvaluationOrder::UNSET,
            span,
        },
        continuation_block,
    );

    Ok(InstructionValue::LoadLocal { place, span: place.span })
}

pub fn store_function_declaration<'a>(
    builder: &mut HirBuilder<'a, '_, impl Scopes>,
    binding: VariableBinding<'a>,
    is_context: bool,
    name: Ident<'a>,
    fn_place: Place,
    span: Span,
) -> Result<(), OxcDiagnostic> {
    match binding {
        VariableBinding::Identifier { identifier, .. } => {
            // Don't override the identifier's declaration span here.
            // For function redeclarations (e.g., `function x() {} function x() {}`),
            // the identifier's span should remain the first declaration's span,
            // which was already set during define_binding.
            // Use the full function declaration span for the Place,
            // matching the TS behavior where lowerAssignment uses stmt.node.span
            let place =
                Place { identifier, reactive: false, effect: Effect::Unknown, span: Some(span) };
            if is_context {
                lower_value_to_temporary(
                    builder,
                    InstructionValue::StoreContext {
                        lvalue: LValue { kind: InstructionKind::Function, place },
                        value: fn_place,
                        span: Some(span),
                    },
                )?;
            } else {
                lower_value_to_temporary(
                    builder,
                    InstructionValue::StoreLocal {
                        lvalue: LValue { kind: InstructionKind::Function, place },
                        value: fn_place,
                        span: Some(span),
                    },
                )?;
            }
        }
        _ => {
            builder.record_error(diagnostics::missing_function_declaration_binding(&name, span))?;
        }
    }
    Ok(())
}

/// All nested functions inherit the parent context and share the component's
/// identifier table. Keep capture ordering and registration independent of AST shape.
pub fn lower_nested<'a>(
    parent: &mut HirBuilder<'a, '_, impl Scopes>,
    function_scope: ScopeId,
    lower: impl FnOnce(
        &mut Environment<'a>,
        &mut LowerSharedState<'a>,
        FxIndexMap<SymbolId, Option<Span>>,
    ) -> LowerInnerResult<'a>,
) -> Result<LoweredFunction, OxcDiagnostic> {
    let context = parent.identifier_spans().captured_context_for(function_scope, parent.context());
    let (env, shared) = parent.split_for_nested();
    let hir = lower(env, shared, context)?;
    if hir.has_outer_lexical_reference {
        parent.note_outer_lexical_reference();
    }
    Ok(LoweredFunction { func: parent.environment_mut().add_function(hir) })
}

fn read_identifier<'a>(
    builder: &mut HirBuilder<'a, '_, impl Scopes>,
    name: Ident<'a>,
    loc: Span,
    symbol: Option<SymbolId>,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let span = Some(loc);
    let place = lower_identifier(builder, name, loc, symbol)?;
    if builder.is_context_identifier(symbol) {
        Ok(InstructionValue::LoadContext { place, span, is_compound_assignment_result: false })
    } else {
        Ok(InstructionValue::LoadLocal { place, span })
    }
}

pub fn lower_expression<'a, 's, E: Syntax<'a>>(
    builder: &mut ExprBuilder<'a, 's, E>,
    expr: E,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    match expr.view() {
        View::Identifier(name, loc, reference) => {
            read_identifier(builder, name, loc, builder.scope().resolve(reference))
        }
        View::Number(n, span) => Ok(InstructionValue::Primitive {
            value: PrimitiveValue::Number(FloatValue::new(n)),
            span: Some(span),
        }),
        View::Binary(left, operator, right, span) => {
            let left = lower_expression_to_temporary(builder, left)?;
            let right = lower_expression_to_temporary(builder, right)?;
            Ok(InstructionValue::BinaryExpression { operator, left, right, span: Some(span) })
        }
        View::Member(member) if expr.is_chain() => {
            let place = lower_optional_member_expression_impl(builder, member, None)?.1;
            Ok(InstructionValue::LoadLocal { span: place.span, place })
        }
        View::Call(call) if expr.is_chain() => {
            lower_optional_call_expression_impl(builder, call, None)
        }
        View::Member(member) => Ok(lower_member_expression(builder, member)?.value),
        View::Call(call) => {
            let span = Some(call.span);
            if let Some(member) = call.callee.member() {
                let lowered = lower_member_expression(builder, member)?;
                let property = lower_value_to_temporary(builder, lowered.value)?;
                let args = lower_arguments::<E>(builder, call.args)?;
                Ok(InstructionValue::MethodCall { receiver: lowered.object, property, args, span })
            } else {
                let callee = lower_expression_to_temporary(builder, call.callee)?;
                let args = lower_arguments::<E>(builder, call.args)?;
                Ok(InstructionValue::CallExpression { callee, args, span })
            }
        }
        View::Paren(inner) | View::NonNull(inner) => lower_expression(builder, inner),
        View::Other => expr.lower_other(builder),
    }
}

pub fn lower_name_assignment<'a, 's, E: Syntax<'a>>(
    builder: &mut ExprBuilder<'a, 's, E>,
    name: Ident<'a>,
    ident_span: Span,
    reference: E::Reference,
    right: E,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let symbol = builder.scope().resolve(reference);
    let value = lower_expression_to_temporary(builder, right)?;
    let span = Some(ident_span);
    let store = match builder.resolve_identifier(name, ident_span, symbol)? {
        VariableBinding::Identifier { identifier, binding_kind } => {
            if binding_kind == BindingKind::Const {
                builder.record_error(diagnostics::const_reassignment(
                    name.as_str(),
                    ident_span,
                    symbol.and_then(|s| builder.declaration_span(s)),
                ))?;
                return Ok(InstructionValue::Primitive { value: PrimitiveValue::Undefined, span });
            }
            let place = Place { identifier, reactive: false, effect: Effect::Unknown, span };
            let lvalue = LValue { kind: InstructionKind::Reassign, place };
            if builder.is_context_identifier(symbol) {
                InstructionValue::StoreContext { lvalue, value, span }
            } else {
                InstructionValue::StoreLocal { lvalue, value, span }
            }
        }
        _ => InstructionValue::StoreGlobal { name, value, span },
    };
    let place = lower_value_to_temporary(builder, store)?;
    Ok(InstructionValue::LoadLocal { place, span: place.span })
}

/// Lower an `AssignmentExpression`. Faithful translation of the original
/// `Expression::AssignmentExpression` arm, adapted to oxc's `AssignmentTarget`
/// split. `=` handles identifier / member / destructuring targets; compound
/// operators (`+=` etc.) handle identifier / member targets and bail on patterns.
/// Split JSX text on line endings, handling `\r\n`, `\n`, and `\r`.
///
/// Each line is returned with the byte length of its line terminator,
/// so callers can track byte offsets into the original text.
fn split_line_endings(chars: &[JSChar]) -> Vec<(&[JSChar], usize)> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\r' {
            let terminator_len = if chars.get(i + 1).is_some_and(|&c| c == '\n') { 2 } else { 1 };
            lines.push((&chars[start..i], terminator_len));
            i += terminator_len;
            start = i;
        } else if chars[i] == '\n' {
            lines.push((&chars[start..i], 1));
            i += 1;
            start = i;
        } else {
            i += 1;
        }
    }
    lines.push((&chars[start..], 0));
    lines
}

/// Trims whitespace according to the JSX spec.
/// Implementation ported from Babel's cleanJSXElementLiteralChild.
///
/// Operates on JavaScript code points so decoded lone surrogates are retained.
/// Returns the trimmed text and the byte offset of its first retained character within `original`.
fn trim_jsx_text<'a>(original: JSStr<'a>, allocator: &'a Allocator) -> Option<(JSStr<'a>, usize)> {
    let is_blank = |c: JSChar| c == ' ' || c == '\t';

    // Split on \r\n, \n, or \r to handle all line ending styles (matching TS split(/\r\n|\n|\r/))
    let chars: Vec<JSChar> = original.chars().collect();
    let lines = split_line_endings(&chars);

    // NOTE: when builder.fbt_depth > 0, the TS skips whitespace trimming entirely.
    // That check is handled by the caller (lower_jsx_element) before calling this function.

    let mut last_non_empty_line = 0;
    for (i, (line, _)) in lines.iter().enumerate() {
        if line.iter().any(|&c| !is_blank(c)) {
            last_non_empty_line = i;
        }
    }

    // The builder and the offset of the first retained character, created on the first retained
    // line, so whitespace-only text reserves no arena memory.
    let mut retained: Option<(JSStrBuilder<'a>, usize)> = None;
    let mut line_offset = 0;

    for (i, (line, terminator_len)) in lines.iter().enumerate() {
        let is_first_line = i == 0;
        let is_last_line = i == lines.len() - 1;
        let is_last_non_empty_line = i == last_non_empty_line;

        // Rendered whitespace tabs count as spaces below.
        let mut start = 0;
        let mut end = line.len();

        // Trim whitespace touching a newline (leading whitespace on non-first lines)
        if !is_first_line {
            while start < end && is_blank(line[start]) {
                start += 1;
            }
        }

        // Trim whitespace touching an endline (trailing whitespace on non-last lines)
        if !is_last_line {
            while end > start && is_blank(line[end - 1]) {
                end -= 1;
            }
        }

        if start < end {
            // Trimmed characters are spaces and tabs, one byte each.
            let (str, _) = retained.get_or_insert_with(|| {
                (JSStrBuilder::with_capacity_in(original.len(), &allocator), line_offset + start)
            });
            for &c in &line[start..end] {
                // Replace rendered whitespace tabs with spaces
                str.push_js_char(if c == '\t' { JSChar::from(' ') } else { c });
            }
            if !is_last_non_empty_line {
                str.push(' ');
            }
        }

        line_offset += line.iter().copied().map(JSChar::len_bytes).sum::<usize>() + terminator_len;
    }

    retained.map(|(str, offset)| (str.into_js_str(), offset))
}

fn source_offset_for_decoded_jsx_text(source: &str, target_offset: usize) -> usize {
    // Decoded entities can make a byte offset in the normalized value differ
    // from the corresponding offset in the raw JSX source.
    if target_offset == 0 || !source.contains('&') {
        return target_offset;
    }

    let mut source_offset = 0;
    let mut decoded_offset = 0;
    // Whether the previous decoded entity was a leading surrogate that a directly following
    // trailing surrogate would complete into one supplementary character.
    let mut pending_lead = false;

    while decoded_offset < target_offset && source_offset < source.len() {
        let remaining = &source[source_offset..];
        if let Some(entity) = remaining.strip_prefix('&')
            && let Some(end) = entity.find(';')
        {
            let word = &entity[..end];
            if !word.contains('&')
                && let Some(decoded) = decode_entity(word)
            {
                let point = decoded.to_u32();
                let is_trail = (0xDC00..=0xDFFF).contains(&point);
                // A completed pair is four bytes, of which three were counted for the lead.
                let decoded_len = if pending_lead && is_trail { 1 } else { decoded.len_bytes() };
                pending_lead = (0xD800..=0xDBFF).contains(&point);
                if decoded_offset + decoded_len > target_offset {
                    return source_offset;
                }
                decoded_offset += decoded_len;
                source_offset += end + 2;
                continue;
            }
        }

        pending_lead = false;
        let char_len = remaining.chars().next().unwrap().len_utf8();
        decoded_offset += char_len;
        source_offset += char_len;
    }

    source_offset
}

/// Decode XML/HTML entities in JSX text (`&amp;` → `&`, `&gt;` → `>`, `&#123;`
/// → `{`, `&#x1F600;` → emoji, …) so the lowered JSX text/attribute value matches
/// Babel's decoded text. oxc keeps JSX text raw in the AST.
/// Unrecognized `&…;` sequences are kept verbatim.
/// Only lowercase `&#x` selects hexadecimal, matching Babel.
/// Numeric references can name lone surrogates, so the result is a [`JSStr`].
/// Text without entities is borrowed without copying.
fn decode_jsx_entities<'a>(s: &'a str, allocator: &'a Allocator) -> JSStr<'a> {
    let mut decoded = None;
    decode_entities(s, &mut decoded, s.len(), allocator);
    decoded.map_or_else(|| JSStr::from(s), JSStrBuilder::into_js_str)
}
