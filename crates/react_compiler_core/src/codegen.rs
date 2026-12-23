// Copyright (c) Meta Platforms, Inc. and affiliates.
//
// This source code is licensed under the MIT license found in the
// LICENSE file in the root directory of this source tree.

//! AST-independent emission of reactive blocks and memoization. Backends
//! supply native expressions, statements and temporary handles. No intermediate
//! output tree or conversion step is needed.
use crate::diagnostics;
use crate::react_compiler_hir::environment::Environment;
use crate::react_compiler_hir::*;
pub use crate::react_compiler_reactive_scopes::{
    build_reactive_function, outline_captured_closures, prune_unused_labels, prune_unused_lvalues,
    rename_variables, visitors::ReactiveFunctionVisitor,
};
use oxc_allocator::{Allocator, ArenaVec};
use oxc_diagnostics::OxcDiagnostic;
use oxc_str::{Ident, IdentHashSet, format_ident};
use rustc_hash::{FxHashMap, FxHashSet};

const MEMO_CACHE_SENTINEL: &str = "react.memo_cache_sentinel";
const EARLY_RETURN_SENTINEL: &str = "react.early_return_sentinel";

/// JSX attribute literals decode entities when reparsed. Unlike the TS
/// implementation, also protect already decoded text like `&#x41;`.
pub fn jsx_attribute_needs_expression(s: &str) -> bool {
    s.bytes().any(|b| !(32..127).contains(&b) || matches!(b, b'"' | b'\\'))
        || s.split('&').skip(1).any(|part| {
            part.split_once(';')
                .is_some_and(|(name, _)| oxc_syntax::xml_entities::decode_entity(name).is_some())
        })
}

mod temporaries;

/// Changes to inlined expressions are undone at block and function boundaries.
/// This avoids copying the entire table (including native ASTs) for each block.
pub struct State<'a, T> {
    allocator: &'a Allocator,
    temp_trail: Vec<(DeclarationId, Option<Option<T>>)>,
    outer_mark: usize,
    temp_def_uses: Vec<u8>,
    pub temp: FxHashMap<DeclarationId, Option<T>>,
    pub unique_identifiers: IdentHashSet<'a>,
    cache_name: Option<Ident<'a>>,
    pub next_cache_index: u32,
    declarations: FxHashSet<DeclarationId>,
    pub hoisted: Vec<Ident<'a>>,
    pub hoisted_names: FxHashMap<DeclarationId, Ident<'a>>,
    next_temp_index: u32,
    next_jsx_temp_index: u32,
}

impl<'a, T> State<'a, T> {
    pub fn new(allocator: &'a Allocator, unique_identifiers: IdentHashSet<'a>) -> Self {
        Self {
            allocator,
            unique_identifiers,
            temp: FxHashMap::default(),
            temp_trail: Vec::new(),
            outer_mark: 0,
            temp_def_uses: Vec::new(),
            cache_name: None,
            declarations: FxHashSet::default(),
            hoisted: Vec::new(),
            hoisted_names: FxHashMap::default(),
            next_cache_index: 0,
            next_temp_index: 0,
            next_jsx_temp_index: 0,
        }
    }
    /// Inner functions inherit inlinable temporaries and share the name supply.
    /// Their declaration set and memo slots are local to the function.
    pub fn nested(&mut self) -> Self {
        Self {
            outer_mark: self.temp_trail.len(),
            temp: std::mem::take(&mut self.temp),
            temp_trail: std::mem::take(&mut self.temp_trail),
            temp_def_uses: std::mem::take(&mut self.temp_def_uses),
            next_temp_index: self.next_temp_index,
            next_jsx_temp_index: self.next_jsx_temp_index,
            ..Self::new(self.allocator, std::mem::take(&mut self.unique_identifiers))
        }
    }
    pub fn finish_nested(&mut self, mut inner: Self) {
        inner.restore_temp(inner.outer_mark);
        self.temp = inner.temp;
        self.temp_trail = inner.temp_trail;
        self.temp_def_uses = inner.temp_def_uses;
        self.unique_identifiers = inner.unique_identifiers;
        self.next_temp_index = inner.next_temp_index;
        self.next_jsx_temp_index = inner.next_jsx_temp_index;
    }
    pub fn set_temp(&mut self, id: DeclarationId, value: Option<T>) {
        let previous = self.temp.insert(id, value);
        self.temp_trail.push((id, previous));
    }
    fn restore_temp(&mut self, mark: usize) {
        while self.temp_trail.len() > mark {
            let (id, previous) = self.temp_trail.pop().unwrap();
            if let Some(value) = previous {
                self.temp.insert(id, value);
            } else {
                self.temp.remove(&id);
            }
        }
    }
    pub fn single_use(&self, id: DeclarationId) -> bool {
        temporaries::single_use(&self.temp_def_uses, id)
    }
    pub fn register_parameters(&mut self, env: &Environment<'a>, func: &ReactiveFunction<'a>) {
        self.temp_def_uses.resize(env.identifiers.len().max(self.temp_def_uses.len()), 0);
        temporaries::count_codegen_temp_def_uses(func, env, &mut self.temp_def_uses);
        let mut register = |place: &Place| {
            let id = env.identifiers[place.identifier].declaration_id;
            self.set_temp(id, None);
            self.declarations.insert(id);
        };
        if let Some(place) = &func.self_binding {
            register(place);
        }
        for param in &func.params {
            register(match param {
                ParamPattern::Place(p) => p,
                ParamPattern::Spread(s) => &s.place,
            });
        }
    }
    pub fn name(
        &self,
        env: &Environment<'a>,
        identifier_id: IdentifierId,
    ) -> Result<Ident<'a>, OxcDiagnostic> {
        let ident = &env.identifiers[identifier_id];
        if !self.hoisted_names.is_empty()
            && let Some(&name) = self.hoisted_names.get(&ident.declaration_id)
        {
            return Ok(name);
        }
        match ident.name {
            Some(crate::react_compiler_hir::IdentifierName::Named(n))
            | Some(crate::react_compiler_hir::IdentifierName::Promoted(n)) => Ok(n),
            None => Err(
                diagnostics::invariant_expected_temporaries_promoted_named_identifiers_earlier_pass(
                    None,
                ),
            ),
        }
    }

    pub fn has_declared(&self, env: &Environment<'a>, id: IdentifierId) -> bool {
        self.declarations.contains(&env.identifiers[id].declaration_id)
    }
    pub fn alloc_cache_index(&mut self) -> u32 {
        let idx = self.next_cache_index;
        self.next_cache_index += 1;
        idx
    }

    /// Reserve the cache binding only for functions which need slots.
    pub fn cache_name(&mut self) -> Ident<'a> {
        *self.cache_name.get_or_insert_with(|| {
            let allocator = self.allocator;
            let mut candidate = Ident::from("$");
            let mut index = 0;
            while !self.unique_identifiers.insert(candidate) {
                candidate = format_ident!(allocator, "${index}");
                index += 1;
            }
            candidate
        })
    }

    /// A new tN (or TN for JSX tags) name unused in this function.
    fn fresh_temp_name(&mut self, is_jsx_tag: bool) -> Ident<'a> {
        let (prefix, counter) = if is_jsx_tag {
            ('T', &mut self.next_jsx_temp_index)
        } else {
            ('t', &mut self.next_temp_index)
        };
        let allocator = self.allocator;
        loop {
            let index = *counter;
            *counter += 1;
            let candidate = format_ident!(allocator, "{prefix}{index}");
            if self.unique_identifiers.insert(candidate) {
                return candidate;
            }
        }
    }

    /// Hoist declaration-producing instructions in a sequence (value block or `for`
    /// initializer) to function scope
    /// so codegen emits assignment expressions instead of `VariableDeclaration`s.
    /// `Destructure`, `DeclareLocal`, and `DeclareContext` are intentionally left
    /// unhoisted so they continue to hit the value-block Todo diagnostic.
    pub fn hoist_sequence_declarations(
        &mut self,
        env: &Environment<'a>,
        instructions: &[ReactiveInstruction<'a>],
        only_promoted: bool,
    ) {
        for instr in instructions {
            let place =
                match &instr.value {
                    ReactiveValue::Instruction(InstructionValue::StoreLocal { lvalue, .. })
                        if matches!(lvalue.kind, InstructionKind::Let | InstructionKind::Const)
                            && instr.lvalue.is_none() =>
                    {
                        Some(lvalue.place)
                    }
                    ReactiveValue::Instruction(InstructionValue::StoreContext {
                        lvalue, ..
                    }) if matches!(lvalue.kind, InstructionKind::Reassign) => instr.lvalue,
                    ReactiveValue::Instruction(
                        InstructionValue::StoreLocal { .. }
                        | InstructionValue::StoreContext { .. }
                        | InstructionValue::Destructure { .. }
                        | InstructionValue::DeclareLocal { .. }
                        | InstructionValue::DeclareContext { .. }
                        | InstructionValue::StartMemoize { .. }
                        | InstructionValue::FinishMemoize { .. }
                        | InstructionValue::Debugger { .. }
                        | InstructionValue::TSEnumDeclaration { .. }
                        | InstructionValue::ObjectMethod { .. },
                    ) => None,
                    _ => instr.lvalue,
                };
            let Some(place) = place else { continue };
            let ident = &env.identifiers[place.identifier];
            let Some(orig_name) = ident.name else { continue };
            if self.has_declared(env, place.identifier) {
                continue;
            }
            let decl_id = ident.declaration_id;
            if only_promoted && !env.is_promoted_declaration(decl_id) {
                continue;
            }
            let is_jsx_tag =
                !orig_name.value().as_bytes().first().is_some_and(u8::is_ascii_lowercase);
            let name = self.fresh_temp_name(is_jsx_tag);
            self.hoisted_names.insert(decl_id, name);
            self.hoisted.push(name);
            self.declarations.insert(decl_id);
        }
    }
}

pub trait Statements<S> {
    fn emit(&mut self, statement: S);
    fn append(&mut self, other: Self);
}
impl<S> Statements<S> for Vec<S> {
    fn emit(&mut self, statement: S) {
        self.push(statement);
    }
    fn append(&mut self, other: Self) {
        self.extend(other);
    }
}
impl<'a, S> Statements<S> for ArenaVec<'a, S> {
    fn emit(&mut self, statement: S) {
        self.push(statement);
    }
    fn append(&mut self, other: Self) {
        self.extend(other);
    }
}

pub enum LvalueRef<'a> {
    Place(&'a Place),
    Pattern(&'a Pattern<'a>),
}

/// Operations needed to emit cache checks and control flow directly into
/// the host AST. A backend owns its builder and controls all AST allocation.
pub trait Emitter<'a>: Sized {
    type Value;
    fn temporary(&self, decl: DeclarationId, value: Self::Value) -> Self::Temp;
    fn expression(&self, value: Self::Value) -> Self::Expr;
    fn expression_statement(&self, value: Self::Expr, span: Option<oxc_span::Span>) -> Self::Stmt;
    type Expr;
    type Stmt;
    type Body: Statements<Self::Stmt>;
    type Temp;
    fn env(&self) -> &Environment<'a>;
    fn state(&self) -> &State<'a, Self::Temp>;
    fn state_mut(&mut self) -> &mut State<'a, Self::Temp>;
    fn statements(&self) -> Self::Body;
    fn terminal(
        &mut self,
        body: &mut Self::Body,
        terminal: &ReactiveTerminalStatement<'a>,
    ) -> Result<(), OxcDiagnostic>;
    fn instruction(
        &mut self,
        instr: &ReactiveInstruction<'a>,
    ) -> Result<Option<Self::Stmt>, OxcDiagnostic>;
    fn place(&mut self, place: &Place) -> Result<Self::Expr, OxcDiagnostic>;
    fn store(
        &mut self,
        instr: &ReactiveInstruction<'a>,
        kind: InstructionKind,
        target: LvalueRef<'_>,
        value: Option<Self::Expr>,
    ) -> Result<Option<Self::Stmt>, OxcDiagnostic>;
    fn dependency(&self, dep: &ReactiveScopeDependency<'a>) -> Result<Self::Expr, OxcDiagnostic>;
    /// Carry the backend's binding identity through both arms of a cache check.
    /// Compiler-created snapshots have no HIR identifier.
    type Binding: Copy;
    fn resolve(&self, id: Option<IdentifierId>, name: Ident<'a>) -> Self::Binding;
    fn computation(&mut self, body: &ReactiveBlock<'a>) -> Result<Self::Body, OxcDiagnostic> {
        block(self, body)
    }
    fn identifier(&self, name: Self::Binding) -> Self::Expr;
    fn string_literal(&self, text: &str) -> Self::Expr;
    fn clear_cache(
        &self,
        cache: Ident<'a>,
        index: Ident<'a>,
        slots: u32,
        sentinel: Self::Expr,
    ) -> Self::Stmt;
    fn symbol_for(&self, symbol: &'static str) -> Self::Expr;
    fn compare(&self, left: Self::Expr, equal: bool, right: Self::Expr) -> Self::Expr;
    fn or(&self, left: Self::Expr, right: Self::Expr) -> Self::Expr;
    fn cache_read(&self, cache: Ident<'a>, index: u32) -> Self::Expr;
    fn cache_write(&self, cache: Ident<'a>, index: u32, value: Self::Expr) -> Self::Stmt;
    fn assign(
        &self,
        span: Option<oxc_span::Span>,
        name: Self::Binding,
        value: Self::Expr,
    ) -> Self::Stmt;
    fn declare_output(&self, id: IdentifierId, name: Self::Binding) -> Self::Stmt;
    fn constant(
        &self,
        span: Option<oxc_span::Span>,
        name: Self::Binding,
        value: Self::Expr,
    ) -> Self::Stmt;
    fn branch(&self, test: Self::Expr, yes: Self::Body, no: Option<Self::Body>) -> Self::Stmt;
    fn return_value(&self, value: Self::Expr) -> Self::Stmt;
}

/// Temporaries created inside a block cannot escape it. Pruned scopes and
/// value blocks, on the other hand, inline their instructions in the caller.
pub fn block<'a, E: Emitter<'a>>(
    cx: &mut E,
    body: &ReactiveBlock<'a>,
) -> Result<E::Body, OxcDiagnostic> {
    let saved = cx.state().temp_trail.len();
    let result = inline_block(cx, body);
    cx.state_mut().restore_temp(saved);
    result
}
fn inline_block<'a, E: Emitter<'a>>(
    cx: &mut E,
    body: &ReactiveBlock<'a>,
) -> Result<E::Body, OxcDiagnostic> {
    let mut statements = cx.statements();
    for item in body {
        match item {
            ReactiveStatement::Instruction(instr) => {
                if let Some(stmt) = instruction(cx, instr)? {
                    statements.emit(stmt);
                }
            }
            ReactiveStatement::PrunedScope(scope) => {
                statements.append(inline_block(cx, &scope.instructions)?)
            }
            ReactiveStatement::Scope(scope) => {
                // The computation block saves and restores the temporaries.
                emit_scope(cx, &mut statements, scope.scope, &scope.instructions)?;
            }
            ReactiveStatement::Terminal(term) => cx.terminal(&mut statements, term)?,
        }
    }
    Ok(statements)
}
/// Emit the instructions of a value block or a for initializer directly.
/// Initializers have block-local temporaries. A value block must keep them
/// alive until its final expression has been consumed.
pub fn sequence<'a, E: Emitter<'a>>(
    cx: &mut E,
    items: &[ReactiveInstruction<'a>],
    initializer: bool,
) -> Result<E::Body, OxcDiagnostic> {
    let saved = initializer.then(|| cx.state().temp_trail.len());
    let mut body = cx.statements();
    for item in items {
        if let Some(stmt) = instruction(cx, item)? {
            body.emit(stmt);
        }
    }
    if let Some(saved) = saved {
        cx.state_mut().restore_temp(saved);
    }
    Ok(body)
}

fn instruction<'a, E: Emitter<'a>>(
    cx: &mut E,
    instr: &ReactiveInstruction<'a>,
) -> Result<Option<E::Stmt>, OxcDiagnostic> {
    let ReactiveValue::Instruction(value) = &instr.value else { return cx.instruction(instr) };
    let (kind, target, rhs) = match value {
        InstructionValue::LoadContext { is_compound_assignment_result: true, .. }
            if instr.lvalue.is_none() =>
        {
            return Ok(None);
        }
        InstructionValue::StartMemoize { .. } | InstructionValue::FinishMemoize { .. } => {
            return Ok(None);
        }
        InstructionValue::StoreLocal { lvalue, value, .. }
        | InstructionValue::StoreContext { lvalue, value, .. } => {
            let kind = if matches!(
                &instr.value,
                ReactiveValue::Instruction(InstructionValue::StoreLocal { .. })
            ) && cx.state().has_declared(cx.env(), lvalue.place.identifier)
            {
                InstructionKind::Reassign
            } else {
                lvalue.kind
            };
            (kind, LvalueRef::Place(&lvalue.place), Some(cx.place(value)?))
        }
        InstructionValue::DeclareLocal { lvalue, .. }
        | InstructionValue::DeclareContext { lvalue, .. } => {
            if cx.state().has_declared(cx.env(), lvalue.place.identifier) {
                return Ok(None);
            }
            (lvalue.kind, LvalueRef::Place(&lvalue.place), None)
        }
        InstructionValue::Destructure { lvalue, value, .. } => {
            if lvalue.kind != InstructionKind::Reassign {
                for place in visitors::each_pattern_operand(&lvalue.pattern) {
                    let id = &cx.env().identifiers[place.identifier];
                    if id.name.is_none() {
                        let decl = id.declaration_id;
                        cx.state_mut().set_temp(decl, None);
                    }
                }
            }
            (lvalue.kind, LvalueRef::Pattern(&lvalue.pattern), Some(cx.place(value)?))
        }
        _ => return cx.instruction(instr),
    };
    match kind {
        InstructionKind::Const if instr.lvalue.is_some() => Err(
            diagnostics::invariant_const_declaration_cannot_referenced_as_expression(instr.span),
        ),
        InstructionKind::Let if instr.lvalue.is_some() => Err(
            diagnostics::invariant_const_declaration_cannot_referenced_as_expression_2(instr.span),
        ),
        InstructionKind::Catch => Ok(None),
        InstructionKind::HoistedLet
        | InstructionKind::HoistedConst
        | InstructionKind::HoistedFunction => Err(diagnostics::unpruned_hoisted_instruction(kind)),
        _ => cx.store(instr, kind, target, rhs),
    }
}

fn emit_scope<'a, E: Emitter<'a>>(
    cx: &mut E,
    statements: &mut E::Body,
    scope_id: ScopeId,
    body: &ReactiveBlock<'a>,
) -> Result<(), OxcDiagnostic> {
    let env = cx.env();
    let scope = &env.scopes[scope_id];
    // Sort indices so the backend can borrow the original dependency paths
    // while allocating cache slots. A scope can have deep optional paths.
    let mut deps = ArenaVec::from_iter_in(0..scope.dependencies.len(), &env.allocator);
    deps.sort_unstable_by(|&a, &b| {
        dep_to_sort_key(&scope.dependencies[a], env)
            .cmp(&dep_to_sort_key(&scope.dependencies[b], env))
    });
    let mut decls = ArenaVec::from_iter_in(
        scope.declarations.iter().map(|(_, d)| d.identifier),
        &env.allocator,
    );
    decls.sort_unstable_by(|&a, &b| ident_sort_key(a, env).cmp(&ident_sort_key(b, env)));
    let num_reassignments = scope.reassignments.len();
    let mut stores = cx.statements();
    let mut loads = cx.statements();
    let mut outputs = ArenaVec::with_capacity_in(decls.len() + num_reassignments, &env.allocator);
    let cache = cx.state_mut().cache_name();
    let mut changed = None;
    for i in deps {
        let index = cx.state_mut().alloc_cache_index();
        let env = cx.env();
        let scope = &env.scopes[scope_id];
        let dep = &scope.dependencies[i];
        let expr = cx.dependency(dep)?;
        // A reassigned dependency must be cached with its incoming value.
        let (test, value) = if scope.reassignments.iter().any(|&id| {
            env.identifiers[id].declaration_id == env.identifiers[dep.identifier].declaration_id
        }) {
            let name = cx.state_mut().fresh_temp_name(false);
            let name = cx.resolve(None, name);
            statements.emit(cx.constant(None, name, expr));
            (cx.identifier(name), cx.identifier(name))
        } else {
            (expr, cx.dependency(dep)?)
        };
        let comparison = cx.compare(cx.cache_read(cache, index), false, test);
        changed = Some(match changed {
            None => comparison,
            Some(prev) => cx.or(prev, comparison),
        });
        stores.emit(cx.cache_write(cache, index, value));
    }
    for id in decls {
        let name = cx.resolve(Some(id), cx.state().name(cx.env(), id)?);
        let declaration = cx.env().identifiers[id].declaration_id;
        let index = cx.state_mut().alloc_cache_index();
        if cx.state_mut().declarations.insert(declaration) {
            statements.emit(cx.declare_output(id, name));
        }
        outputs.push((name, index));
    }
    for i in 0..num_reassignments {
        let id = cx.env().scopes[scope_id].reassignments[i];
        let name = cx.resolve(Some(id), cx.state().name(cx.env(), id)?);
        outputs.push((name, cx.state_mut().alloc_cache_index()));
    }
    let test = match changed {
        Some(test) => test,
        None => {
            let &(_, index) = outputs.first().ok_or_else(|| {
                diagnostics::invariant_expected_scope_have_at_least_one_declaration(None)
            })?;
            cx.compare(cx.cache_read(cache, index), true, cx.symbol_for(MEMO_CACHE_SENTINEL))
        }
    };
    let mut computation = cx.computation(body)?;
    for (name, index) in outputs {
        stores.emit(cx.cache_write(cache, index, cx.identifier(name)));
        loads.emit(cx.assign(None, name, cx.cache_read(cache, index)));
    }
    computation.append(stores);
    statements.emit(cx.branch(test, computation, Some(loads)));
    if let Some(early) = &cx.env().scopes[scope_id].early_return_value {
        let Some(IdentifierName::Named(name) | IdentifierName::Promoted(name)) =
            cx.env().identifiers[early.value].name
        else {
            return Err(
                diagnostics::invariant_expected_early_return_value_promoted_named_variable(
                    early.span,
                ),
            );
        };
        let name = cx.resolve(Some(early.value), name);
        let test = cx.compare(cx.identifier(name), false, cx.symbol_for(EARLY_RETURN_SENTINEL));
        let mut yes = cx.statements();
        yes.emit(cx.return_value(cx.identifier(name)));
        statements.emit(cx.branch(test, yes, None));
    }
    Ok(())
}

pub fn codegen_label(id: BlockId) -> String {
    format!("bb{}", id.index())
}

fn dep_to_sort_key<'a>(
    dep: &ReactiveScopeDependency,
    env: &Environment<'a>,
) -> std::borrow::Cow<'a, str> {
    use std::fmt::Write;
    let mut key = ident_sort_key(dep.identifier, env);
    for entry in &dep.path {
        let buf = key.to_mut();
        buf.push('.');
        if entry.optional {
            buf.push('?');
        }
        match &entry.property {
            PropertyLiteral::String(s) => buf.push_str(s),
            PropertyLiteral::Number(n) => write!(buf, "{n}").unwrap(),
        }
    }
    key
}
fn ident_sort_key<'a>(id: IdentifierId, env: &Environment<'a>) -> std::borrow::Cow<'a, str> {
    match env.identifiers[id].name {
        Some(IdentifierName::Named(n) | IdentifierName::Promoted(n)) => {
            std::borrow::Cow::Borrowed(n.as_str())
        }
        None => std::borrow::Cow::Owned(format!("_t{}", id.index())),
    }
}

/// A local assignment used as a value is inlined at its use site. Context
/// stores also support promoted destinations, handled by normal value emission.
pub fn emit_assignment<'a, E: Emitter<'a>>(
    cx: &mut E,
    instr: &ReactiveInstruction<'a>,
    value: E::Value,
) -> Result<Option<E::Stmt>, OxcDiagnostic> {
    if let Some(dest) = instr.lvalue
        && !matches!(instr.value, ReactiveValue::Instruction(InstructionValue::StoreContext { .. }))
    {
        let decl = cx.env().identifiers[dest.identifier].declaration_id;
        let temp = cx.temporary(decl, value);
        cx.state_mut().set_temp(decl, Some(temp));
        return Ok(None);
    }
    emit_value(cx, instr, value)
}

/// A value without a destination is evaluated for side effects. A temporary
/// stays in the backend until a use site needs its expression.
pub fn emit_value<'a, E: Emitter<'a>>(
    cx: &mut E,
    instr: &ReactiveInstruction<'a>,
    value: E::Value,
) -> Result<Option<E::Stmt>, OxcDiagnostic> {
    let Some(lvalue) = &instr.lvalue else {
        return Ok(Some(cx.expression_statement(cx.expression(value), instr.span)));
    };
    let id = lvalue.identifier;
    let ident = &cx.env().identifiers[id];
    if ident.name.is_none() {
        let decl = ident.declaration_id;
        let temp = cx.temporary(decl, value);
        cx.state_mut().set_temp(decl, Some(temp));
        return Ok(None);
    }
    let name = cx.resolve(Some(id), cx.state().name(cx.env(), id)?);
    let expr = cx.expression(value);
    Ok(Some(if cx.state().has_declared(cx.env(), id) {
        cx.assign(instr.span, name, expr)
    } else {
        cx.constant(instr.span, name, expr)
    }))
}

pub fn nested_function<'a>(
    hir: &HirFunction<'a>,
    env: &Environment<'a>,
) -> Result<ReactiveFunction<'a>, OxcDiagnostic> {
    use crate::react_compiler_reactive_scopes::{
        build_reactive_function, prune_hoisted_contexts, prune_unused_labels, prune_unused_lvalues,
    };
    let mut func = build_reactive_function(hir, env)?;
    prune_unused_labels(&mut func, env)?;
    prune_unused_lvalues(&mut func, env);
    prune_hoisted_contexts(&mut func, env)?;
    Ok(func)
}

/// `GuardKind` runtime constants, synced with `react-compiler-runtime`'s enum
/// (TS `Utils/RuntimeDiagnosticConstants.ts`).
#[derive(Clone, Copy)]
pub enum GuardKind {
    PushHookGuard = 0,
    PopHookGuard = 1,
    AllowHook = 2,
    DisallowHook = 3,
}

// React 0572957be4, compiler/crates/react_compiler_reactive_scopes/src/codegen_reactive_function.rs.
// Match Node createHmac("sha256", source).digest("hex"). The key is
// the full UTF-8 source and the message is empty. Compute once per file.
pub fn source_file_hash(source: &str) -> String {
    use std::fmt::Write;
    let mut hash = String::with_capacity(64);
    for byte in hmac_sha256::HMAC::mac(b"", source.as_bytes()) {
        write!(hash, "{byte:02x}").unwrap();
    }
    hash
}

/// Invalidate every slot, including early-return sentinels, before
/// installing the new version. The caller reserved slot zero before lowering.
pub fn refresh<'a, E: Emitter<'a>>(
    cx: &mut E,
    cache: Ident<'a>,
    slots: u32,
    hash: &str,
) -> E::Stmt {
    let state = cx.state_mut();
    let mut index = Ident::from("$i");
    let mut n = 0;
    while !state.unique_identifiers.insert(index) {
        index = format_ident!(state.allocator, "$i{n}");
        n += 1;
    }
    let test = cx.compare(cx.cache_read(cache, 0), false, cx.string_literal(hash));
    let mut body = cx.statements();
    body.emit(cx.clear_cache(cache, index, slots, cx.symbol_for(MEMO_CACHE_SENTINEL)));
    body.emit(cx.cache_write(cache, 0, cx.string_literal(hash)));
    cx.branch(test, body, None)
}
