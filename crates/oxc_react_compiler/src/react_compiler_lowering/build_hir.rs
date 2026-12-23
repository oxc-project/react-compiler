mod control_flow;
mod jsx;
mod patterns;
mod syntax;
use control_flow::OxcStatement;
use react_compiler_core::frontend::ExprBuilder;
use react_compiler_core::react_compiler_lowering::build_hir::*;
use syntax::{OxcExpr, OxcMember};

use crate::diagnostics;
use crate::react_compiler_hir::environment::{Environment, OutputMode};
use crate::react_compiler_hir::*;
use crate::scope::BindingKind as AstBindingKind;
use crate::scope::DeclKind;
use crate::scope::ScopeId;
use crate::scope::ScopeKind;
use crate::scope::ScopeResolver;
use crate::scope::SymbolId;
use react_compiler_core::{FxIndexMap, frontend::FxIndexSet};
use rustc_hash::FxHashSet;

use oxc_allocator::ArenaVec;
use oxc_allocator::CloneIn;
use oxc_ast::ast as oxc;
use oxc_ast::ast::BinaryOperator;
use oxc_ast_visit::Visit;
use oxc_diagnostics::OxcDiagnostic;
use oxc_ecmascript::BoundNames;
use oxc_span::{GetSpan, Span};
use oxc_str::{Ident, Str, static_ident};

use crate::react_compiler_lowering::FunctionNode;
use crate::react_compiler_lowering::find_context_identifiers::build_lowering_indices;
use crate::react_compiler_lowering::hir_builder::{LowerSharedState, is_always_reserved_word};
use crate::react_compiler_lowering::identifier_loc_index::IdentifierLocIndex;

type HirBuilder<'a, 's> = react_compiler_core::react_compiler_lowering::hir_builder::HirBuilder<
    'a,
    's,
    ScopeResolver<'s>,
>;
fn validate_ts_this_parameter(
    scope: &ScopeResolver<'_>,
    function_scope: ScopeId,
) -> Result<(), OxcDiagnostic> {
    let Some(symbol_id) = scope.get_binding(function_scope, "this") else {
        return Ok(());
    };
    if matches!(scope.binding_kind(symbol_id), AstBindingKind::Param) {
        return Err(diagnostics::reserved_identifier("this", Some(scope.symbol_span(symbol_id))));
    }
    Ok(())
}

// =============================================================================
// Block bindings
// =============================================================================

fn is_binding_in_block_direct_statements(
    declaration_start: Option<u32>,
    stmts: &[oxc::Statement],
) -> bool {
    let decl_start = match declaration_start {
        Some(pos) => pos,
        None => return false,
    };
    for stmt in stmts {
        if matches!(
            stmt,
            oxc::Statement::VariableDeclaration(_)
                | oxc::Statement::FunctionDeclaration(_)
                | oxc::Statement::ClassDeclaration(_)
        ) {
            let span = stmt.span();
            if decl_start >= span.start && decl_start < span.end {
                return true;
            }
        }
    }
    false
}

// =============================================================================
// Statement position helpers
// =============================================================================

fn statement_start(stmt: &oxc::Statement) -> Option<u32> {
    Some(stmt.span().start)
}

fn statement_end(stmt: &oxc::Statement) -> Option<u32> {
    Some(stmt.span().end)
}

/// Resolve a declaration identifier to its symbol.
///
/// Prefer the identifier's semantic identity because function and catch bodies
/// may store direct lexical declarations in a child block scope. Fall back to
/// the current scope's binding map if semantic identity is unavailable.
fn resolve_declared_binding(
    id: &oxc::BindingIdentifier,
    scope_id: ScopeId,
    scope: &ScopeResolver<'_>,
) -> Option<SymbolId> {
    id.symbol_id.get().or_else(|| scope.get_binding(scope_id, id.name.as_str()))
}

/// Collect symbols declared by a binding pattern.
fn collect_binding_names_from_pattern(
    pattern: &oxc::BindingPattern,
    scope_id: ScopeId,
    scope: &ScopeResolver<'_>,
    out: &mut FxHashSet<SymbolId>,
) {
    pattern.bound_names(&mut |id| {
        if let Some(symbol_id) = resolve_declared_binding(id, scope_id, scope) {
            out.insert(symbol_id);
        }
    });
}

// =============================================================================
// lower_block_statement (with hoisting)
// =============================================================================

/// Lower the `finally` block of a `try` statement after the rest of it. The
/// `finally` clause is not supported, so the function is not compiled, but lint
/// rules still need to see the values the block uses.
fn lower_finally_block<'a>(
    builder: &mut HirBuilder<'a, '_>,
    try_stmt: &oxc::TryStatement<'a>,
    parent_scope: Option<ScopeId>,
) -> Result<(), OxcDiagnostic> {
    if let Some(finalizer) = &try_stmt.finalizer {
        lower_block_statement(builder, &finalizer.body, finalizer.scope_id.get(), parent_scope)?;
    }
    Ok(())
}

/// Hoist forward references to block-scoped bindings before lowering statements.
fn lower_block_statement<'a>(
    builder: &mut HirBuilder<'a, '_>,
    statements: &[oxc::Statement<'a>],
    block_scope: Option<ScopeId>,
    parent_scope: Option<ScopeId>,
) -> Result<(), OxcDiagnostic> {
    lower_block_statement_inner(builder, statements, block_scope, None, parent_scope)?;
    Ok(())
}

fn lower_block_statement_with_scope<'a>(
    builder: &mut HirBuilder<'a, '_>,
    statements: &[oxc::Statement<'a>],
    scope_override: ScopeId,
) -> Result<(), OxcDiagnostic> {
    lower_block_statement_inner(builder, statements, None, Some(scope_override), None)?;
    Ok(())
}

fn lower_block_statement_inner<'a>(
    builder: &mut HirBuilder<'a, '_>,
    statements: &[oxc::Statement<'a>],
    block_scope: Option<ScopeId>,
    scope_override: Option<ScopeId>,
    parent_scope: Option<ScopeId>,
) -> Result<(), OxcDiagnostic> {
    use crate::scope::BindingKind as AstBindingKind;

    // Look up the block's scope to identify hoistable bindings. Use the scope
    // override when provided (for function body blocks that share the function's
    // scope); otherwise the block's own `scope_id` cell.
    let block_scope_id = scope_override.or(block_scope);

    let scope_id = match block_scope_id {
        Some(id) => id,
        None => {
            for body_stmt in statements {
                lower_statement(builder, body_stmt, None, parent_scope)?;
            }
            return Ok(());
        }
    };

    // Without any nested function inside the compiled function, neither
    // `FunctionDeclaration` (`AstBindingKind::Hoisted`) nor nested-function
    // forward references can exist, so hoisting is a guaranteed no-op.
    if !builder.identifier_spans().has_nested_functions() {
        for body_stmt in statements {
            lower_statement(builder, body_stmt, None, Some(scope_id))?;
        }
        return Ok(());
    }

    // Collect hoistable bindings from this scope AND direct child block scopes.
    // In Babel, a function body BlockStatement shares the function's scope, so
    // all bindings (var, const, let) are in one scope. But our scope extraction
    // may split them: function scope has params/var, child block scope has const/let.
    // Including child block scope bindings matches TS behavior where
    // stmt.scope.bindings includes all bindings accessible in the block.
    //
    // IMPORTANT: Only include bindings whose declaration falls within THIS block's
    // statement range. Bindings declared in nested blocks (e.g., inside an `if`
    // branch) should NOT be hoisted at the parent level — they'll be handled when
    // that nested block is recursively lowered. This prevents DeclareContext from
    // being emitted before an `if` terminal for variables declared within the branch.
    let scope = builder.scope();
    // Keep short candidate lists inline. Only resolve names and declaration
    // positions for bindings actually referenced before their declaration.
    let hoistable: smallvec::SmallVec<[(SymbolId, AstBindingKind); 4]> = scope
        .bindings_with_child_blocks(scope_id)
        .filter_map(|sid| {
            // Type-only symbols (type parameters, interfaces, pure type aliases)
            // are not part of Babel's `scope.bindings`, so its hoisting analysis
            // never treats a pure-type-position reference to one as a
            // referenced-before-declared use. OXC does give them a symbol, so
            // without this guard a generic function that mentions its own type
            // parameter `T` inside a nested function over-bails with
            // "Unsupported declaration type for hoisting". See
            // `ScopeResolver::is_type_only_binding`.
            if scope.is_type_only_binding(sid) || scope.is_ambient_binding(sid) {
                return None;
            }
            let kind = scope.binding_kind(sid);
            if matches!(kind, AstBindingKind::Param | AstBindingKind::Module)
                || matches!(
                    scope.decl_kind(sid),
                    // Unlike the TS implementation, don't hoist catch parameters. They are
                    // already initialized, so hoisting can turn a local into a context mid-block.
                    DeclKind::CatchClause
                        | DeclKind::FunctionExpression
                        | DeclKind::TSTypeAliasDeclaration
                        | DeclKind::TSEnumDeclaration
                )
            {
                return None;
            }
            Some((sid, kind))
        })
        .collect();

    if hoistable.is_empty() {
        // No hoistable bindings, just lower statements normally
        for body_stmt in statements {
            lower_statement(builder, body_stmt, None, Some(scope_id))?;
        }
        return Ok(());
    }

    let has_any_hoisted_fn =
        hoistable.iter().any(|(_, kind)| matches!(kind, AstBindingKind::Hoisted));

    // Track which bindings have been "declared" (their declaration statement has been seen)
    let mut declared: FxHashSet<SymbolId> = FxHashSet::default();

    for body_stmt in statements {
        let stmt_start = statement_start(body_stmt).unwrap_or(0);
        let stmt_end = statement_end(body_stmt).unwrap_or(u32::MAX);
        let is_function_decl = matches!(body_stmt, oxc::Statement::FunctionDeclaration(_));

        // Zero-allocation slice of nested function scopes strictly within this statement.
        let single_fn_range = [(stmt_start, stmt_end)];
        let nested_function_ranges: &[(u32, u32)] = if is_function_decl {
            &single_fn_range
        } else {
            builder.identifier_spans().function_ranges_within(stmt_start, stmt_end)
        };

        // Find references to not-yet-declared hoistable bindings within this statement
        struct HoistInfo<'a> {
            binding_id: SymbolId,
            name: Ident<'a>,
            kind: AstBindingKind,
            declaration_type: DeclKind,
            first_ref_span: Span,
        }
        let mut will_hoist: Vec<HoistInfo> = Vec::new();

        if has_any_hoisted_fn || !nested_function_ranges.is_empty() {
            let ident_spans = builder.identifier_spans();
            for (binding_id, kind) in &hoistable {
                let is_hoisted_kind = matches!(kind, AstBindingKind::Hoisted);
                if (!is_hoisted_kind && nested_function_ranges.is_empty())
                    || declared.contains(binding_id)
                {
                    continue;
                }

                // Stream references in [stmt_start, stmt_end) without allocating Vecs,
                // excluding JSX identifier references (matching TS hoisting traversal).
                let mut first_ref_span: Option<Span> = None;
                let mut first_nested_ref_span: Option<Span> = None;
                let mut record_span = |s: Span| {
                    if first_ref_span.is_none_or(|cur| s.start < cur.start) {
                        first_ref_span = Some(s);
                    }
                    if !is_hoisted_kind
                        && nested_function_ranges
                            .iter()
                            .any(|&(fn_start, fn_end)| s.start >= fn_start && s.start < fn_end)
                        && first_nested_ref_span.is_none_or(|cur| s.start < cur.start)
                    {
                        first_nested_ref_span = Some(s);
                    }
                };

                for &ref_id in scope.reference_ids(*binding_id) {
                    let Some(entry) = ident_spans.reference(ref_id) else {
                        continue;
                    };
                    let ref_start = entry.span.start;
                    if ref_start < stmt_start || ref_start >= stmt_end || entry.is_jsx() {
                        continue;
                    }
                    record_span(entry.span);
                }

                // For hoisted bindings (function declarations) outside their own
                // declaration statement, the declaration site itself counts as a
                // reference (Babel's binding references include the declaration).
                if is_hoisted_kind
                    && !is_function_decl
                    && let Some(decl_span) = ident_spans.declaration_span(*binding_id)
                    && decl_span.start >= stmt_start
                    && decl_span.start < stmt_end
                {
                    record_span(decl_span);
                }

                let chosen_span =
                    if is_hoisted_kind { first_ref_span } else { first_nested_ref_span };
                if let Some(first_ref_span) = chosen_span {
                    // Bindings pulled in from CHILD block scopes only hoist when
                    // declared as a direct statement of THIS block.
                    if scope.symbol_scope(*binding_id) != scope_id
                        && !is_binding_in_block_direct_statements(
                            scope.declaration_ident(*binding_id).map(|id| id.span.start),
                            statements,
                        )
                    {
                        continue;
                    }
                    will_hoist.push(HoistInfo {
                        binding_id: *binding_id,
                        name: scope.symbol_ident_in(*binding_id, builder.environment().allocator),
                        kind: *kind,
                        declaration_type: scope.decl_kind(*binding_id),
                        first_ref_span,
                    });
                }
            }
        }

        // Sort by first reference position to match TS traversal order
        will_hoist.sort_unstable_by_key(|h| h.first_ref_span.start);

        // Emit DeclareContext for hoisted bindings
        for info in &will_hoist {
            if builder.environment().is_hoisted_identifier(info.binding_id) {
                continue;
            }

            let hoist_kind = match info.kind {
                AstBindingKind::Const | AstBindingKind::Var => InstructionKind::HoistedConst,
                AstBindingKind::Let => InstructionKind::HoistedLet,
                AstBindingKind::Hoisted => InstructionKind::HoistedFunction,
                _ => {
                    if info.declaration_type == DeclKind::FunctionDeclaration {
                        InstructionKind::HoistedFunction
                    } else if info.declaration_type == DeclKind::VariableDeclarator {
                        // Unsupported hoisting for this declaration kind
                        builder.record_error(diagnostics::non_const_declaration_hoisting(
                            info.name.as_str(),
                            info.kind,
                        ))?;
                        continue;
                    } else {
                        builder.record_error(diagnostics::unsupported_declaration_hoisting(
                            info.name.as_str(),
                            info.declaration_type.as_str(),
                        ))?;
                        continue;
                    }
                }
            };

            declare_hoisted(builder, info.binding_id, info.name, hoist_kind, info.first_ref_span)?;
        }

        // After processing the statement, mark any bindings it declares as "seen".
        // This must cover all statement types that can introduce bindings.
        match body_stmt {
            oxc::Statement::FunctionDeclaration(func) => {
                if let Some(id) = &func.id
                    && let Some(symbol_id) = resolve_declared_binding(id, scope_id, scope)
                {
                    declared.insert(symbol_id);
                }
            }
            oxc::Statement::VariableDeclaration(var_decl) => {
                for decl in &var_decl.declarations {
                    collect_binding_names_from_pattern(&decl.id, scope_id, scope, &mut declared);
                }
            }
            oxc::Statement::ClassDeclaration(cls) => {
                if let Some(id) = &cls.id
                    && let Some(symbol_id) = resolve_declared_binding(id, scope_id, scope)
                {
                    declared.insert(symbol_id);
                }
            }
            _ => {
                // For other statement types (e.g. ForStatement with VariableDeclaration in init),
                // we rely on the per-symbol reference check for forward references.
                // Any bindings declared by child scopes won't be in this block's scope anyway.
            }
        }

        lower_statement(builder, body_stmt, None, Some(scope_id))?;
    }
    Ok(())
}

// =============================================================================
// Function bodies and parameters
// =============================================================================

enum FunctionBody<'b, 'a> {
    Block(&'b oxc::FunctionBody<'a>),
    Expression(&'b oxc::Expression<'a>),
}

/// Shared by nested closures and outlined functions. The HIR stores small
/// indices so moving or cloning instructions does not duplicate syntax.
#[derive(Default)]
pub struct Preserved<'a> {
    pub types: Vec<&'a oxc::TSType<'a>>,
    pub enums: Vec<&'a oxc::TSEnumDeclaration<'a>>,
}

/// Coarse classification of an oxc TS type, mirroring `lower_type_annotation`
/// (array / primitive / everything else).
fn classify_ts_type(ty: &oxc::TSType) -> crate::react_compiler_hir::RawTypeCategory {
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

/// Main entry point: lower a function AST node into HIR.
///
/// Receives a `FunctionNode` (discovered by the entrypoint) and lowers it to HIR.
pub fn lower<'a>(
    func: &FunctionNode<'_, 'a>,
    scope: &ScopeResolver<'_>,
    env: &mut Environment<'a>,
) -> Result<(HirFunction<'a>, Preserved<'a>), OxcDiagnostic> {
    // Extract params, body, generator, is_async, span, scope_id, and the AST function's own id
    // Note: `id` param may include inferred names (e.g., from `const Foo = () => {}`),
    // but the HIR function's `id` field should only include the function's own AST id
    // (FunctionDeclaration.id or FunctionExpression.id, NOT arrow functions).
    // Outlined declarations are inserted as siblings of a declaration root,
    // so references to bindings in the containing lexical scope remain valid.
    // Arrow and function-expression roots are appended to the program body and
    // must keep any such function inline.
    env.allow_outer_lexical_outlining = match func {
        FunctionNode::Function(f) => f.is_declaration(),
        FunctionNode::Arrow(_) => false,
    };

    let (params, body, generator, is_async, span, ast_id, ast_id_span) = match func {
        FunctionNode::Function(f) => {
            let body_ref = f.body.as_deref().expect("component function has a body");
            (
                f.params.as_ref(),
                FunctionBody::Block(body_ref),
                f.generator,
                f.r#async,
                f.span,
                f.id.as_ref().map(|id| id.name),
                f.id.as_ref().map(|id| id.span),
            )
        }
        FunctionNode::Arrow(arrow) => {
            let body = arrow.get_expression().map_or_else(
                || FunctionBody::Block(arrow.get_function_body().unwrap()),
                FunctionBody::Expression,
            );
            (arrow.params.as_ref(), body, false, arrow.r#async, arrow.span, None, None)
        }
    };

    let scope_id = func.scope_id().unwrap_or_else(|| scope.program_scope());

    // Single fused AST walk: identifier locations, context identifiers, nested
    // function ranges, per-closure captured context, and TS `this`-param detection.
    let indices = build_lowering_indices(func, scope)?;
    if let Some(this_scope) = indices.first_ts_this_param_scope {
        validate_ts_this_parameter(scope, this_scope)?;
    }

    // Unlike the TS implementation, we support updates to captured parameters.
    // A nested factory can return a closure that mutates its own parameter cell,
    // though: caching that factory call would retain the cell across renders.
    // Preserve the source until inference can model these fresh mutable cells.
    if env.output_mode != OutputMode::Lint
        && indices.context_identifiers.iter().any(|&symbol| {
            scope.binding_kind(symbol) == AstBindingKind::Param
                && scope.symbol_scope(symbol) != scope_id
        })
    {
        env.skip_compilation_reason.get_or_insert("Nested mutable parameter capture");
    }

    let mut shared = LowerSharedState::new(indices.context_identifiers);

    let hir = lower_inner(
        params,
        body,
        ast_id,
        ast_id_span,
        generator,
        is_async,
        span,
        scope,
        env,
        &mut shared,
        FxIndexMap::default(),
        scope_id,
        scope_id, // component_scope = function_scope for top-level
        true,     // is_top_level
        &indices.identifier_spans,
    )?;
    Ok((hir, shared.preserved))
}

#[allow(clippy::too_many_arguments)]
fn lower_inner<'a>(
    params: &oxc::FormalParameters<'a>,
    body: FunctionBody<'_, 'a>,
    id: Option<Ident<'a>>,
    id_span: Option<Span>,
    generator: bool,
    is_async: bool,
    span: Span,
    scope: &ScopeResolver<'_>,
    env: &mut Environment<'a>,
    shared: &mut LowerSharedState<'a, Preserved<'a>>,
    context_map: FxIndexMap<SymbolId, Option<Span>>,
    function_scope: ScopeId,
    component_scope: ScopeId,
    is_top_level: bool,
    identifier_spans: &IdentifierLocIndex,
) -> LowerInnerResult<'a> {
    validate_ts_this_parameter(scope, function_scope)?;

    let mut builder = HirBuilder::new(
        env,
        scope,
        shared,
        function_scope,
        component_scope,
        context_map,
        None,
        identifier_spans,
    );

    let alloc = builder.environment().allocator;

    let context = lower_context(&mut builder)?;

    // A named function expression has a private binding in its own scope. It is
    // initialized to the function object when the function is created, rather
    // than by an instruction in the body, so retain it as an entry definition.
    // Function declarations resolve through their enclosing scope and continue
    // to use the normal local/context lowering paths.
    let self_binding = if let Some(name) = id
        && let Some(symbol_id) = scope.get_binding(function_scope, name.as_str())
        && scope.decl_kind(symbol_id) == DeclKind::FunctionExpression
        && !scope.reference_ids(symbol_id).is_empty()
    {
        let identifier = builder.resolve_binding_with_span(name, symbol_id, id_span)?;
        Some(Place { identifier, effect: Effect::Unknown, reactive: false, span: id_span })
    } else {
        None
    };

    // Process parameters.
    let mut hir_params = ArenaVec::new_in(&alloc);
    for param in &params.items {
        if param.initializer.is_none()
            && let oxc::BindingPattern::BindingIdentifier(ident) = &param.pattern
        {
            if is_always_reserved_word(ident.name.as_str()) {
                return Err(diagnostics::reserved_identifier(
                    ident.name.as_str(),
                    Some(ident.span),
                ));
            }
            let param_span = ident.span;
            let mut binding = builder.resolve_identifier(
                ident.name,
                param_span,
                builder.scope().resolve_binding_identifier(ident),
            )?;
            if !matches!(binding, VariableBinding::Identifier { .. })
                && let Some(symbol_id) = builder
                    .scope()
                    .find_binding_in_descendants(ident.name.as_str(), builder.function_scope())
            {
                let binding_kind = crate::react_compiler_lowering::convert_binding_kind(
                    &builder.scope().binding_kind(symbol_id),
                );
                let identifier =
                    builder.resolve_binding_with_span(ident.name, symbol_id, Some(param_span))?;
                binding = VariableBinding::Identifier { identifier, binding_kind };
            }
            match binding {
                VariableBinding::Identifier { identifier, .. } => {
                    builder.set_identifier_declaration_span(identifier, param_span);
                    let place = Place {
                        identifier,
                        effect: Effect::Unknown,
                        reactive: false,
                        span: Some(param_span),
                    };
                    hir_params.push(ParamPattern::Place(place));
                }
                _ => {
                    builder.record_diagnostic(diagnostics::missing_parameter_binding(
                        ident.name.as_str(),
                        ident.span,
                    ));
                }
            }
            continue;
        }
        // Destructuring (`{a}`, `[a]`), defaulted (`x = 1`, `{a} = obj`), and any
        // other non-plain-identifier param. Babel modeled a default param as an
        // `AssignmentPattern` param node; in oxc the default lives in
        // `FormalParameter.initializer` alongside the underlying `pattern`.
        // Create a temporary place for the param value, promote it, push it as the
        // param, then delegate the binding via `lower_binding_assignment` (running
        // the default ternary first when an initializer is present).
        let param_span = param.span;
        let place = build_temporary_place(&mut builder, Some(param_span));
        promote_temporary(&mut builder, place.identifier);
        hir_params.push(ParamPattern::Place(Place { span: None, ..place }));
        let value = if let Some(initializer) = &param.initializer {
            if builder.environment().output_mode != OutputMode::Lint
                && matches!(
                    &**initializer,
                    oxc::Expression::JSXElement(_) | oxc::Expression::JSXFragment(_)
                )
            {
                // Unlike the TS implementation, retain JSX defaults in their
                // parameter environment. Moving them into the body can change
                // which binding a tag resolves to (including fbt/fbs imports).
                // Lint still lowers the default and validates the function.
                builder
                    .environment_mut()
                    .skip_compilation_reason
                    .get_or_insert("JSX parameter default");
                place
            } else {
                lower_default_to_temp(
                    &mut builder,
                    param_span,
                    |b| lower_reorderable_expression(b, initializer),
                    place,
                )?
            }
        } else {
            place
        };
        lower_binding_assignment(
            &mut builder,
            param_span,
            InstructionKind::Let,
            &param.pattern,
            value,
            binding_style(&param.pattern),
        )?;
    }

    // Rest parameter (`...rest`). Babel modeled this as a `RestElement` param; in
    // oxc it is the separate `params.rest` field. Push a spread param place and
    // delegate the binding of the rest argument.
    if let Some(rest) = &params.rest {
        let rest_span = rest.span;
        let place = build_temporary_place(&mut builder, Some(rest_span));
        hir_params.push(ParamPattern::Spread(SpreadPattern { place, span: Some(rest_span) }));
        lower_binding_assignment(
            &mut builder,
            rest_span,
            InstructionKind::Let,
            &rest.rest.argument,
            place,
            binding_style(&rest.rest.argument),
        )?;
    }

    // Lower the body
    let mut body_span = None;
    let mut directives = ArenaVec::new_in(&alloc);
    match body {
        FunctionBody::Expression(expr) => {
            lower_implicit_return(&mut builder, OxcExpr(expr))?;
        }
        FunctionBody::Block(block) => {
            body_span = Some(block.span);
            directives = ArenaVec::from_iter_in(
                block.directives.iter().map(|d| FunctionDirective {
                    raw: d.directive,
                    value: d.expression.value,
                    span: d.span,
                    expression_span: d.expression.span,
                }),
                &alloc,
            );
            // A function body shares the function's scope (the scope cell lives on
            // the function node, not the block), so pass it as the scope override.
            lower_block_statement_with_scope(&mut builder, &block.statements, function_scope)?;
        }
    }

    finish_function(
        builder,
        FunctionHeader {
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
        },
    )
}

/// Build a HIR `TemplateQuasi` from an oxc `TemplateElement`.
fn template_quasi_from_oxc<'a>(q: &oxc::TemplateElement<'a>) -> TemplateQuasi<'a> {
    TemplateQuasi { raw: q.value.raw, cooked: q.value.cooked, span: q.span }
}

/// Lower `x as T` / `x satisfies T` / `<T>x` to a `TypeCastExpression`: the inner
/// expression is lowered to a temporary and the type metadata is attached. Mirrors
/// the original Babel `TSAsExpression`/`TSSatisfiesExpression`/`TSTypeAssertion`
/// arms. The original `TSType` AST node is stored directly so codegen can re-emit
/// it by cloning (applying any identifier renames) instead of re-parsing source.
fn lower_type_cast_expression<'a>(
    builder: &mut HirBuilder<'a, '_>,
    span: oxc_span::Span,
    expression: &oxc::Expression<'a>,
    type_annotation: &oxc::TSType<'a>,
    satisfies: bool,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let category = classify_ts_type(type_annotation);
    lower_cast(builder, OxcExpr(expression), span, category, |builder| {
        let allocator = builder.environment().allocator;
        let types = &mut builder.preserved().types;
        let index = u32::try_from(types.len()).expect("too many type annotations");
        types.push(allocator.alloc(type_annotation.clone_in_with_semantic_ids(allocator)));
        TypeCast {
            annotation: SyntaxRef { span: type_annotation.span(), index },
            category,
            satisfies,
        }
    })
}

fn binding_style(pattern: &oxc::BindingPattern<'_>) -> AssignmentStyle {
    match pattern {
        oxc::BindingPattern::ObjectPattern(_) | oxc::BindingPattern::ArrayPattern(_) => {
            AssignmentStyle::Destructure
        }
        _ => AssignmentStyle::Assignment,
    }
}

fn lower_binding_assignment<'a>(
    builder: &mut HirBuilder<'a, '_>,
    span: Span,
    kind: InstructionKind,
    target: &oxc::BindingPattern<'a>,
    value: Place,
    assignment_style: AssignmentStyle,
) -> Result<Option<Place>, OxcDiagnostic> {
    patterns::Target::lower(
        patterns::OxcPattern(target),
        builder,
        patterns::Assignment { span, kind, value, style: assignment_style },
    )
}

fn lower_identifier_assignment_target<'a>(
    builder: &mut HirBuilder<'a, '_>,
    span: Span,
    kind: InstructionKind,
    id: &oxc::IdentifierReference<'a>,
    value: Place,
) -> Result<Option<Place>, OxcDiagnostic> {
    let result = lower_identifier_for_assignment(
        builder,
        span,
        id.span,
        kind,
        id.name,
        builder.scope().resolve_reference(id),
    )?;
    match result {
        None => Ok(None),
        Some(IdentifierForAssignment::Global { name }) => {
            let temp = lower_value_to_temporary(
                builder,
                InstructionValue::StoreGlobal { name, value, span: Some(span) },
            )?;
            Ok(Some(temp))
        }
        Some(IdentifierForAssignment::Place(place)) => {
            if builder.is_context_identifier(builder.scope().resolve_reference(id)) {
                let is_hoisted = builder
                    .scope()
                    .resolve_reference(id)
                    .map(|s| builder.environment().is_hoisted_identifier(s))
                    .unwrap_or(false);
                if kind == InstructionKind::Const && !is_hoisted {
                    builder.record_error(
                        diagnostics::syntax_expected_const_declaration_not_reassigned_2(span),
                    )?;
                }
                let temp = lower_value_to_temporary(
                    builder,
                    InstructionValue::StoreContext {
                        lvalue: LValue { place, kind },
                        value,
                        span: Some(span),
                    },
                )?;
                Ok(Some(temp))
            } else {
                let temp = lower_value_to_temporary(
                    builder,
                    InstructionValue::StoreLocal {
                        lvalue: LValue { place, kind },
                        value,
                        span: Some(span),
                    },
                )?;
                Ok(Some(temp))
            }
        }
    }
}

/// True if `maybe` is a bare identifier assignment target that resolves to a local
/// binding (used to compute `force_temporaries`).
fn assignment_target_is_local_identifier<'a>(
    builder: &mut HirBuilder<'a, '_>,
    maybe: &oxc::AssignmentTargetMaybeDefault<'a>,
) -> Result<bool, OxcDiagnostic> {
    match maybe {
        oxc::AssignmentTargetMaybeDefault::AssignmentTargetIdentifier(id) => {
            if builder.is_context_identifier(builder.scope().resolve_reference(id)) {
                return Ok(false);
            }
            let symbol = builder.scope().resolve_reference(id);
            match builder.resolve_identifier(id.name, id.span, symbol)? {
                VariableBinding::Identifier { .. } => Ok(true),
                _ => Ok(false),
            }
        }
        _ => Ok(false),
    }
}

fn lower_typed_assignment_target_expression<'a>(
    builder: &mut HirBuilder<'a, '_>,
    span: Span,
    kind: InstructionKind,
    expression: &oxc::Expression<'a>,
    value: Place,
) -> Result<Option<Place>, OxcDiagnostic> {
    let expression = expression.get_inner_expression();
    if let Some(member) = expression.as_member_expression() {
        return writes::target(builder, span, kind, OxcMember(member), value);
    }

    match expression {
        oxc::Expression::Identifier(id) => {
            lower_identifier_assignment_target(builder, span, kind, id, value)
        }
        _ => unreachable!("TypeScript wrapper contains a non-assignable expression"),
    }
}

enum SimpleAssignmentTargetRef<'b, 'a> {
    Identifier(&'b oxc::IdentifierReference<'a>),
    Member(&'b oxc::MemberExpression<'a>),
}

/// Unwrap TypeScript-only assignment-target wrappers while retaining the
/// underlying identifier or member reference used at runtime.
fn simple_assignment_target_ref<'b, 'a>(
    target: &'b oxc::AssignmentTarget<'a>,
) -> Option<SimpleAssignmentTargetRef<'b, 'a>> {
    target.as_simple_assignment_target().and_then(simple_assignment_target_ref_from_simple)
}

fn simple_assignment_target_ref_from_simple<'b, 'a>(
    target: &'b oxc::SimpleAssignmentTarget<'a>,
) -> Option<SimpleAssignmentTargetRef<'b, 'a>> {
    match target {
        oxc::SimpleAssignmentTarget::AssignmentTargetIdentifier(id) => {
            Some(SimpleAssignmentTargetRef::Identifier(id))
        }
        oxc::SimpleAssignmentTarget::StaticMemberExpression(_)
        | oxc::SimpleAssignmentTarget::ComputedMemberExpression(_)
        | oxc::SimpleAssignmentTarget::PrivateFieldExpression(_) => {
            Some(SimpleAssignmentTargetRef::Member(target.to_member_expression()))
        }
        _ => target.get_expression().and_then(simple_assignment_target_expression_ref),
    }
}

fn simple_assignment_target_expression_ref<'b, 'a>(
    expression: &'b oxc::Expression<'a>,
) -> Option<SimpleAssignmentTargetRef<'b, 'a>> {
    let expression = expression.get_inner_expression();
    match expression {
        oxc::Expression::Identifier(id) => Some(SimpleAssignmentTargetRef::Identifier(id)),
        _ => expression.as_member_expression().map(SimpleAssignmentTargetRef::Member),
    }
}

/// Assign `value` to an assignment-expression target (`x`, `a.b`, `[a, b]`,
/// `{a, b}`). Faithful translation of the original `lower_assignment` for the
/// `PatternLike` cases that came from `AssignmentExpression.left` / destructuring
/// targets; oxc models these as `AssignmentTarget`.
fn lower_assignment_target<'a>(
    builder: &mut HirBuilder<'a, '_>,
    span: Span,
    kind: InstructionKind,
    target: &oxc::AssignmentTarget<'a>,
    value: Place,
    assignment_style: AssignmentStyle,
) -> Result<Option<Place>, OxcDiagnostic> {
    match target {
        oxc::AssignmentTarget::AssignmentTargetIdentifier(id) => {
            lower_identifier_assignment_target(builder, span, kind, id, value)
        }
        oxc::AssignmentTarget::StaticMemberExpression(_)
        | oxc::AssignmentTarget::ComputedMemberExpression(_)
        | oxc::AssignmentTarget::PrivateFieldExpression(_) => {
            let simple = target.as_simple_assignment_target().unwrap();
            writes::target(builder, span, kind, OxcMember(simple.to_member_expression()), value)
        }
        oxc::AssignmentTarget::ArrayAssignmentTarget(pattern) => {
            let alloc = builder.environment().allocator;
            let mut items = ArenaVec::new_in(&alloc);
            let mut followups: Vec<(Place, FollowupTarget)> = Vec::new();

            // force_temporaries: when kind is Reassign and any element is
            // non-identifier, a context variable, or a non-local binding.
            let force_temporaries = if kind == InstructionKind::Reassign {
                let mut found = false;
                if pattern.rest.is_some() {
                    found = true;
                }
                if !found {
                    for elem in &pattern.elements {
                        match elem.as_assignment_target_maybe_default() {
                            Some(maybe) => {
                                if !assignment_target_is_local_identifier(builder, maybe)? {
                                    found = true;
                                    break;
                                }
                            }
                            None => {
                                found = true;
                                break;
                            }
                        }
                    }
                }
                found
            } else {
                false
            };

            for element in &pattern.elements {
                match element.as_assignment_target_maybe_default() {
                    None => {
                        items.push(ArrayPatternElement::Hole);
                    }
                    Some(oxc::AssignmentTargetMaybeDefault::AssignmentTargetIdentifier(id)) => {
                        let is_context =
                            builder.is_context_identifier(builder.scope().resolve_reference(id));
                        let can_use_direct = !force_temporaries
                            && (matches!(assignment_style, AssignmentStyle::Assignment)
                                || !is_context);
                        if can_use_direct {
                            match lower_identifier_for_assignment(
                                builder,
                                id.span,
                                id.span,
                                kind,
                                id.name,
                                builder.scope().resolve_reference(id),
                            )? {
                                Some(IdentifierForAssignment::Place(place)) => {
                                    items.push(ArrayPatternElement::Place(place));
                                }
                                Some(IdentifierForAssignment::Global { .. }) => {
                                    let temp = build_temporary_place(builder, Some(id.span));
                                    promote_temporary(builder, temp.identifier);
                                    items.push(ArrayPatternElement::Place(temp));
                                    followups.push((
                                        temp,
                                        FollowupTarget::MaybeDefault(
                                            element.to_assignment_target_maybe_default(),
                                        ),
                                    ));
                                }
                                None => {
                                    items.push(ArrayPatternElement::Hole);
                                }
                            }
                        } else {
                            let temp = build_temporary_place(builder, Some(id.span));
                            promote_temporary(builder, temp.identifier);
                            items.push(ArrayPatternElement::Place(temp));
                            followups.push((
                                temp,
                                FollowupTarget::MaybeDefault(
                                    element.to_assignment_target_maybe_default(),
                                ),
                            ));
                        }
                    }
                    Some(other) => {
                        let temp = build_temporary_place(builder, Some(other.span()));
                        promote_temporary(builder, temp.identifier);
                        items.push(ArrayPatternElement::Place(temp));
                        followups.push((temp, FollowupTarget::MaybeDefault(other)));
                    }
                }
            }

            if let Some(rest) = &pattern.rest {
                match &rest.target {
                    oxc::AssignmentTarget::AssignmentTargetIdentifier(id) => {
                        let is_context =
                            builder.is_context_identifier(builder.scope().resolve_reference(id));
                        let can_use_direct = !force_temporaries
                            && (matches!(assignment_style, AssignmentStyle::Assignment)
                                || !is_context);
                        if can_use_direct {
                            match lower_identifier_for_assignment(
                                builder,
                                rest.span,
                                id.span,
                                kind,
                                id.name,
                                builder.scope().resolve_reference(id),
                            )? {
                                Some(IdentifierForAssignment::Place(place)) => {
                                    items.push(ArrayPatternElement::Spread(SpreadPattern {
                                        place,
                                        span: Some(rest.span),
                                    }));
                                }
                                Some(IdentifierForAssignment::Global { .. }) => {
                                    let temp = build_temporary_place(builder, Some(rest.span));
                                    promote_temporary(builder, temp.identifier);
                                    items.push(ArrayPatternElement::Spread(SpreadPattern {
                                        place: temp,
                                        span: Some(rest.span),
                                    }));
                                    followups.push((temp, FollowupTarget::Target(&rest.target)));
                                }
                                None => {}
                            }
                        } else {
                            let temp = build_temporary_place(builder, Some(rest.span));
                            promote_temporary(builder, temp.identifier);
                            items.push(ArrayPatternElement::Spread(SpreadPattern {
                                place: temp,
                                span: Some(rest.span),
                            }));
                            followups.push((temp, FollowupTarget::Target(&rest.target)));
                        }
                    }
                    _ => {
                        let temp = build_temporary_place(builder, Some(rest.span));
                        promote_temporary(builder, temp.identifier);
                        items.push(ArrayPatternElement::Spread(SpreadPattern {
                            place: temp,
                            span: Some(rest.span),
                        }));
                        followups.push((temp, FollowupTarget::Target(&rest.target)));
                    }
                }
            }

            let temporary = lower_value_to_temporary(
                builder,
                InstructionValue::Destructure {
                    lvalue: LValuePattern {
                        pattern: Pattern::Array(ArrayPattern { items, span: Some(pattern.span) }),
                        kind,
                    },
                    value,
                    span: Some(span),
                },
            )?;

            for (place, path) in followups {
                lower_followup_target(builder, kind, path, place, assignment_style)?;
            }
            Ok(Some(temporary))
        }
        oxc::AssignmentTarget::ObjectAssignmentTarget(pattern) => {
            let alloc = builder.environment().allocator;
            let mut properties = ArenaVec::new_in(&alloc);
            let mut followups: Vec<(Place, FollowupTarget)> = Vec::new();

            let force_temporaries = if kind == InstructionKind::Reassign {
                let mut found = false;
                if pattern.rest.is_some() {
                    found = true;
                }
                if !found {
                    for prop in &pattern.properties {
                        match prop {
                            oxc::AssignmentTargetProperty::AssignmentTargetPropertyIdentifier(
                                p,
                            ) => {
                                // `{foo}` (init None) is a bare identifier; `{foo = d}`
                                // (init Some) is an AssignmentPattern in Babel terms.
                                if p.init.is_some() {
                                    found = true;
                                    break;
                                }
                                let symbol = builder.scope().resolve_reference(&p.binding);
                                match builder.resolve_identifier(
                                    p.binding.name,
                                    p.binding.span,
                                    symbol,
                                )? {
                                    VariableBinding::Identifier { .. } => {}
                                    _ => {
                                        found = true;
                                        break;
                                    }
                                }
                            }
                            oxc::AssignmentTargetProperty::AssignmentTargetPropertyProperty(p) => {
                                if !assignment_target_is_local_identifier(builder, &p.binding)? {
                                    found = true;
                                    break;
                                }
                            }
                        }
                    }
                }
                found
            } else {
                false
            };

            for prop in &pattern.properties {
                match prop {
                    oxc::AssignmentTargetProperty::AssignmentTargetPropertyIdentifier(p) => {
                        let key = ObjectPropertyKey::Identifier {
                            name: p.binding.name,
                            span: Some(p.binding.span),
                        };
                        let id = &p.binding;
                        if let Some(default) = &p.init {
                            // `{foo = d}` — Babel shorthand AssignmentPattern. Lower
                            // via a promoted temporary + default followup.
                            let temp = build_temporary_place(builder, Some(p.span));
                            promote_temporary(builder, temp.identifier);
                            properties.push(ObjectPropertyOrSpread::Property(ObjectProperty {
                                key,
                                property_type: ObjectPropertyType::Property,
                                place: temp,
                            }));
                            followups.push((
                                temp,
                                FollowupTarget::Default {
                                    span: p.span,
                                    default,
                                    binding: FollowupBinding::Identifier(id),
                                },
                            ));
                            continue;
                        }
                        let is_context =
                            builder.is_context_identifier(builder.scope().resolve_reference(id));
                        let can_use_direct = !force_temporaries
                            && (matches!(assignment_style, AssignmentStyle::Assignment)
                                || !is_context);
                        if can_use_direct {
                            match lower_identifier_for_assignment(
                                builder,
                                id.span,
                                id.span,
                                kind,
                                id.name,
                                builder.scope().resolve_reference(id),
                            )? {
                                Some(IdentifierForAssignment::Place(place)) => {
                                    properties.push(ObjectPropertyOrSpread::Property(
                                        ObjectProperty {
                                            key,
                                            property_type: ObjectPropertyType::Property,
                                            place,
                                        },
                                    ));
                                }
                                Some(IdentifierForAssignment::Global { .. }) => {
                                    builder.record_error(
                                        diagnostics::todo_expected_reassignment_globals_enable_force_temporaries_3(id.span),
                                    )?;
                                }
                                None => {
                                    continue;
                                }
                            }
                        } else {
                            let temp = build_temporary_place(builder, Some(id.span));
                            promote_temporary(builder, temp.identifier);
                            properties.push(ObjectPropertyOrSpread::Property(ObjectProperty {
                                key,
                                property_type: ObjectPropertyType::Property,
                                place: temp,
                            }));
                            followups.push((temp, FollowupTarget::Identifier(id)));
                        }
                    }
                    oxc::AssignmentTargetProperty::AssignmentTargetPropertyProperty(p) => {
                        if p.name.is_computed() && !is_static_property_key(&p.name) {
                            builder.record_error(
                                diagnostics::todo_build_hir_lower_assignment_handle_computed_properties_object_pattern_2(p.span),
                            )?;
                            continue;
                        }
                        let key = match lower_object_property_key(builder, &p.name)? {
                            Some(k) => k,
                            None => continue,
                        };
                        match &p.binding {
                            oxc::AssignmentTargetMaybeDefault::AssignmentTargetIdentifier(id) => {
                                let is_context = builder
                                    .is_context_identifier(builder.scope().resolve_reference(id));
                                let can_use_direct = !force_temporaries
                                    && (matches!(assignment_style, AssignmentStyle::Assignment)
                                        || !is_context);
                                if can_use_direct {
                                    match lower_identifier_for_assignment(
                                        builder,
                                        id.span,
                                        id.span,
                                        kind,
                                        id.name,
                                        builder.scope().resolve_reference(id),
                                    )? {
                                        Some(IdentifierForAssignment::Place(place)) => {
                                            properties.push(ObjectPropertyOrSpread::Property(
                                                ObjectProperty {
                                                    key,
                                                    property_type: ObjectPropertyType::Property,
                                                    place,
                                                },
                                            ));
                                        }
                                        Some(IdentifierForAssignment::Global { .. }) => {
                                            builder.record_error(
                                                diagnostics::todo_expected_reassignment_globals_enable_force_temporaries_4(id.span),
                                            )?;
                                        }
                                        None => {
                                            continue;
                                        }
                                    }
                                } else {
                                    let temp = build_temporary_place(builder, Some(id.span));
                                    promote_temporary(builder, temp.identifier);
                                    properties.push(ObjectPropertyOrSpread::Property(
                                        ObjectProperty {
                                            key,
                                            property_type: ObjectPropertyType::Property,
                                            place: temp,
                                        },
                                    ));
                                    followups
                                        .push((temp, FollowupTarget::MaybeDefault(&p.binding)));
                                }
                            }
                            other => {
                                let temp = build_temporary_place(builder, Some(other.span()));
                                promote_temporary(builder, temp.identifier);
                                properties.push(ObjectPropertyOrSpread::Property(ObjectProperty {
                                    key,
                                    property_type: ObjectPropertyType::Property,
                                    place: temp,
                                }));
                                followups.push((temp, FollowupTarget::MaybeDefault(other)));
                            }
                        }
                    }
                }
            }

            if let Some(rest) = &pattern.rest {
                match &rest.target {
                    oxc::AssignmentTarget::AssignmentTargetIdentifier(id) => {
                        let is_context =
                            builder.is_context_identifier(builder.scope().resolve_reference(id));
                        let can_use_direct = !force_temporaries
                            && (matches!(assignment_style, AssignmentStyle::Assignment)
                                || !is_context);
                        if can_use_direct {
                            match lower_identifier_for_assignment(
                                builder,
                                rest.span,
                                id.span,
                                kind,
                                id.name,
                                builder.scope().resolve_reference(id),
                            )? {
                                Some(IdentifierForAssignment::Place(place)) => {
                                    properties.push(ObjectPropertyOrSpread::Spread(
                                        SpreadPattern { place, span: Some(rest.span) },
                                    ));
                                }
                                Some(IdentifierForAssignment::Global { .. }) => {
                                    builder.record_error(
                                        diagnostics::todo_expected_reassignment_globals_enable_force_temporaries_5(rest.span),
                                    )?;
                                }
                                None => {}
                            }
                        } else {
                            let temp = build_temporary_place(builder, Some(rest.span));
                            promote_temporary(builder, temp.identifier);
                            properties.push(ObjectPropertyOrSpread::Spread(SpreadPattern {
                                place: temp,
                                span: Some(rest.span),
                            }));
                            followups.push((temp, FollowupTarget::Target(&rest.target)));
                        }
                    }
                    other => {
                        let kind = match other {
                            oxc::AssignmentTarget::ObjectAssignmentTarget(_) => "ObjectPattern",
                            oxc::AssignmentTarget::ArrayAssignmentTarget(_) => "ArrayPattern",
                            oxc::AssignmentTarget::StaticMemberExpression(_)
                            | oxc::AssignmentTarget::ComputedMemberExpression(_)
                            | oxc::AssignmentTarget::PrivateFieldExpression(_) => {
                                "MemberExpression"
                            }
                            _ => "unknown",
                        };
                        builder.record_error(diagnostics::unsupported_object_pattern_rest(
                            kind, rest.span,
                        ))?;
                    }
                }
            }

            let temporary = lower_value_to_temporary(
                builder,
                InstructionValue::Destructure {
                    lvalue: LValuePattern {
                        pattern: Pattern::Object(ObjectPattern {
                            properties,
                            span: Some(pattern.span),
                        }),
                        kind,
                    },
                    value,
                    span: Some(span),
                },
            )?;

            for (place, path) in followups {
                lower_followup_target(builder, kind, path, place, assignment_style)?;
            }
            Ok(Some(temporary))
        }
        oxc::AssignmentTarget::TSAsExpression(node) => {
            lower_typed_assignment_target_expression(builder, span, kind, &node.expression, value)
        }
        oxc::AssignmentTarget::TSSatisfiesExpression(node) => {
            lower_typed_assignment_target_expression(builder, span, kind, &node.expression, value)
        }
        oxc::AssignmentTarget::TSNonNullExpression(node) => {
            lower_typed_assignment_target_expression(builder, span, kind, &node.expression, value)
        }
        oxc::AssignmentTarget::TSTypeAssertion(node) => {
            lower_typed_assignment_target_expression(builder, span, kind, &node.expression, value)
        }
    }
}

/// A destructuring followup target: either a nested assignment target, a
/// with-default wrapper element, or (for `{foo = d}` object shorthand) an
/// identifier with a default expression.
enum FollowupTarget<'b, 'a> {
    Target(&'b oxc::AssignmentTarget<'a>),
    MaybeDefault(&'b oxc::AssignmentTargetMaybeDefault<'a>),
    /// A bare `{foo}` shorthand object property binding that needs a promoted
    /// temporary followup (the Babel `obj_prop.value == Identifier` case).
    Identifier(&'b oxc::IdentifierReference<'a>),
    Default {
        span: oxc_span::Span,
        default: &'b oxc::Expression<'a>,
        binding: FollowupBinding<'b, 'a>,
    },
}

enum FollowupBinding<'b, 'a> {
    Identifier(&'b oxc::IdentifierReference<'a>),
    Target(&'b oxc::AssignmentTarget<'a>),
}

/// Store `value` into the identifier-target `id` (a bare destructuring binding).
/// Mirrors the `PatternLike::Identifier` followup path of the original
/// `lower_assignment` (re-resolving the binding for the store).
fn lower_identifier_followup_store<'a>(
    builder: &mut HirBuilder<'a, '_>,
    span: Span,
    kind: InstructionKind,
    id: &oxc::IdentifierReference<'a>,
    value: Place,
) -> Result<Option<Place>, OxcDiagnostic> {
    let result = lower_identifier_for_assignment(
        builder,
        span,
        id.span,
        kind,
        id.name,
        builder.scope().resolve_reference(id),
    )?;
    match result {
        None => Ok(None),
        Some(IdentifierForAssignment::Global { name }) => {
            let t = lower_value_to_temporary(
                builder,
                InstructionValue::StoreGlobal { name, value, span: Some(span) },
            )?;
            Ok(Some(t))
        }
        Some(IdentifierForAssignment::Place(place)) => {
            if builder.is_context_identifier(builder.scope().resolve_reference(id)) {
                let t = lower_value_to_temporary(
                    builder,
                    InstructionValue::StoreContext {
                        lvalue: LValue { place, kind },
                        value,
                        span: Some(span),
                    },
                )?;
                Ok(Some(t))
            } else {
                let t = lower_value_to_temporary(
                    builder,
                    InstructionValue::StoreLocal {
                        lvalue: LValue { place, kind },
                        value,
                        span: Some(span),
                    },
                )?;
                Ok(Some(t))
            }
        }
    }
}

/// Lower a single destructuring followup (the recursion step shared by
/// `lower_assignment_target`).
fn lower_followup_target<'a>(
    builder: &mut HirBuilder<'a, '_>,
    kind: InstructionKind,
    target: FollowupTarget<'_, 'a>,
    value: Place,
    assignment_style: AssignmentStyle,
) -> Result<Option<Place>, OxcDiagnostic> {
    match target {
        FollowupTarget::Target(t) => {
            lower_assignment_target(builder, t.span(), kind, t, value, assignment_style)
        }
        FollowupTarget::MaybeDefault(m) => {
            lower_assignment_target_maybe_default(builder, kind, m, value, assignment_style)
        }
        FollowupTarget::Identifier(id) => {
            lower_identifier_followup_store(builder, id.span, kind, id, value)
        }
        FollowupTarget::Default { span, default, binding } => lower_assignment_target_default(
            builder,
            span,
            kind,
            default,
            binding,
            value,
            assignment_style,
        ),
    }
}

/// Lower an `AssignmentTargetMaybeDefault` (array element / object property
/// binding). The with-default wrapper (`[a = 1]`, `{a: b = 1}`) is the Babel
/// `AssignmentPattern` case.
fn lower_assignment_target_maybe_default<'a>(
    builder: &mut HirBuilder<'a, '_>,
    kind: InstructionKind,
    maybe: &oxc::AssignmentTargetMaybeDefault<'a>,
    value: Place,
    assignment_style: AssignmentStyle,
) -> Result<Option<Place>, OxcDiagnostic> {
    match maybe {
        oxc::AssignmentTargetMaybeDefault::AssignmentTargetWithDefault(with_default) => {
            lower_assignment_target_default(
                builder,
                with_default.span,
                kind,
                &with_default.init,
                FollowupBinding::Target(&with_default.binding),
                value,
                assignment_style,
            )
        }
        _ => {
            let target = maybe.as_assignment_target().unwrap();
            lower_assignment_target(builder, target.span(), kind, target, value, assignment_style)
        }
    }
}

/// Lower a default-value assignment target (`AssignmentPattern`): if `value ===
/// undefined`, use the default, else use `value`, then assign the result into the
/// inner binding. Faithful translation of the `PatternLike::AssignmentPattern` arm.
fn lower_assignment_target_default<'a>(
    builder: &mut HirBuilder<'a, '_>,
    span: oxc_span::Span,
    kind: InstructionKind,
    default: &oxc::Expression<'a>,
    binding: FollowupBinding<'_, 'a>,
    value: Place,
    assignment_style: AssignmentStyle,
) -> Result<Option<Place>, OxcDiagnostic> {
    let temp =
        lower_default_to_temp(builder, span, |b| lower_reorderable_expression(b, default), value)?;

    // Recursively assign the resolved value to the inner binding.
    match binding {
        FollowupBinding::Target(t) => {
            lower_assignment_target(builder, span, kind, t, temp, assignment_style)
        }
        FollowupBinding::Identifier(id) => {
            // `{foo = d}` shorthand: the binding is the identifier `foo` itself.
            lower_identifier_followup_store(builder, span, kind, id, temp)
        }
    }
}

/// Lower an oxc `ChainExpression` (`a?.b?.c()` etc.). oxc represents the whole
/// optional chain as one node wrapping nested member/call nodes carrying per-node
/// `.optional` flags; Babel instead split each link into
/// `Optional{Member,Call}Expression`. This fuses `convert_chain_expression` with
/// the original `lower_optional_member_expression` / `lower_optional_call_expression`
/// dispatch, reproducing the same `Optional` terminal / `OptionalCall`-`OptionalLoad`
/// HIR structure.
fn lower_chain_expression<'a>(
    builder: &mut HirBuilder<'a, '_>,
    chain: &oxc::ChainExpression<'a>,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    match &chain.expression {
        oxc::ChainElement::CallExpression(call) => {
            lower_optional_call_expression_impl(builder, syntax::call(call.as_ref()), None)
        }
        oxc::ChainElement::TSNonNullExpression(ts) => {
            // `foo?.bar!` — the non-null assertion wraps a chain-context expression.
            // The original lowered `TSNonNullExpression` by recursing into its inner
            // expression (span-transparent); preserve that, keeping chain awareness.
            lower_chain_subexpr(builder, OxcExpr(&ts.expression))
        }
        // The `@inherit MemberExpression` variants of `ChainElement`.
        oxc::ChainElement::StaticMemberExpression(_)
        | oxc::ChainElement::ComputedMemberExpression(_)
        | oxc::ChainElement::PrivateFieldExpression(_) => {
            let member = chain.expression.as_member_expression().unwrap();
            let place = lower_optional_member_expression_impl(builder, OxcMember(member), None)?.1;
            Ok(InstructionValue::LoadLocal { span: place.span, place })
        }
    }
}

// =============================================================================
// Function / arrow lowering
// =============================================================================

/// Lower a function/arrow expression to a `FunctionExpression` instruction value.
/// Mirrors the original `lower_function_to_value`.
fn lower_function_to_value<'a>(
    builder: &mut HirBuilder<'a, '_>,
    func: FunctionNode<'_, 'a>,
    expr_type: FunctionExpressionType,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let (span, name, name_span) = match func {
        FunctionNode::Arrow(arrow) => (Some(arrow.span), None, None),
        FunctionNode::Function(f) => {
            (Some(f.span), f.id.as_ref().map(|id| id.name), f.id.as_ref().map(|id| id.span))
        }
    };
    let lowered_func = lower_function(builder, func)?;
    Ok(InstructionValue::FunctionExpression {
        name,
        name_span,
        name_hint: None,
        lowered_func,
        expr_type,
        span,
    })
}

/// Lower a nested function/arrow node into a `LoweredFunction`. Mirrors the
/// original `lower_function`.
fn lower_function<'a>(
    builder: &mut HirBuilder<'a, '_>,
    func: FunctionNode<'_, 'a>,
) -> Result<LoweredFunction, OxcDiagnostic> {
    // Extract function parts from the AST node
    let (params, body, id, id_span, generator, is_async, func_span) = match func {
        FunctionNode::Arrow(arrow) => {
            let body = arrow.get_expression().map_or_else(
                || FunctionBody::Block(arrow.get_function_body().unwrap()),
                FunctionBody::Expression,
            );
            (arrow.params.as_ref(), body, None, None, false, arrow.r#async, arrow.span)
        }
        FunctionNode::Function(f) => {
            let body_ref = f.body.as_deref().expect("function expression has a body");
            (
                f.params.as_ref(),
                FunctionBody::Block(body_ref),
                f.id.as_ref().map(|id| id.name),
                f.id.as_ref().map(|id| id.span),
                f.generator,
                f.r#async,
                f.span,
            )
        }
    };

    let function_scope = func.scope_id().unwrap_or_else(|| builder.scope().program_scope());

    let component_scope = builder.component_scope();
    let scope = builder.scope();
    let ident_spans = builder.identifier_spans();

    lower_nested(builder, function_scope, |env, shared, merged_context| {
        lower_inner(
            params,
            body,
            id,
            id_span,
            generator,
            is_async,
            func_span,
            scope,
            env,
            shared,
            merged_context,
            function_scope,
            component_scope,
            false, // nested function
            ident_spans,
        )
    })
}

/// Lower a function declaration statement to a FunctionExpression + StoreLocal.
fn lower_function_declaration<'a>(
    builder: &mut HirBuilder<'a, '_>,
    func_decl: &oxc::Function<'a>,
) -> Result<(), OxcDiagnostic> {
    let span = func_decl.span;

    let func_name = func_decl.id.as_ref().map(|id| id.name);

    // Find the function's scope
    let function_scope =
        func_decl.scope_id.get().unwrap_or_else(|| builder.scope().program_scope());

    let component_scope = builder.component_scope();
    let scope = builder.scope();
    let ident_spans = builder.identifier_spans();

    let body_ref = func_decl.body.as_deref().expect("function declaration has a body");
    let lowered_func = lower_nested(builder, function_scope, |env, shared, merged_context| {
        lower_inner(
            func_decl.params.as_ref(),
            FunctionBody::Block(body_ref),
            func_decl.id.as_ref().map(|id| id.name),
            func_decl.id.as_ref().map(|id| id.span),
            func_decl.generator,
            func_decl.r#async,
            span,
            scope,
            env,
            shared,
            merged_context,
            function_scope,
            component_scope,
            false, // nested function
            ident_spans,
        )
    })?;

    // Emit FunctionExpression instruction
    let fn_value = InstructionValue::FunctionExpression {
        name: func_name,
        name_span: func_decl.id.as_ref().map(|id| id.span),
        name_hint: None,
        lowered_func,
        expr_type: FunctionExpressionType::FunctionDeclaration,
        span: Some(span),
    };
    let fn_place = lower_value_to_temporary(builder, fn_value)?;

    // Resolve the binding for the function name and store. TS resolves the id
    // via Babel's `path.scope.getBinding(name)`, which starts at the function's
    // OWN scope: a body-level local that shadows the function's name resolves
    // to that inner binding — storing the function into the shadow while
    // references elsewhere resolve to the hoisted binding in the parent scope.
    // This is a known TS quirk that we reproduce for parity (see
    // todo-repro-named-function-with-shadowed-local-same-name). Fall back to
    // node-based resolution when the scope walk fails (degraded scope info,
    // e.g. synthetic scopes, or backends that split function-body scopes).
    if let Some(name) = func_name
        && let Some(id_node) = &func_decl.id
    {
        let ident_span = id_node.span;
        let scope_binding = builder.get_function_declaration_binding(function_scope, name.as_str());
        let mut is_context = false;
        let binding = match scope_binding {
            Some(symbol_id) => {
                is_context = builder.is_context_binding(symbol_id);
                let binding_kind = crate::react_compiler_lowering::convert_binding_kind(
                    &builder.scope().binding_kind(symbol_id),
                );
                let identifier =
                    builder.resolve_binding_with_span(name, symbol_id, Some(ident_span))?;
                VariableBinding::Identifier { identifier, binding_kind }
            }
            None => {
                let mut binding = builder.resolve_identifier(
                    name,
                    ident_span,
                    builder.scope().resolve_binding_identifier(id_node),
                )?;
                if matches!(&binding, VariableBinding::Global { .. }) {
                    // For function redeclarations (e.g., `function x() {} function x() {}`),
                    // the redeclaration's identifier does not resolve as a declaration
                    // site (only the first declaration does). Retry with the binding
                    // found on the scope chain, resolving through its first declaration.
                    let fallback = {
                        let scope = builder.scope();
                        let scope_id =
                            func_decl.scope_id.get().unwrap_or_else(|| scope.program_scope());
                        scope.find_binding(scope_id, name.as_str())
                    };
                    if let Some(symbol_id) = fallback {
                        let symbol =
                            builder.scope().declaration_ident(symbol_id).map(|_| symbol_id);
                        binding = builder.resolve_identifier(name, ident_span, symbol)?;
                    }
                }
                if matches!(&binding, VariableBinding::Identifier { .. }) {
                    is_context = builder
                        .is_context_identifier(builder.scope().resolve_binding_identifier(id_node));
                }
                binding
            }
        };
        store_function_declaration(builder, binding, is_context, name, fn_place, span)?;
    }
    Ok(())
}

/// Lower a function expression used as an object method.
fn lower_function_for_object_method<'a>(
    builder: &mut HirBuilder<'a, '_>,
    method_span: oxc_span::Span,
    func: &oxc::Function<'a>,
    params: &oxc::FormalParameters<'a>,
    body: &oxc::FunctionBody<'a>,
    generator: bool,
    is_async: bool,
) -> Result<LoweredFunction, OxcDiagnostic> {
    let func_span = method_span;

    let function_scope = func.scope_id.get().unwrap_or_else(|| builder.scope().program_scope());

    let component_scope = builder.component_scope();
    let scope = builder.scope();
    let ident_spans = builder.identifier_spans();

    lower_nested(builder, function_scope, |env, shared, merged_context| {
        lower_inner(
            params,
            FunctionBody::Block(body),
            None,
            None,
            generator,
            is_async,
            func_span,
            scope,
            env,
            shared,
            merged_context,
            function_scope,
            component_scope,
            false, // nested function
            ident_spans,
        )
    })
}

fn capture_scopes(scope: &ScopeResolver<'_>, from: ScopeId, to: ScopeId) -> FxIndexSet<ScopeId> {
    let mut result = FxIndexSet::default();
    let mut current = Some(from);
    while let Some(scope_id) = current {
        result.insert(scope_id);
        if scope_id == to {
            break;
        }
        current = scope.scope_parent(scope_id);
    }
    result
}

struct TSEnumCaptureVisitor<'b> {
    scope: &'b ScopeResolver<'b>,
    captured_scopes: FxIndexSet<ScopeId>,
    found: bool,
}

impl<'a> Visit<'a> for TSEnumCaptureVisitor<'_> {
    fn visit_identifier_reference(&mut self, ident: &oxc::IdentifierReference<'a>) {
        if self.found {
            return;
        }
        self.found = self.scope.resolve_reference(ident).is_some_and(|symbol_id| {
            self.captured_scopes.contains(&self.scope.symbol_scope(symbol_id))
        });
    }
}

/// Whether an opaque enum would hide reads or writes of function-local bindings
/// from HIR analysis. Module bindings remain outside the captured scope range.
fn ts_enum_has_captured_reference<'a>(
    builder: &HirBuilder<'a, '_>,
    declaration: &oxc::TSEnumDeclaration<'a>,
) -> bool {
    let function_scope = builder.function_scope();
    let mut visitor = TSEnumCaptureVisitor {
        scope: builder.scope(),
        // Unlike the TS implementation, include the current function's locals:
        // opaque enum initializers can read or write them, and HIR optimization
        // must not erase those bindings or fold values across hidden writes.
        captured_scopes: capture_scopes(builder.scope(), function_scope, builder.component_scope()),
        found: false,
    };
    visitor.visit_ts_enum_declaration(declaration);
    visitor.found
}

fn lower_oxc_expression<'a>(
    builder: &mut HirBuilder<'a, '_>,
    expr: &oxc::Expression<'a>,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    match expr {
        oxc::Expression::Identifier(_)
        | oxc::Expression::NumericLiteral(_)
        | oxc::Expression::BinaryExpression(_)
        | oxc::Expression::StaticMemberExpression(_)
        | oxc::Expression::ComputedMemberExpression(_)
        | oxc::Expression::PrivateFieldExpression(_)
        | oxc::Expression::CallExpression(_)
        | oxc::Expression::ParenthesizedExpression(_)
        | oxc::Expression::TSNonNullExpression(_) => {
            unreachable!("handled by shared expression lowering")
        }
        oxc::Expression::NullLiteral(lit) => {
            Ok(InstructionValue::Primitive { value: PrimitiveValue::Null, span: Some(lit.span) })
        }
        oxc::Expression::BooleanLiteral(lit) => Ok(InstructionValue::Primitive {
            value: PrimitiveValue::Boolean(lit.value),
            span: Some(lit.span),
        }),
        oxc::Expression::StringLiteral(lit) => Ok(InstructionValue::Primitive {
            value: PrimitiveValue::String(lit.value),
            span: Some(lit.span),
        }),
        oxc::Expression::BigIntLiteral(lit) => {
            // Unlike the TS implementation, Oxc lowers BigInt literals. Oxlint opts
            // into reporting the upstream Todo while continuing to analyze the literal.
            if builder.environment().config.report_upstream_syntax_todos {
                builder.record_error(
                    diagnostics::todo_build_hir_lower_expression_handle_big_int_literal_expressions(
                        Some(lit.span),
                    ),
                )?;
            }
            Ok(InstructionValue::Primitive {
                value: PrimitiveValue::BigInt { value: lit.value, raw: lit.raw },
                span: Some(lit.span),
            })
        }
        oxc::Expression::RegExpLiteral(regexp) => Ok(InstructionValue::RegExpLiteral {
            pattern: regexp.regex.pattern.text,
            flags: Str::from_str_in(
                &regexp.regex.flags.to_string(),
                &builder.environment().allocator,
            ),
            span: Some(regexp.span),
        }),
        oxc::Expression::UnaryExpression(unary) => {
            let span = Some(unary.span);
            match unary.operator {
                oxc::UnaryOperator::Delete => {
                    // `delete obj.prop` / `delete obj[key]` mutate `obj`; lower to
                    // PropertyDelete / ComputedDelete so mutation inference (and the
                    // frozen-value check) sees the mutation, matching TS `BuildHIR`.
                    // Unwrap parens first: oxc keeps `delete (obj.prop)` as a
                    // `ParenthesizedExpression`, unlike Babel.
                    if let Some(member) =
                        unary.argument.without_parentheses().as_member_expression()
                    {
                        writes::delete(builder, OxcMember(member), unary.span)
                    } else {
                        // Anything else — a bare identifier, an optional chain
                        // (`delete obj?.prop`, kept as a `ChainExpression`), etc. — can't
                        // delete an object property; the fork rejects it rather than
                        // silently dropping the delete.
                        builder.record_error(
                            diagnostics::syntax_only_object_properties_can_deleted(span),
                        )?;
                        Ok(InstructionValue::Primitive { value: PrimitiveValue::Undefined, span })
                    }
                }
                op => control_flow::unary(builder, op, OxcExpr(&unary.argument), unary.span),
            }
        }
        oxc::Expression::LogicalExpression(logical) => control_flow::logical(
            builder,
            OxcExpr(&logical.left),
            logical.operator,
            OxcExpr(&logical.right),
            logical.span,
        ),
        oxc::Expression::ConditionalExpression(cond) => control_flow::conditional(
            builder,
            OxcExpr(&cond.test),
            OxcExpr(&cond.consequent),
            OxcExpr(&cond.alternate),
            cond.span,
        ),
        oxc::Expression::SequenceExpression(seq) => {
            control_flow::sequence(builder, seq.expressions.iter().map(OxcExpr), seq.span)
        }
        oxc::Expression::NewExpression(new_expr) => aggregates::construct(
            builder,
            OxcExpr(&new_expr.callee),
            &new_expr.arguments,
            new_expr.span,
        ),
        oxc::Expression::TemplateLiteral(tmpl) => aggregates::template(
            builder,
            None,
            tmpl.expressions.iter().map(OxcExpr),
            tmpl.quasis.iter().map(template_quasi_from_oxc),
            tmpl.span,
        ),
        oxc::Expression::TaggedTemplateExpression(tagged) => {
            let span = Some(tagged.span);

            // Upstream React Compiler bails on any interpolation here; the oxc port
            // instead lowers the tag plus every quasi and every `${...}`
            // subexpression (mirroring `TemplateLiteral`). This is a deliberate
            // divergence from the TS reference.
            // Unlike the TS implementation, this also compiles templates whose cooked
            // and raw values differ. Oxlint opts into reporting the upstream Todos
            // for both forms while continuing to analyze the template.
            if builder.environment().config.report_upstream_syntax_todos {
                if !tagged.quasi.expressions.is_empty() {
                    builder.record_error(
                        diagnostics::todo_build_hir_lower_expression_handle_tagged_template_with_interpolations(span),
                    )?;
                } else if tagged.quasi.quasis.first().is_some_and(|quasi| {
                    quasi.value.cooked.and_then(|cooked| cooked.as_str())
                        != Some(quasi.value.raw.as_str())
                }) {
                    builder.record_error(
                        diagnostics::todo_build_hir_lower_expression_handle_tagged_template_where_cooked_value_different_from_raw_value(span),
                    )?;
                }
            }
            aggregates::template(
                builder,
                Some((OxcExpr(&tagged.tag), tagged.quasi.span)),
                tagged.quasi.expressions.iter().map(OxcExpr),
                tagged.quasi.quasis.iter().map(template_quasi_from_oxc),
                tagged.span,
            )
        }
        oxc::Expression::AwaitExpression(await_expr) => {
            let span = Some(await_expr.span);
            let value = lower_expression_to_temporary(builder, OxcExpr(&await_expr.argument))?;
            Ok(InstructionValue::Await { value, span })
        }
        oxc::Expression::YieldExpression(yld) => {
            let span = Some(yld.span);
            builder.record_error(
                diagnostics::todo_build_hir_lower_expression_handle_yield_expression_expressions(
                    span,
                ),
            )?;
            Ok(InstructionValue::Primitive { value: PrimitiveValue::Undefined, span })
        }
        oxc::Expression::ImportMeta(import_meta) => Ok(InstructionValue::MetaProperty {
            meta: static_ident!("import"),
            property: static_ident!("meta"),
            span: Some(import_meta.span),
        }),
        oxc::Expression::NewTarget(new_target) => {
            let span = Some(new_target.span);
            builder.record_error(
                diagnostics::todo_build_hir_lower_expression_handle_meta_property_expressions_other_than_import_meta(span),
            )?;
            Ok(InstructionValue::Primitive { value: PrimitiveValue::Undefined, span })
        }
        oxc::Expression::ClassExpression(cls) => {
            let span = Some(cls.span);
            let diagnostic_span = Some(cls.id.as_ref().map_or_else(
                || Span::new(cls.span.start, cls.span.start.saturating_add(5).min(cls.span.end)),
                |id| Span::new(cls.span.start, id.span.end),
            ));
            builder.record_error(
                diagnostics::todo_build_hir_lower_expression_handle_class_expression_expressions(
                    diagnostic_span,
                ),
            )?;
            Ok(InstructionValue::Primitive { value: PrimitiveValue::Undefined, span })
        }
        oxc::Expression::Super(sup) => {
            let span = Some(sup.span);
            builder.record_error(
                diagnostics::todo_build_hir_lower_expression_handle_super_expressions(span),
            )?;
            Ok(InstructionValue::Primitive { value: PrimitiveValue::Undefined, span })
        }
        oxc::Expression::ThisExpression(this) => {
            let span = Some(this.span);
            builder.record_error(
                diagnostics::todo_build_hir_lower_expression_handle_this_expression_expressions(
                    span,
                ),
            )?;
            Ok(InstructionValue::Primitive { value: PrimitiveValue::Undefined, span })
        }
        oxc::Expression::ImportExpression(imp) => {
            // oxc's `import(source, options?)` maps to Babel's
            // `CallExpression { callee: Import, arguments: [source] + options? }`.
            // The `Import` keyword callee bails (records an error), then the source
            // and options arguments are lowered left-to-right.
            let span = Some(imp.span);
            // The `import` keyword has no standalone node in oxc; synthesize its
            // span ([start, start+6)) so the callee bail error and temporary carry
            // the keyword span, matching Babel's `Import` node span.
            let import_keyword_span = Some(oxc_span::Span::new(imp.span.start, imp.span.start + 6));
            let callee = lower_import_keyword_to_temporary(builder, &import_keyword_span)?;
            let alloc = builder.environment().allocator;
            let mut args = ArenaVec::new_in(&alloc);
            let source = lower_expression_to_temporary(builder, OxcExpr(&imp.source))?;
            args.push(PlaceOrSpread::Place(source));
            if let Some(options) = &imp.options {
                let options = lower_expression_to_temporary(builder, OxcExpr(options))?;
                args.push(PlaceOrSpread::Place(options));
            }
            Ok(InstructionValue::CallExpression { callee, args, span })
        }
        oxc::Expression::PrivateInExpression(priv_in) => {
            // `#f in obj` maps to Babel's `BinaryExpression { op: In, left: PrivateName, right }`.
            // The PrivateName left operand bails (records an error), then the right
            // operand is lowered.
            let span = Some(priv_in.span);
            let left = lower_private_name_to_temporary(builder, priv_in.left.span)?;
            let right = lower_expression_to_temporary(builder, OxcExpr(&priv_in.right))?;
            Ok(InstructionValue::BinaryExpression {
                operator: BinaryOperator::In,
                left,
                right,
                span,
            })
        }
        oxc::Expression::UpdateExpression(update) => {
            let span = Some(update.span);
            match simple_assignment_target_ref_from_simple(&update.argument) {
                Some(SimpleAssignmentTargetRef::Member(member)) => writes::update(
                    builder,
                    OxcMember(member),
                    update.operator,
                    update.prefix,
                    update.span,
                ),
                Some(SimpleAssignmentTargetRef::Identifier(ident)) => control_flow::update(
                    builder,
                    ident.name,
                    ident.span,
                    builder.scope().resolve_reference(ident),
                    update.operator,
                    update.prefix,
                    update.span,
                ),
                None => {
                    builder.record_error(
                        diagnostics::todo_update_expression_unsupported_argument_type(span),
                    )?;
                    Ok(InstructionValue::Primitive { value: PrimitiveValue::Undefined, span })
                }
            }
        }
        // `x as T` / `x satisfies T` / `<T>x` lower the inner expression to a
        // temporary and emit a `TypeCastExpression` carrying the type metadata,
        // mirroring the original Babel logic.
        oxc::Expression::TSAsExpression(ts) => {
            lower_type_cast_expression(builder, ts.span, &ts.expression, &ts.type_annotation, false)
        }
        oxc::Expression::TSSatisfiesExpression(ts) => {
            lower_type_cast_expression(builder, ts.span, &ts.expression, &ts.type_annotation, true)
        }
        oxc::Expression::TSTypeAssertion(ts) => {
            lower_type_cast_expression(builder, ts.span, &ts.expression, &ts.type_annotation, false)
        }
        oxc::Expression::TSInstantiationExpression(ts) => {
            lower_expression(builder, OxcExpr(&ts.expression))
        }
        oxc::Expression::V8IntrinsicExpression(_) => {
            unreachable!(
                "V8IntrinsicExpression: oxc does not emit this without ParseOptions::allow_v8_intrinsics"
            )
        }
        oxc::Expression::ObjectExpression(obj) => {
            aggregates::object(builder, obj.span, obj.properties.iter(), |builder, prop| {
                use aggregates::Property;
                Ok(match prop {
                    oxc::ObjectPropertyKind::MethodProperty(p) => {
                        lower_object_method(builder, p)?.map(Property::Lowered)
                    }
                    oxc::ObjectPropertyKind::ObjectProperty(p) => {
                        if p.shorthand
                            && let oxc::Expression::Identifier(id) = &p.value
                        {
                            Some(aggregates::shorthand::<OxcExpr>(
                                builder,
                                id.name,
                                id.span,
                                id.reference_id.get(),
                            )?)
                        } else {
                            lower_object_property_key(builder, &p.key)?
                                .map(|key| Property::Value(key, OxcExpr(&p.value)))
                        }
                    }
                    oxc::ObjectPropertyKind::SpreadProperty(s) => {
                        Some(Property::Spread(OxcExpr(&s.argument), s.span))
                    }
                })
            })
        }
        oxc::Expression::ArrayExpression(arr) => aggregates::array(
            builder,
            arr.span,
            arr.elements.iter().map(|element| {
                use aggregates::Element;
                match element {
                    oxc::ArrayExpressionElement::Elision(_) => Element::Hole,
                    oxc::ArrayExpressionElement::SpreadElement(s) => {
                        Element::Spread(OxcExpr(&s.argument), s.span)
                    }
                    _ => Element::Value(OxcExpr(element.to_expression())),
                }
            }),
        ),
        oxc::Expression::JSXElement(jsx_element) => {
            jsx::lower_jsx(builder, jsx::OxcJsx::Element(jsx_element))
        }
        oxc::Expression::JSXFragment(jsx_fragment) => {
            jsx::lower_jsx(builder, jsx::OxcJsx::Fragment(jsx_fragment))
        }
        oxc::Expression::ChainExpression(chain) => lower_chain_expression(builder, chain),
        oxc::Expression::ArrowFunctionExpression(arrow) => lower_function_to_value(
            builder,
            FunctionNode::Arrow(arrow),
            FunctionExpressionType::ArrowFunctionExpression,
        ),
        oxc::Expression::FunctionExpression(func) => lower_function_to_value(
            builder,
            FunctionNode::Function(func),
            FunctionExpressionType::FunctionExpression,
        ),
        oxc::Expression::AssignmentExpression(assign) => {
            lower_assignment_expression(builder, assign)
        }
    }
}

fn lower_assignment_expression<'a>(
    builder: &mut HirBuilder<'a, '_>,
    assign: &oxc::AssignmentExpression<'a>,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let span = Some(assign.span);

    if matches!(assign.operator, oxc::AssignmentOperator::Assign) {
        if let Some(SimpleAssignmentTargetRef::Member(member)) =
            simple_assignment_target_ref(&assign.left)
        {
            return writes::assign(builder, OxcMember(member), OxcExpr(&assign.right));
        }
        match &assign.left {
            oxc::AssignmentTarget::AssignmentTargetIdentifier(ident) => lower_name_assignment(
                builder,
                ident.name,
                ident.span,
                ident.reference_id.get(),
                OxcExpr(&assign.right),
            ),
            _ => {
                // Destructuring assignment
                let right = lower_expression_to_temporary(builder, OxcExpr(&assign.right))?;
                let result = lower_assignment_target(
                    builder,
                    assign.left.span(),
                    InstructionKind::Reassign,
                    &assign.left,
                    right,
                    AssignmentStyle::Destructure,
                )?;
                match result {
                    Some(place) => Ok(InstructionValue::LoadLocal { place, span: place.span }),
                    None => Ok(InstructionValue::LoadLocal { place: right, span }),
                }
            }
        }
    } else if let Some(operator) = assign.operator.to_logical_operator() {
        let target = simple_assignment_target_ref(&assign.left).map(|target| match target {
            SimpleAssignmentTargetRef::Identifier(id) => {
                writes::Target::Identifier(patterns::Name {
                    name: id.name,
                    span: id.span,
                    symbol: builder.scope().resolve_reference(id),
                })
            }
            SimpleAssignmentTargetRef::Member(member) => writes::Target::Member(OxcMember(member)),
        });
        writes::logical(
            builder,
            target,
            assign.left.span(),
            operator,
            OxcExpr(&assign.right),
            assign.span,
        )
    } else {
        // Compound assignment operators
        let binary_op = match assign.operator {
            oxc::AssignmentOperator::Addition => BinaryOperator::Addition,
            oxc::AssignmentOperator::Subtraction => BinaryOperator::Subtraction,
            oxc::AssignmentOperator::Multiplication => BinaryOperator::Multiplication,
            oxc::AssignmentOperator::Division => BinaryOperator::Division,
            oxc::AssignmentOperator::Remainder => BinaryOperator::Remainder,
            oxc::AssignmentOperator::Exponential => BinaryOperator::Exponential,
            oxc::AssignmentOperator::ShiftLeft => BinaryOperator::ShiftLeft,
            oxc::AssignmentOperator::ShiftRight => BinaryOperator::ShiftRight,
            oxc::AssignmentOperator::ShiftRightZeroFill => BinaryOperator::ShiftRightZeroFill,
            oxc::AssignmentOperator::BitwiseOR => BinaryOperator::BitwiseOR,
            oxc::AssignmentOperator::BitwiseXOR => BinaryOperator::BitwiseXOR,
            oxc::AssignmentOperator::BitwiseAnd => BinaryOperator::BitwiseAnd,
            oxc::AssignmentOperator::LogicalOr
            | oxc::AssignmentOperator::LogicalAnd
            | oxc::AssignmentOperator::LogicalNullish
            | oxc::AssignmentOperator::Assign => unreachable!(),
        };

        match simple_assignment_target_ref(&assign.left) {
            Some(SimpleAssignmentTargetRef::Identifier(ident)) => control_flow::compound(
                builder,
                ident.name,
                ident.span,
                ident.reference_id.get(),
                binary_op,
                OxcExpr(&assign.right),
                assign.span,
            ),
            Some(SimpleAssignmentTargetRef::Member(member)) => {
                writes::compound(builder, OxcMember(member), binary_op, OxcExpr(&assign.right))
            }
            None => {
                builder.record_error(
                    diagnostics::todo_compound_assignment_complex_pattern_not_yet_supported(span),
                )?;
                Ok(InstructionValue::Primitive { value: PrimitiveValue::Undefined, span })
            }
        }
    }
}

/// Get the Babel-style type name of an oxc `Expression` node. Mirrors the
/// original `expression_type_name` (which read Babel-shaped variants), mapping
/// oxc's split member/chain shapes back to the Babel names the original emitted
/// (e.g. `StaticMemberExpression`/`ComputedMemberExpression`/`PrivateFieldExpression`
/// → "MemberExpression"; `ChainExpression` → "OptionalMemberExpression").
fn expression_type_name(expr: &oxc::Expression) -> &'static str {
    match expr {
        oxc::Expression::Identifier(_) => "Identifier",
        oxc::Expression::StringLiteral(_) => "StringLiteral",
        oxc::Expression::NumericLiteral(_) => "NumericLiteral",
        oxc::Expression::BooleanLiteral(_) => "BooleanLiteral",
        oxc::Expression::NullLiteral(_) => "NullLiteral",
        oxc::Expression::BigIntLiteral(_) => "BigIntLiteral",
        oxc::Expression::RegExpLiteral(_) => "RegExpLiteral",
        oxc::Expression::CallExpression(_) => "CallExpression",
        oxc::Expression::StaticMemberExpression(_)
        | oxc::Expression::ComputedMemberExpression(_)
        | oxc::Expression::PrivateFieldExpression(_) => "MemberExpression",
        oxc::Expression::ChainExpression(_) => "OptionalMemberExpression",
        oxc::Expression::BinaryExpression(_) => "BinaryExpression",
        oxc::Expression::PrivateInExpression(_) => "BinaryExpression",
        oxc::Expression::LogicalExpression(_) => "LogicalExpression",
        oxc::Expression::UnaryExpression(_) => "UnaryExpression",
        oxc::Expression::UpdateExpression(_) => "UpdateExpression",
        oxc::Expression::ConditionalExpression(_) => "ConditionalExpression",
        oxc::Expression::AssignmentExpression(_) => "AssignmentExpression",
        oxc::Expression::SequenceExpression(_) => "SequenceExpression",
        oxc::Expression::ArrowFunctionExpression(_) => "ArrowFunctionExpression",
        oxc::Expression::FunctionExpression(_) => "FunctionExpression",
        oxc::Expression::ObjectExpression(_) => "ObjectExpression",
        oxc::Expression::ArrayExpression(_) => "ArrayExpression",
        oxc::Expression::NewExpression(_) => "NewExpression",
        oxc::Expression::TemplateLiteral(_) => "TemplateLiteral",
        oxc::Expression::TaggedTemplateExpression(_) => "TaggedTemplateExpression",
        oxc::Expression::AwaitExpression(_) => "AwaitExpression",
        oxc::Expression::YieldExpression(_) => "YieldExpression",
        oxc::Expression::ImportMeta(_) | oxc::Expression::NewTarget(_) => "MetaProperty",
        oxc::Expression::ClassExpression(_) => "ClassExpression",
        oxc::Expression::Super(_) => "Super",
        oxc::Expression::ImportExpression(_) => "Import",
        oxc::Expression::ThisExpression(_) => "ThisExpression",
        oxc::Expression::ParenthesizedExpression(_) => "ParenthesizedExpression",
        oxc::Expression::JSXElement(_) => "JSXElement",
        oxc::Expression::JSXFragment(_) => "JSXFragment",
        oxc::Expression::TSAsExpression(_) => "TSAsExpression",
        oxc::Expression::TSSatisfiesExpression(_) => "TSSatisfiesExpression",
        oxc::Expression::TSNonNullExpression(_) => "TSNonNullExpression",
        oxc::Expression::TSTypeAssertion(_) => "TSTypeAssertion",
        oxc::Expression::TSInstantiationExpression(_) => "TSInstantiationExpression",
        oxc::Expression::V8IntrinsicExpression(_) => "V8IntrinsicExpression",
    }
}

/// Lower an oxc object getter/setter/method. Faithful to the original
/// `lower_object_method`: `get`/`set` record a Todo error and are skipped. The
/// `method` case lowers the key and the nested function
/// (`lower_function_for_object_method`) and emits an `ObjectMethod` instruction
/// value.
fn lower_object_method<'a>(
    builder: &mut HirBuilder<'a, '_>,
    method: &oxc::ObjectMethodProperty<'a>,
) -> Result<Option<ObjectProperty<'a>>, OxcDiagnostic> {
    let kind_str = match method.kind {
        oxc::ObjectMethodKind::Method => None,
        oxc::ObjectMethodKind::Get => Some("get"),
        oxc::ObjectMethodKind::Set => Some("set"),
    };
    if let Some(kind_str) = kind_str {
        let kind_span = Span::new(
            method.span.start,
            method.span.start.saturating_add(kind_str.len() as u32).min(method.span.end),
        );
        builder.record_error(diagnostics::unsupported_object_method(kind_str, kind_span))?;
        return Ok(None);
    }

    let key = lower_object_property_key(builder, &method.key)?
        .unwrap_or(ObjectPropertyKey::String { name: Ident::empty(), span: None });

    let func = &method.value;
    let body = func.body.as_ref().expect("object method always has a body");
    let lowered_func = lower_function_for_object_method(
        builder,
        method.span,
        func,
        &func.params,
        body,
        func.generator,
        func.r#async,
    )?;

    aggregates::method(builder, key, method.span, lowered_func).map(Some)
}

/// Lower an object property key. Faithful to the original `lower_object_property_key`.
fn lower_object_property_key<'a>(
    builder: &mut HirBuilder<'a, '_>,
    key: &oxc::PropertyKey<'a>,
) -> Result<Option<ObjectPropertyKey<'a>>, OxcDiagnostic> {
    match key {
        // `{ ["__proto__"]: v }` defines an own property, while the non-computed
        // `"__proto__": v` sets the prototype, so the key must stay computed.
        oxc::PropertyKey::StaticStringLiteral(lit) | oxc::PropertyKey::StringLiteral(lit)
            if !(key.is_computed() && lit.value == "__proto__") =>
        {
            let Some(name) = lit.value.as_str() else {
                // Record the diagnostic so the compiler discards this function's partial HIR.
                let error =
                    diagnostics::todo_unsupported_key_type_object_expression(Some(lit.span));
                builder.record_error(error.clone())?;
                return Err(error);
            };
            Ok(Some(ObjectPropertyKey::String { name: Ident::from(name), span: Some(lit.span) }))
        }
        oxc::PropertyKey::StaticIdentifier(ident) => {
            Ok(Some(ObjectPropertyKey::Identifier { name: ident.name, span: Some(ident.span) }))
        }
        oxc::PropertyKey::StaticNumericLiteral(lit) => {
            Ok(Some(aggregates::numeric_key(builder, lit.value, lit.span)))
        }
        // BigInt property keys are coerced to their canonical decimal string at
        // runtime. Preserve that value rather than the source spelling so keys
        // such as `0x10n` and `16n` remain equivalent.
        oxc::PropertyKey::StaticBigIntLiteral(lit) => Ok(Some(ObjectPropertyKey::String {
            name: Ident::from(lit.value.as_str()),
            span: Some(lit.span),
        })),
        oxc::PropertyKey::PrivateIdentifier(_) => {
            builder.record_error(diagnostics::todo_unsupported_key_type_object_expression(
                None::<Span>,
            ))?;
            Ok(None)
        }
        _ => aggregates::computed_key(builder, OxcExpr(key.to_expression())).map(Some),
    }
}

/// Whether a computed property key can be represented without evaluating an expression.
fn is_static_property_key(key: &oxc::PropertyKey<'_>) -> bool {
    matches!(key, oxc::PropertyKey::StringLiteral(_))
}

/// Lower a reorderable expression. Faithful to the original
/// `lower_reorderable_expression`: records an error when the expression cannot be
/// safely reordered, then lowers it to a temporary regardless.
fn lower_reorderable_expression<'a>(
    builder: &mut HirBuilder<'a, '_>,
    expr: &oxc::Expression<'a>,
) -> Result<Place, OxcDiagnostic> {
    if !is_reorderable_expression(builder, expr, true) {
        let diagnostic_span = match expr {
            oxc::Expression::FunctionExpression(function) => {
                FunctionNode::Function(function).diagnostic_span()
            }
            oxc::Expression::ArrowFunctionExpression(arrow) => {
                FunctionNode::Arrow(arrow).diagnostic_span()
            }
            _ => expr.span(),
        };
        builder.record_error(diagnostics::unsafe_reorderable_expression(
            expression_type_name(expr),
            diagnostic_span,
        ))?;
    }
    lower_expression_to_temporary(builder, OxcExpr(expr))
}

/// Faithful to the original `is_reorderable_expression`. oxc's split member
/// shapes (Static/Computed/PrivateField) map to the original `MemberExpression`
/// arm; optional chains (`ChainExpression`) were not handled by the original
/// (`OptionalMemberExpression` fell to `_ => false`), so they return false here.
fn is_reorderable_expression(
    builder: &HirBuilder<'_, '_>,
    expr: &oxc::Expression,
    allow_local_identifiers: bool,
) -> bool {
    match expr {
        oxc::Expression::Identifier(ident) => {
            match builder.scope().resolve_reference(ident) {
                None => {
                    // global, safe to reorder
                    true
                }
                Some(symbol_id) => {
                    if builder.scope().symbol_scope(symbol_id) == builder.scope().program_scope() {
                        // Module-scope binding (ModuleLocal, imports), safe to reorder
                        true
                    } else {
                        allow_local_identifiers
                    }
                }
            }
        }
        oxc::Expression::RegExpLiteral(_)
        | oxc::Expression::StringLiteral(_)
        | oxc::Expression::NumericLiteral(_)
        | oxc::Expression::NullLiteral(_)
        | oxc::Expression::BooleanLiteral(_)
        | oxc::Expression::BigIntLiteral(_) => true,
        oxc::Expression::UnaryExpression(unary) => {
            matches!(
                unary.operator,
                oxc::UnaryOperator::LogicalNot
                    | oxc::UnaryOperator::UnaryPlus
                    | oxc::UnaryOperator::UnaryNegation
            ) && is_reorderable_expression(builder, &unary.argument, allow_local_identifiers)
        }
        oxc::Expression::LogicalExpression(logical) => {
            is_reorderable_expression(builder, &logical.left, allow_local_identifiers)
                && is_reorderable_expression(builder, &logical.right, allow_local_identifiers)
        }
        oxc::Expression::ConditionalExpression(cond) => {
            is_reorderable_expression(builder, &cond.test, allow_local_identifiers)
                && is_reorderable_expression(builder, &cond.consequent, allow_local_identifiers)
                && is_reorderable_expression(builder, &cond.alternate, allow_local_identifiers)
        }
        oxc::Expression::ArrayExpression(arr) => arr.elements.iter().all(|element| match element {
            oxc::ArrayExpressionElement::Elision(_) => false, // holes are not reorderable
            // A spread is a Babel `Expression::SpreadElement`, which the original
            // hit via the catch-all `_ => false` (no SpreadElement arm), so any
            // array containing a spread is not reorderable.
            oxc::ArrayExpressionElement::SpreadElement(_) => false,
            _ => {
                is_reorderable_expression(builder, element.to_expression(), allow_local_identifiers)
            }
        }),
        oxc::Expression::ObjectExpression(obj) => obj.properties.iter().all(|prop| match prop {
            oxc::ObjectPropertyKind::ObjectProperty(p) => {
                !p.key.is_computed()
                    && is_reorderable_expression(builder, &p.value, allow_local_identifiers)
            }
            _ => false,
        }),
        oxc::Expression::StaticMemberExpression(_)
        | oxc::Expression::ComputedMemberExpression(_)
        | oxc::Expression::PrivateFieldExpression(_) => {
            // Allow member expressions where the innermost object is a global or module-local
            let mut inner = expr;
            loop {
                inner = match inner {
                    oxc::Expression::StaticMemberExpression(m) => &m.object,
                    oxc::Expression::ComputedMemberExpression(m) => &m.object,
                    oxc::Expression::PrivateFieldExpression(m) => &m.object,
                    _ => break,
                };
            }
            if let oxc::Expression::Identifier(ident) = inner {
                match builder.scope().resolve_reference(ident) {
                    None => true, // global
                    Some(symbol_id) => {
                        // Module-scope bindings (ModuleLocal, imports) and inline enum
                        // objects are safe to read while lowering reorderable case tests.
                        builder.scope().symbol_scope(symbol_id) == builder.scope().program_scope()
                            || builder.scope().decl_kind(symbol_id) == DeclKind::TSEnumDeclaration
                    }
                }
            } else {
                false
            }
        }
        oxc::Expression::ArrowFunctionExpression(arrow) => {
            if let Some(expression) = arrow.get_expression() {
                is_reorderable_expression(builder, expression, false)
            } else {
                arrow.get_function_body().unwrap().statements.is_empty()
            }
        }
        oxc::Expression::CallExpression(call) => {
            is_reorderable_expression(builder, &call.callee, allow_local_identifiers)
                && call.arguments.iter().all(|arg| match arg {
                    // A spread argument is a Babel `Expression::SpreadElement`,
                    // which the original hit via the catch-all `_ => false`.
                    oxc::Argument::SpreadElement(_) => false,
                    _ => is_reorderable_expression(
                        builder,
                        arg.to_expression(),
                        allow_local_identifiers,
                    ),
                })
        }
        oxc::Expression::NewExpression(new_expr) => {
            is_reorderable_expression(builder, &new_expr.callee, allow_local_identifiers)
                && new_expr.arguments.iter().all(|arg| match arg {
                    // A spread argument is a Babel `Expression::SpreadElement`,
                    // which the original hit via the catch-all `_ => false`.
                    oxc::Argument::SpreadElement(_) => false,
                    _ => is_reorderable_expression(
                        builder,
                        arg.to_expression(),
                        allow_local_identifiers,
                    ),
                })
        }
        // TypeScript type wrappers: recurse into the inner expression.
        oxc::Expression::TSAsExpression(ts) => {
            is_reorderable_expression(builder, &ts.expression, allow_local_identifiers)
        }
        oxc::Expression::TSSatisfiesExpression(ts) => {
            is_reorderable_expression(builder, &ts.expression, allow_local_identifiers)
        }
        oxc::Expression::TSNonNullExpression(ts) => {
            is_reorderable_expression(builder, &ts.expression, allow_local_identifiers)
        }
        oxc::Expression::TSInstantiationExpression(ts) => {
            is_reorderable_expression(builder, &ts.expression, allow_local_identifiers)
        }
        oxc::Expression::TSTypeAssertion(ts) => {
            is_reorderable_expression(builder, &ts.expression, allow_local_identifiers)
        }
        oxc::Expression::ParenthesizedExpression(p) => {
            is_reorderable_expression(builder, &p.expression, allow_local_identifiers)
        }
        _ => false,
    }
}

fn source_block_span(stmt: &oxc::Statement<'_>) -> Option<Span> {
    match stmt {
        oxc::Statement::BlockStatement(block) => Some(block.span),
        _ => None,
    }
}

fn lower_for_init<'a>(
    builder: &mut HirBuilder<'a, '_>,
    stmt: &oxc::ForStatement<'a>,
) -> Result<Option<Span>, OxcDiagnostic> {
    match &stmt.init {
        None => Ok(None),
        Some(oxc::ForStatementInit::VariableDeclaration(v)) => {
            lower_variable_declaration(builder, v)?;
            Ok(Some(v.span))
        }
        Some(init) => {
            let expr = init.to_expression();
            builder.record_error(diagnostics::todo_build_hir_lower_statement_handle_non_variable_initialization_statement(Some(stmt.span)))?;
            control_flow::expression(builder, OxcExpr(expr))?;
            Ok(Some(expr.span()))
        }
    }
}

fn lower_try_statement<'a>(
    builder: &mut HirBuilder<'a, '_>,
    try_stmt: &oxc::TryStatement<'a>,
    parent_scope: Option<ScopeId>,
) -> Result<(), OxcDiagnostic> {
    let try_keyword_span = Some(Span::new(
        try_stmt.span.start,
        try_stmt.span.start.saturating_add(3).min(try_stmt.span.end),
    ));
    let finally_keyword_span = try_stmt
        .finalizer
        .as_ref()
        .map(|finalizer| Span::new(try_stmt.block.span.end, finalizer.span.start));

    let handler_clause = match &try_stmt.handler {
        Some(h) => h,
        None => {
            // Preserve the reserved continuation in lint mode.
            builder.reserve(BlockKind::Block);
            builder.record_error(
                diagnostics::todo_build_hir_lower_statement_handle_try_statement_without_catch_clause(
                    try_keyword_span,
                    finally_keyword_span,
                ),
            )?;
            // The function is not compiled, but lint rules still analyze it, so
            // lower both blocks for them to see the values they use.
            lower_block_statement(
                builder,
                &try_stmt.block.body,
                try_stmt.block.scope_id.get(),
                parent_scope,
            )?;
            lower_finally_block(builder, try_stmt, parent_scope)?;
            return Ok(());
        }
    };

    if let Some(finalizer) = &try_stmt.finalizer {
        let finalizer_clause_span = Some(Span::new(handler_clause.span.end, finalizer.span.start));
        builder.record_error(
            diagnostics::todo_build_hir_lower_statement_handle_try_statement_finalizer_finally_clause(finalizer_clause_span),
        )?;
    }

    // Set up handler binding if catch has a param
    let pattern = if let Some(param) = &handler_clause.param {
        // Check for destructuring in catch clause params.
        // Match TS behavior: Babel doesn't register destructured catch bindings
        // in its scope, so resolveIdentifier fails and records an invariant error.
        let is_destructuring = matches!(
            &param.pattern,
            oxc::BindingPattern::ObjectPattern(_) | oxc::BindingPattern::ArrayPattern(_)
        );
        if is_destructuring {
            let mut id_spans = Vec::new();
            collect_catch_pattern_identifier_spans(&param.pattern, &mut id_spans);
            for id_span in id_spans {
                builder.record_error(
                    diagnostics::invariant_build_hir_lower_assignment_could_not_find_binding_declaration(id_span),
                )?;
            }
            None
        } else {
            Some(&param.pattern)
        }
    } else {
        None
    };

    control_flow::TryCatch {
        span: try_stmt.span,
        block_span: try_stmt.block.span,
        handler_span: handler_clause.span,
        handler_body_span: handler_clause.body.span,
        parameter: pattern.map(GetSpan::span),
    }
    .lower(
        builder,
        |builder| {
            lower_block_statement(
                builder,
                &try_stmt.block.body,
                try_stmt.block.scope_id.get(),
                parent_scope,
            )
        },
        |builder, binding| {
            if let Some((place, pattern)) = binding.zip(pattern) {
                // Unlike the TS implementation, reserve `Catch` for the handler temporary.
                // Codegen skips `Catch` stores, leaving captured, reassigned bindings undeclared.
                lower_binding_assignment(
                    builder,
                    pattern.span(),
                    InstructionKind::Let,
                    pattern,
                    place,
                    AssignmentStyle::Assignment,
                )?;
            }
            // Lower the catch body using lower_block_statement to get hoisting support.
            // Use the catch clause's scope (which contains the catch param binding).
            // Fall back to the body block's own scope if the catch clause scope is missing.
            let catch_scope =
                handler_clause.scope_id.get().or_else(|| handler_clause.body.scope_id.get());
            if let Some(scope_id) = catch_scope {
                lower_block_statement_with_scope(builder, &handler_clause.body.body, scope_id)?;
            } else {
                lower_block_statement(
                    builder,
                    &handler_clause.body.body,
                    handler_clause.body.scope_id.get(),
                    parent_scope,
                )?;
            }
            Ok(())
        },
    )?;
    lower_finally_block(builder, try_stmt, parent_scope)
}

fn lower_statement<'a>(
    builder: &mut HirBuilder<'a, '_>,
    stmt: &oxc::Statement<'a>,
    label: Option<Ident<'a>>,
    parent_scope: Option<crate::scope::ScopeId>,
) -> Result<(), OxcDiagnostic> {
    match stmt {
        oxc::Statement::EmptyStatement(_) => {}
        oxc::Statement::DebuggerStatement(dbg) => control_flow::debugger(builder, dbg.span)?,
        oxc::Statement::ExpressionStatement(stmt) => {
            control_flow::expression(builder, OxcExpr(&stmt.expression))?
        }
        oxc::Statement::ReturnStatement(ret) => {
            control_flow::return_statement(builder, ret.argument.as_ref().map(OxcExpr), ret.span)?
        }
        oxc::Statement::ThrowStatement(throw) => {
            control_flow::throw_statement(builder, OxcExpr(&throw.argument), throw.span)?
        }
        oxc::Statement::BlockStatement(block) => {
            lower_block_statement(builder, &block.body, block.scope_id.get(), parent_scope)?;
        }
        oxc::Statement::VariableDeclaration(var_decl) => {
            lower_variable_declaration(builder, var_decl)?;
        }
        oxc::Statement::FunctionDeclaration(func_decl) if func_decl.body.is_some() => {
            lower_function_declaration(builder, func_decl)?;
        }
        oxc::Statement::IfStatement(stmt) => control_flow::if_statement(
            builder,
            OxcExpr(&stmt.test),
            OxcStatement(&stmt.consequent, parent_scope),
            stmt.alternate.as_ref().map(|s| OxcStatement(s, parent_scope)),
            stmt.span,
        )?,
        oxc::Statement::ForStatement(stmt) => control_flow::Loop {
            body: OxcStatement(&stmt.body, parent_scope),
            label,
            span: stmt.span,
        }
        .for_statement(
            builder,
            |builder| lower_for_init(builder, stmt),
            stmt.test.as_ref().map(OxcExpr),
            stmt.update.as_ref().map(OxcExpr),
        )?,
        oxc::Statement::WhileStatement(stmt) => control_flow::Loop {
            body: OxcStatement(&stmt.body, parent_scope),
            label,
            span: stmt.span,
        }
        .while_statement(builder, OxcExpr(&stmt.test), false)?,
        oxc::Statement::DoWhileStatement(stmt) => control_flow::Loop {
            body: OxcStatement(&stmt.body, parent_scope),
            label,
            span: stmt.span,
        }
        .while_statement(builder, OxcExpr(&stmt.test), true)?,
        oxc::Statement::ForInStatement(stmt) => control_flow::Loop {
            body: OxcStatement(&stmt.body, parent_scope),
            label,
            span: stmt.span,
        }
        .for_each(
            builder,
            control_flow::Iteration::In,
            stmt.left.span(),
            OxcExpr(&stmt.right),
            |builder, value| lower_for_in_of_left(builder, &stmt.left, stmt.left.span(), value),
        )?,
        oxc::Statement::ForOfStatement(stmt) => control_flow::Loop {
            body: OxcStatement(&stmt.body, parent_scope),
            label,
            span: stmt.span,
        }
        .for_each(
            builder,
            if stmt.r#await {
                control_flow::Iteration::AwaitOf
            } else {
                control_flow::Iteration::Of
            },
            stmt.left.span(),
            OxcExpr(&stmt.right),
            |builder, value| lower_for_in_of_left(builder, &stmt.left, stmt.left.span(), value),
        )?,
        oxc::Statement::SwitchStatement(stmt) => control_flow::switch(
            builder,
            OxcExpr(&stmt.discriminant),
            label,
            stmt.span,
            stmt.cases.iter().map(|case| {
                (
                    case.test.as_ref().map(OxcExpr),
                    case.consequent.iter().map(|s| OxcStatement(s, parent_scope)),
                    case.span,
                )
            }),
            |builder, test| lower_reorderable_expression(builder, test.0),
        )?,
        oxc::Statement::TryStatement(stmt) => lower_try_statement(builder, stmt, parent_scope)?,
        oxc::Statement::BreakStatement(stmt) => control_flow::jump(
            builder,
            control_flow::Jump::Break,
            stmt.label.as_ref().map(|l| l.name.as_str()),
            stmt.span,
        )?,
        oxc::Statement::ContinueStatement(stmt) => control_flow::jump(
            builder,
            control_flow::Jump::Continue,
            stmt.label.as_ref().map(|l| l.name.as_str()),
            stmt.span,
        )?,
        oxc::Statement::LabeledStatement(stmt) => control_flow::labeled(
            builder,
            stmt.label.name,
            OxcStatement(&stmt.body, parent_scope),
            matches!(
                &stmt.body,
                oxc::Statement::ForStatement(_)
                    | oxc::Statement::WhileStatement(_)
                    | oxc::Statement::DoWhileStatement(_)
                    | oxc::Statement::ForInStatement(_)
                    | oxc::Statement::ForOfStatement(_)
            ),
            stmt.span,
        )?,
        oxc::Statement::WithStatement(with_stmt) => {
            builder.record_error(diagnostics::unsupported_with_statement(with_stmt.span))?;
        }
        oxc::Statement::ClassDeclaration(cls) => {
            builder.record_error(diagnostics::unsupported_inline_class(cls.span))?;
        }
        oxc::Statement::ImportDeclaration(_)
        | oxc::Statement::ExportDeclaration(_)
        | oxc::Statement::ExportNamedDeclaration(_)
        | oxc::Statement::ExportFromDeclaration(_)
        | oxc::Statement::ExportDefaultDeclaration(_)
        | oxc::Statement::ExportAllDeclaration(_) => {
            builder.record_error(
                diagnostics::syntax_java_script_import_and_export_statements_may_only_appear_at_top_level_module(stmt.span()),
            )?;
        }
        oxc::Statement::TSEnumDeclaration(enum_decl) => {
            let binding_scope = enum_decl
                .id
                .symbol_id
                .get()
                .map(|symbol_id| builder.scope().symbol_scope(symbol_id));
            let loses_lexical_scope = binding_scope.is_some_and(|scope_id| {
                builder.scope().scope_kind(scope_id) != ScopeKind::Function
            });

            // Opaque statements are emitted into the flattened HIR statement stream.
            // Skip compilation when that would erase an enum's lexical block, or
            // when an enum-only reference would hide a nested-function capture.
            // This retains upstream's operand-free UnsupportedNode representation
            // without changing the source program's runtime semantics.
            if loses_lexical_scope || ts_enum_has_captured_reference(builder, enum_decl) {
                builder
                    .environment_mut()
                    .skip_compilation_reason
                    .get_or_insert("TypeScript enum scope or capture");
            }

            // Upstream preserves inline enums as an opaque `UnsupportedNode`.
            // Keep the declaration as a pass-through HIR instruction with an
            // unnamed temporary result; its binding and initializers deliberately
            // remain outside HIR analysis.
            let span = Some(enum_decl.span);
            let allocator = builder.environment().allocator;
            let enums = &mut builder.preserved().enums;
            let index = u32::try_from(enums.len()).expect("too many enums");
            enums.push(allocator.alloc(enum_decl.as_ref().clone_in_with_semantic_ids(allocator)));
            lower_value_to_temporary(
                builder,
                InstructionValue::TSEnumDeclaration {
                    declaration: SyntaxRef { span: enum_decl.span, index },
                    span,
                },
            )?;
        }
        _ => {
            // Remaining statements are skipped: bodyless FunctionDeclaration
            // (== Babel TSDeclareFunction), TS/Flow type-only declarations
            // (TSTypeAlias/TSInterface/TSModule/TSGlobal/TSImportEquals/
            // TSExportAssignment/TSNamespaceExport). The Flow `EnumDeclaration`
            // arm is moot since oxc has no Flow enum.
        }
    }
    Ok(())
}

/// Lower a `VariableDeclaration`, mirroring the original `Statement::VariableDeclaration`
/// arm (extracted so the `ForStatement` init can reuse it without re-wrapping in a
/// `Statement`).
fn lower_variable_declaration<'a>(
    builder: &mut HirBuilder<'a, '_>,
    var_decl: &oxc::VariableDeclaration<'a>,
) -> Result<(), OxcDiagnostic> {
    use oxc::VariableDeclarationKind as VK;
    if var_decl.declare {
        return Ok(());
    }
    if matches!(var_decl.kind, VK::Var) {
        builder.record_error(
            diagnostics::todo_build_hir_lower_statement_handle_var_kinds_variable_declaration(
                var_decl.span,
            ),
        )?;
        // Treat `var` as `let` so references to the variable don't break
    }
    if matches!(var_decl.kind, VK::Using | VK::AwaitUsing) {
        // `using`/`await using` disposal semantics aren't preserved yet. Flag the
        // function to be skipped (silently, no diagnostic) once lowering finishes,
        // rather than miscompiling it. It's still lowered as `const` below so the HIR
        // stays valid until the pipeline checks the flag. Other functions in the file
        // are unaffected.
        builder
            .environment_mut()
            .skip_compilation_reason
            .get_or_insert("using or await using declaration");
    }
    let kind = match var_decl.kind {
        VK::Let | VK::Var => InstructionKind::Let,
        VK::Const | VK::Using | VK::AwaitUsing => InstructionKind::Const,
    };
    for declarator in &var_decl.declarations {
        if let Some(init) = &declarator.init {
            let value = lower_expression_to_temporary(builder, OxcExpr(init))?;
            lower_binding_assignment(
                builder,
                var_decl.span,
                kind,
                &declarator.id,
                value,
                binding_style(&declarator.id),
            )?;
        } else if let oxc::BindingPattern::BindingIdentifier(id) = &declarator.id {
            // No init: emit DeclareLocal or DeclareContext
            let id_span = id.span;
            let mut binding = builder.resolve_identifier(
                id.name,
                id_span,
                builder.scope().resolve_binding_identifier(id),
            )?;
            if !matches!(binding, VariableBinding::Identifier { .. }) {
                // Direct resolution failed (synthetic $$gen vars). Try scope lookup
                // including descendants.
                if let Some(symbol_id) = builder
                    .scope()
                    .find_binding_in_descendants(id.name.as_str(), builder.function_scope())
                {
                    let binding_kind = crate::react_compiler_lowering::convert_binding_kind(
                        &builder.scope().binding_kind(symbol_id),
                    );
                    let identifier =
                        builder.resolve_binding_with_span(id.name, symbol_id, Some(id_span))?;
                    binding = VariableBinding::Identifier { identifier, binding_kind };
                }
            }
            match binding {
                VariableBinding::Identifier { identifier, .. } => {
                    // Update the identifier's span to the declaration site
                    // (it may have been first created at a reference site during hoisting)
                    builder.set_identifier_declaration_span(identifier, id_span);
                    let place = Place {
                        identifier,
                        effect: Effect::Unknown,
                        reactive: false,
                        span: Some(id_span),
                    };
                    if builder.is_context_identifier(builder.scope().resolve_binding_identifier(id))
                    {
                        if kind == InstructionKind::Const {
                            builder.record_error(
                                diagnostics::syntax_expect_const_declaration_not_reassigned(
                                    id_span,
                                ),
                            )?;
                        }
                        lower_value_to_temporary(
                            builder,
                            InstructionValue::DeclareContext {
                                lvalue: LValue { kind: InstructionKind::Let, place },
                                span: Some(id_span),
                            },
                        )?;
                    } else {
                        lower_value_to_temporary(
                            builder,
                            InstructionValue::DeclareLocal {
                                lvalue: LValue { kind, place },
                                span: Some(id_span),
                            },
                        )?;
                    }
                }
                _ => {
                    builder.record_error(
                        diagnostics::invariant_could_not_find_binding_declaration_3(id_span),
                    )?;
                }
            }
        } else {
            builder.record_error(
                diagnostics::syntax_expected_variable_declaration_identifier_if_no_initializer_provided(declarator.span),
            )?;
        }
    }
    Ok(())
}

/// Lower the `left` target of a for-in / for-of loop, dispatching to the binding
/// assignment (for `VariableDeclaration`) or assignment-target (for plain
/// patterns) lowering. Mirrors the original `ForInOfLeft` match.
fn lower_for_in_of_left<'a>(
    builder: &mut HirBuilder<'a, '_>,
    left: &oxc::ForStatementLeft<'a>,
    left_span: Span,
    value: Place,
) -> Result<Option<Place>, OxcDiagnostic> {
    match left {
        oxc::ForStatementLeft::VariableDeclaration(var_decl) => {
            if var_decl.declarations.len() != 1 {
                builder.record_error(diagnostics::unexpected_for_in_of_declarations(
                    var_decl.declarations.len(),
                    left_span,
                ))?;
            }
            if let Some(declarator) = var_decl.declarations.first() {
                lower_binding_assignment(
                    builder,
                    left_span,
                    InstructionKind::Let,
                    &declarator.id,
                    value,
                    AssignmentStyle::Assignment,
                )
            } else {
                Ok(None)
            }
        }
        _ => lower_assignment_target(
            builder,
            left_span,
            InstructionKind::Reassign,
            left.to_assignment_target(),
            value,
            AssignmentStyle::Assignment,
        ),
    }
}

/// Collect identifier locs from a destructured catch-clause pattern, for error
/// reporting (Babel doesn't register destructured catch bindings).
fn collect_catch_pattern_identifier_spans(pat: &oxc::BindingPattern, locs: &mut Vec<Span>) {
    match pat {
        oxc::BindingPattern::BindingIdentifier(id) => {
            locs.push(id.span);
        }
        oxc::BindingPattern::ObjectPattern(obj) => {
            for prop in &obj.properties {
                collect_catch_pattern_identifier_spans(&prop.value, locs);
            }
            if let Some(rest) = &obj.rest {
                collect_catch_pattern_identifier_spans(&rest.argument, locs);
            }
        }
        oxc::BindingPattern::ArrayPattern(arr) => {
            for elem in arr.elements.iter().filter_map(oxc::ArrayPatternElement::as_binding_pattern)
            {
                collect_catch_pattern_identifier_spans(elem, locs);
            }
            if let Some(rest) = &arr.rest {
                collect_catch_pattern_identifier_spans(&rest.argument, locs);
            }
        }
        // The original matched only Identifier/Object/Array; AssignmentPattern
        // (destructuring defaults) fell through its `_ => {}` catch-all.
        oxc::BindingPattern::AssignmentPattern(_) => {}
    }
}
