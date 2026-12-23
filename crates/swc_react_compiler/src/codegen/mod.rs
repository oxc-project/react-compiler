//! Native SWC emission. Only the handles in the temporary table are shared
//! across branches. The resulting tree owns all of its nodes.
mod expressions;
mod jsx;
mod runtime;
use react_compiler_core::diagnostics::frontend_invariant;
use react_compiler_core::react_compiler_reactive_scopes::outline_captured_closures::{
    ClosureOutlinePlan, plan_captured_closure_outlining,
};

use oxc_diagnostics::OxcDiagnostic;
use oxc_span::Span;
use oxc_str::{Ident, IdentHashSet};
use react_compiler_core::codegen::{self, Emitter, LvalueRef, State, codegen_label, emit_value};
use react_compiler_core::react_compiler_hir::{environment::Environment, *};
use react_compiler_core::react_compiler_reactive_scopes::visitors::ReactiveFunctionVisitor;
use rustc_hash::FxHashMap;
use std::{cell::Cell, rc::Rc};
use swc_common::DUMMY_SP as SP;
use swc_common::{Mark, SyntaxContext};
use swc_ecma_ast::{self as js, BinaryOp, Expr, Pat, Stmt, VarDeclKind};

type Result<T> = std::result::Result<T, OxcDiagnostic>;
fn unsupported(feature: &str) -> OxcDiagnostic {
    frontend_invariant(format!("Unsupported SWC code generation for {feature}"))
}

fn id(name: &str, ctxt: SyntaxContext) -> js::Ident {
    js::Ident::new(name.into(), SP, ctxt)
}

pub(super) fn reference(name: &str, ctxt: SyntaxContext) -> Box<Expr> {
    Box::new(Expr::Ident(id(name, ctxt)))
}

pub(super) fn string(value: &str) -> Box<Expr> {
    Box::new(Expr::Lit(js::Lit::Str(value.into())))
}

fn number(value: f64) -> Box<Expr> {
    Box::new(Expr::Lit(js::Lit::Num(value.into())))
}

fn binary(left: Box<Expr>, op: BinaryOp, right: Box<Expr>) -> Box<Expr> {
    Box::new(Expr::Bin(js::BinExpr { span: SP, left, op, right }))
}

pub(super) fn call(callee: Box<Expr>, args: Vec<js::ExprOrSpread>) -> Box<Expr> {
    Box::new(Expr::Call(js::CallExpr {
        callee: js::Callee::Expr(callee),
        args,
        ..Default::default()
    }))
}

fn computed(expr: Box<Expr>) -> js::ComputedPropName {
    js::ComputedPropName { span: SP, expr }
}

fn member(obj: Box<Expr>, prop: js::MemberProp) -> js::MemberExpr {
    js::MemberExpr { span: SP, obj, prop }
}

fn property(key: PropertyLiteral<'_>, computed_key: bool) -> js::MemberProp {
    match key {
        PropertyLiteral::String(s) if !computed_key => js::MemberProp::Ident(s.as_str().into()),
        PropertyLiteral::String(s) => js::MemberProp::Computed(computed(string(&s))),
        PropertyLiteral::Number(n) => js::MemberProp::Computed(computed(number(n.value()))),
    }
}

fn slot(cache: Ident<'_>, index: u32, ctxt: SyntaxContext) -> js::MemberExpr {
    member(reference(&cache, ctxt), js::MemberProp::Computed(computed(number(f64::from(index)))))
}

fn assignment(left: js::AssignTarget, right: Box<Expr>) -> Box<Expr> {
    Box::new(Expr::Assign(js::AssignExpr { span: SP, op: js::AssignOp::Assign, left, right }))
}

fn statement(expr: Box<Expr>) -> Stmt {
    Stmt::Expr(js::ExprStmt { span: SP, expr })
}

pub(super) fn variable(kind: VarDeclKind, name: Pat, init: Option<Box<Expr>>) -> Stmt {
    Stmt::Decl(js::Decl::Var(declaration(kind, name, init)))
}

fn declaration(kind: VarDeclKind, name: Pat, init: Option<Box<Expr>>) -> Box<js::VarDecl> {
    let decl = js::VarDeclarator { name, init, span: SP, definite: false };
    Box::new(js::VarDecl { kind, decls: vec![decl], ..Default::default() })
}

/// SSA versions of a binding share a declaration ID. Keeping the context
/// here also connects reads in nested functions to their outer declaration.
pub(super) struct Bindings<'e> {
    pub(super) features: &'e super::imports::Runtime,
    pub(super) base: swc_common::BytePos,
    pub(super) types: &'e std::cell::RefCell<super::typescript::Preserved>,
    pub(super) source: &'e str,
    pub(super) top: SyntaxContext,
    pub(super) unresolved: SyntaxContext,
    pub(super) helper_scope: SyntaxContext,
    pub(super) external: &'e FxHashMap<swc_atoms::Atom, SyntaxContext>,
    pub(super) names: &'e super::compile::Names,
    pub(super) options: &'e react_compiler_core::options::PluginOptions,
    pub(super) fbt: &'e rustc_hash::FxHashSet<IdentifierId>,
    pub(super) locals: Vec<Cell<SyntaxContext>>,
}

impl Bindings<'_> {
    fn span(&self, span: Option<Span>) -> swc_common::Span {
        let Some(span) = span.filter(|s| s.end > s.start) else { return SP };
        swc_common::Span::new(
            self.base + swc_common::BytePos(span.start),
            self.base + swc_common::BytePos(span.end),
        )
    }

    fn fresh(&self) -> SyntaxContext {
        SyntaxContext::empty().apply_mark(Mark::fresh(self.top.outer()))
    }

    pub(super) fn outlined<'a>(
        &self,
        hir: &HirFunction<'a>,
        env: &mut Environment<'a>,
        declarations: &mut Vec<js::FnDecl>,
    ) -> Result<()> {
        use react_compiler_core::react_compiler_reactive_scopes::rename_variables;

        let mut func = codegen::nested_function(hir, env)?;
        let identifiers = rename_variables(&mut func, env);
        let name = func.id.ok_or_else(|| frontend_invariant("Missing outlined function name"))?;
        let ctxt = self.fresh();
        let inner = generate(&func, env, identifiers, None, self, ctxt, None)?;
        if inner.slots != 0 {
            return Err(unsupported("outlined memo cache"));
        }
        declarations.push(js::FnDecl {
            ident: id(&name, self.helper_scope),
            declare: false,
            function: Box::new(js::Function {
                ctxt,
                params: inner.params.into_iter().map(Into::into).collect(),
                body: Some(inner.body),
                is_async: func.is_async,
                is_generator: func.generator,
                ..Default::default()
            }),
        });
        declarations.extend(inner.factories);
        Ok(())
    }

    fn global(&self, name: &str) -> js::Ident {
        let sym = swc_atoms::Atom::from(name);
        let ctxt = self.external.get(&sym).copied().unwrap_or(self.unresolved);
        js::Ident::new(sym, SP, ctxt)
    }
}

#[derive(Default)]
struct Body(js::BlockStmt);

impl codegen::Statements<Stmt> for Body {
    fn emit(&mut self, stmt: Stmt) {
        self.0.stmts.push(stmt)
    }
    fn append(&mut self, other: Self) {
        self.0.stmts.extend(other.0.stmts)
    }
}

#[derive(Clone)]
enum Temp {
    Expression(Rc<Expr>),
    Text(swc_atoms::Atom),
    Method(FunctionId),
}

struct Backend<'a, 'e> {
    env: &'e mut Environment<'a>,
    plan: ClosureOutlinePlan,
    factories: Vec<js::FnDecl>,
    state: State<'a, Temp>,
    bindings: &'e Bindings<'e>,
    function: SyntaxContext,
    body_scope: SyntaxContext,
    scope: SyntaxContext,
    single_use: FxHashMap<DeclarationId, bool>,
}

// SWC owns expression trees. Cloning the entire expression for each link in
// a.b.c... or f(g(h(...))) would make emission quadratic. Count temporary
// operands once per function so a single consumer can take ownership.
struct Uses<'a, 'e>(&'e Environment<'a>);
impl<'a> ReactiveFunctionVisitor<'a> for Uses<'a, '_> {
    type State = FxHashMap<DeclarationId, bool>;
    fn env(&self) -> &Environment<'a> {
        self.0
    }

    fn visit_place(&self, _: EvaluationOrder, p: &Place, uses: &mut Self::State) {
        let ident = &self.0.identifiers[p.identifier];
        if ident.name.is_none() {
            uses.entry(ident.declaration_id).and_modify(|single| *single = false).or_insert(true);
        }
    }
}

pub(super) struct Output {
    pub params: Vec<Pat>,
    pub body: js::FunctionBody,
    pub slots: u32,
    pub factories: Vec<js::FnDecl>,
}

pub(super) fn generate<'a>(
    func: &ReactiveFunction<'a>,
    env: &mut Environment<'a>,
    names: IdentHashSet<'a>,
    runtime: Option<&str>,
    bindings: &Bindings<'_>,
    function: SyntaxContext,
    private: Option<SyntaxContext>,
) -> Result<Output> {
    let plan = if env.has_errors() {
        ClosureOutlinePlan::default()
    } else {
        plan_captured_closure_outlining(func, env, bindings.fbt, bindings.options)?
    };
    let mut cx = Backend {
        state: State::new(env.allocator, names),
        env,
        plan,
        factories: Vec::new(),
        bindings,
        function,
        body_scope: function,
        scope: function,
        single_use: FxHashMap::default(),
    };
    if let (Some(p), Some(ctxt)) = (&func.self_binding, private) {
        cx.set_context(p, ctxt);
    }
    cx.function(func, runtime, bindings.features.guard.as_deref())
}

impl<'a> Backend<'a, '_> {
    fn set_context(&self, p: &Place, ctxt: SyntaxContext) {
        let decl = self.env.identifiers[p.identifier].declaration_id;
        self.bindings.locals[decl.index()].set(ctxt);
    }

    fn local(&self, identifier: IdentifierId) -> Result<js::Ident> {
        let name = self.state.name(self.env, identifier)?;
        let (_, ctxt) = self.resolve(Some(identifier), name);
        Ok(id(&name, ctxt))
    }

    // Reads of hoisted functions may occur in a child block before the
    // declaration. Pruned scopes emit inline into this lexical scope.
    fn hoist_functions(&self, body: &ReactiveBlock<'a>) {
        let mut pending = Vec::new();
        let mut current = Some(body);
        while let Some(block) = current {
            for stmt in block {
                match stmt {
                    ReactiveStatement::PrunedScope(inner) => pending.push(&inner.instructions),
                    ReactiveStatement::Terminal(term)
                        if term.label.as_ref().is_none_or(|l| l.implicit) =>
                    {
                        if let ReactiveTerminal::Label { block, .. } = &term.terminal {
                            pending.push(block);
                        }
                    }
                    ReactiveStatement::Instruction(instr) => {
                        if let ReactiveValue::Instruction(
                            InstructionValue::StoreLocal { lvalue, .. }
                            | InstructionValue::StoreContext { lvalue, .. },
                        ) = &instr.value
                            && lvalue.kind == InstructionKind::Function
                        {
                            self.set_context(&lvalue.place, self.scope);
                        }
                    }
                    _ => {}
                }
            }
            current = pending.pop();
        }
    }

    fn scoped(&mut self, body: &ReactiveBlock<'a>) -> Result<js::BlockStmt> {
        let outer = self.scope;
        self.scope = self.bindings.fresh();
        self.hoist_functions(body);
        let mut result = codegen::block(self, body)?.0;
        result.ctxt = self.scope;
        self.scope = outer;
        Ok(result)
    }

    fn for_binding(
        &mut self,
        value: &ReactiveValue<'a>,
        kind: &'static str,
        span: Option<Span>,
    ) -> Result<js::ForHead> {
        let (pat, kind) = match value {
            ReactiveValue::Instruction(InstructionValue::StoreLocal { lvalue, .. }) => {
                (self.binding(&lvalue.place)?, lvalue.kind)
            }
            ReactiveValue::Instruction(InstructionValue::Destructure { lvalue, .. }) => {
                (self.pattern(&lvalue.pattern)?, lvalue.kind)
            }
            ReactiveValue::Instruction(InstructionValue::StoreContext { .. }) => {
                return Err(react_compiler_core::diagnostics::unsupported_non_trivial_init(
                    kind,
                    compact_loop_span(span),
                ));
            }
            _ => return Err(unsupported("iteration target")),
        };
        let kind = match kind {
            InstructionKind::Let => VarDeclKind::Let,
            InstructionKind::Const => VarDeclKind::Const,
            _ => return Err(unsupported("iteration binding")),
        };
        Ok(js::ForHead::VarDecl(declaration(kind, pat, None)))
    }

    fn for_init(&mut self, init: &ReactiveValue<'a>) -> Result<Option<js::VarDeclOrExpr>> {
        let ReactiveValue::SequenceExpression { instructions, .. } = init else {
            return Ok(Some(js::VarDeclOrExpr::Expr(self.value(init)?)));
        };
        if matches!(
            instructions.as_slice(),
            [ReactiveInstruction {
                value: ReactiveValue::Instruction(InstructionValue::Primitive {
                    value: PrimitiveValue::Undefined,
                    ..
                }),
                ..
            }]
        ) {
            return Ok(None);
        }
        self.state.hoist_sequence_declarations(self.env, instructions, true);
        // Keep promoted temporary writes at their original evaluation point.
        // A declaration may arrive as two instructions (let x and x = init).
        let mut kind = VarDeclKind::Const;
        let mut decls = Vec::new();
        let mut pending = Vec::new();
        let mut body = codegen::sequence(self, instructions, true)?.0.stmts.into_iter().peekable();
        while let Some(stmt) = body.next() {
            match stmt {
                Stmt::Expr(e) => pending.push(e.expr),
                Stmt::Decl(js::Decl::Var(mut var)) => {
                    if var.kind == VarDeclKind::Let {
                        kind = VarDeclKind::Let;
                    }
                    for mut item in var.decls.drain(..) {
                        if item.init.is_none()
                            && let Pat::Ident(binding) = &item.name
                            && let Some(Stmt::Expr(next)) = body.peek()
                            && let Expr::Assign(assign) = &*next.expr
                            && assign.op == js::AssignOp::Assign
                            && matches!(&assign.left, js::AssignTarget::Simple(js::SimpleAssignTarget::Ident(id)) if id.id.to_id() == binding.id.to_id())
                        {
                            let Some(Stmt::Expr(next)) = body.next() else { unreachable!() };
                            let Expr::Assign(assign) = *next.expr else { unreachable!() };
                            item.init = Some(assign.right);
                        }
                        if !pending.is_empty() {
                            let init = item.init.take().unwrap_or_else(|| {
                                Box::new(Expr::Unary(js::UnaryExpr {
                                    span: SP,
                                    op: js::UnaryOp::Void,
                                    arg: number(0.0),
                                }))
                            });
                            pending.push(init);
                            item.init = Some(Box::new(Expr::Seq(js::SeqExpr {
                                span: SP,
                                exprs: std::mem::take(&mut pending),
                            })));
                        }
                        decls.push(item);
                    }
                }
                _ => return Err(unsupported("for initializer")),
            }
        }
        if decls.is_empty() {
            return Ok(match pending.len() {
                0 => None,
                1 => pending.pop().map(js::VarDeclOrExpr::Expr),
                _ => Some(js::VarDeclOrExpr::Expr(Box::new(Expr::Seq(js::SeqExpr {
                    span: SP,
                    exprs: pending,
                })))),
            });
        }
        if !pending.is_empty() {
            return Err(unsupported("trailing for initializer"));
        }
        Ok(Some(js::VarDeclOrExpr::VarDecl(Box::new(js::VarDecl {
            kind,
            decls,
            ..Default::default()
        }))))
    }

    fn binding(&self, p: &Place) -> Result<Pat> {
        let mut id = self.local(p.identifier)?;
        id.span = self.bindings.span(p.span);
        Ok(id.into())
    }

    fn function(
        &mut self,
        func: &ReactiveFunction<'a>,
        runtime: Option<&str>,
        guard: Option<&str>,
    ) -> Result<Output> {
        Uses(self.env).visit_block(&func.body, &mut self.single_use);
        self.state.register_parameters(self.env, func);
        let mut params = Vec::with_capacity(func.params.len());
        for p in &func.params {
            params.push(match p {
                ParamPattern::Place(p) => self.binding(p)?,
                ParamPattern::Spread(s) => rest(self.binding(&s.place)?),
            });
        }
        let features = self.bindings.features;
        let refresh = runtime.and(features.hash.as_deref());
        if refresh.is_some() {
            self.state.alloc_cache_index();
        }
        if guard.is_some() {
            self.scope = self.bindings.fresh();
            self.body_scope = self.scope;
        }
        self.hoist_functions(&func.body);
        let has_enums = !self.bindings.types.borrow().enums.is_empty();
        let mut body = codegen::block(self, &func.body)?.0.stmts;
        if has_enums {
            super::typescript::rebind_enums(&mut body, self.body_scope);
        }
        if matches!(body.last(), Some(Stmt::Return(js::ReturnStmt { arg: None, .. }))) {
            body.pop();
        }
        let slots = self.state.next_cache_index;
        let mut prefix = Vec::new();
        for directive in &func.directives {
            let value = expressions::js_string(directive.value);
            prefix.push(statement(Box::new(Expr::Lit(js::Lit::Str(value.into())))));
        }
        if let (Some(_), Some(name), Some(config)) =
            (runtime, func.id, features.instrument.as_ref())
        {
            prefix.push(self.instrument(&name, config));
        }
        if slots > 0 {
            let runtime = runtime.ok_or_else(|| unsupported("nested memo cache"))?;
            let cache = self.state.cache_name();
            prefix.push(self.constant(
                None,
                (cache, self.function),
                call(reference(runtime, self.bindings.top), vec![number(f64::from(slots)).into()]),
            ));
            if let Some(hash) = refresh {
                prefix.push(codegen::refresh(self, cache, slots, hash));
            }
        }
        if !self.state.hoisted.is_empty() {
            let decls = self
                .state
                .hoisted
                .iter()
                .map(|name| js::VarDeclarator {
                    span: SP,
                    name: id(name, self.body_scope).into(),
                    init: None,
                    definite: false,
                })
                .collect();
            body.insert(
                0,
                Stmt::Decl(js::Decl::Var(Box::new(js::VarDecl {
                    kind: VarDeclKind::Let,
                    decls,
                    ..Default::default()
                }))),
            );
        }
        if let Some(name) = guard {
            body = vec![self.guard(
                name,
                self.scope,
                body,
                codegen::GuardKind::PushHookGuard,
                codegen::GuardKind::PopHookGuard,
            )];
        }
        body.splice(..0, prefix);
        Ok(Output {
            params,
            body: js::FunctionBody { span: SP, stmts: body },
            slots,
            factories: std::mem::take(&mut self.factories),
        })
    }
}

fn rest(arg: Pat) -> Pat {
    Pat::Rest(js::RestPat { arg: Box::new(arg), span: SP, dot3_token: SP, type_ann: None })
}

impl<'a> Emitter<'a> for Backend<'a, '_> {
    type Expr = Box<Expr>;
    type Value = Box<Expr>;
    type Stmt = Stmt;
    type Body = Body;
    type Temp = Temp;
    fn temporary(&self, value: Self::Value) -> Self::Temp {
        Temp::Expression(value.into())
    }

    fn expression(&self, value: Self::Value) -> Self::Expr {
        value
    }

    fn expression_statement(&self, value: Self::Expr, _: Option<Span>) -> Stmt {
        statement(value)
    }

    fn env(&self) -> &Environment<'a> {
        self.env
    }

    fn state(&self) -> &State<'a, Self::Temp> {
        &self.state
    }

    fn state_mut(&mut self) -> &mut State<'a, Self::Temp> {
        &mut self.state
    }

    fn statements(&self) -> Body {
        Body::default()
    }

    type Binding = (Ident<'a>, SyntaxContext);
    fn resolve(&self, identifier: Option<IdentifierId>, name: Ident<'a>) -> Self::Binding {
        let Some(identifier) = identifier else { return (name, self.scope) };
        let decl = self.env.identifiers[identifier].declaration_id;
        let slot = &self.bindings.locals[decl.index()];
        if slot.get() == SyntaxContext::empty() {
            slot.set(if self.state.hoisted_names.contains_key(&decl) {
                self.body_scope
            } else {
                self.scope
            });
        }
        (name, slot.get())
    }

    fn computation(&mut self, body: &ReactiveBlock<'a>) -> Result<Body> {
        self.scoped(body).map(Body)
    }

    fn identifier(&self, (name, ctxt): Self::Binding) -> Box<Expr> {
        reference(&name, ctxt)
    }

    fn string_literal(&self, text: &str) -> Self::Expr {
        string(text)
    }
    fn clear_cache(
        &self,
        cache: Ident<'a>,
        index: Ident<'a>,
        slots: u32,
        sentinel: Self::Expr,
    ) -> Stmt {
        let ctxt = self.bindings.fresh();
        let i = || id(&index, ctxt);
        let target = member(
            reference(&cache, self.function),
            js::MemberProp::Computed(computed(Box::new(Expr::Ident(i())))),
        );
        let clear = statement(assignment(target.into(), sentinel));
        Stmt::For(js::ForStmt {
            span: SP,
            init: Some(js::VarDeclOrExpr::VarDecl(declaration(
                VarDeclKind::Let,
                i().into(),
                Some(number(0.)),
            ))),
            test: Some(binary(Box::new(Expr::Ident(i())), BinaryOp::Lt, number(slots as f64))),
            update: Some(Box::new(Expr::Assign(js::AssignExpr {
                span: SP,
                op: js::AssignOp::AddAssign,
                left: i().into(),
                right: number(1.),
            }))),
            body: Box::new(Stmt::Block(js::BlockStmt {
                span: SP,
                ctxt: self.bindings.fresh(),
                stmts: vec![clear],
            })),
        })
    }
    fn symbol_for(&self, symbol: &'static str) -> Box<Expr> {
        let callee = Expr::Member(member(
            reference("Symbol", self.bindings.unresolved),
            js::MemberProp::Ident("for".into()),
        ));
        call(Box::new(callee), vec![string(symbol).into()])
    }

    fn compare(&self, left: Box<Expr>, equal: bool, right: Box<Expr>) -> Box<Expr> {
        binary(left, if equal { BinaryOp::EqEqEq } else { BinaryOp::NotEqEq }, right)
    }

    fn or(&self, left: Box<Expr>, right: Box<Expr>) -> Box<Expr> {
        binary(left, BinaryOp::LogicalOr, right)
    }

    fn cache_read(&self, cache: Ident<'a>, index: u32) -> Box<Expr> {
        Box::new(Expr::Member(slot(cache, index, self.function)))
    }

    fn cache_write(&self, cache: Ident<'a>, index: u32, value: Box<Expr>) -> Stmt {
        statement(assignment(slot(cache, index, self.function).into(), value))
    }

    fn assign(&self, _: Option<Span>, (name, ctxt): Self::Binding, value: Box<Expr>) -> Stmt {
        statement(assignment(id(&name, ctxt).into(), value))
    }

    fn declare_output(&self, _: IdentifierId, (name, ctxt): Self::Binding) -> Stmt {
        variable(VarDeclKind::Let, id(&name, ctxt).into(), None)
    }

    fn constant(&self, _: Option<Span>, (name, ctxt): Self::Binding, value: Box<Expr>) -> Stmt {
        variable(VarDeclKind::Const, id(&name, ctxt).into(), Some(value))
    }

    fn branch(&self, test: Box<Expr>, yes: Body, no: Option<Body>) -> Stmt {
        let wrap = |Body(mut block): Body| {
            if block.ctxt == SyntaxContext::empty() {
                block.ctxt = self.bindings.fresh();
            }
            Box::new(Stmt::Block(block))
        };
        Stmt::If(js::IfStmt { span: SP, test, cons: wrap(yes), alt: no.map(wrap) })
    }

    fn return_value(&self, value: Box<Expr>) -> Stmt {
        Stmt::Return(js::ReturnStmt { span: SP, arg: Some(value) })
    }

    fn dependency(&self, dep: &ReactiveScopeDependency<'a>) -> Result<Box<Expr>> {
        let mut expr = Box::new(Expr::Ident(self.local(dep.identifier)?));
        let mut chain = false;
        for step in &dep.path {
            let m = member(expr, property(step.property, step.computed));
            chain |= step.optional;
            expr = if chain {
                optional(js::OptChainBase::Member(m), step.optional)
            } else {
                Box::new(Expr::Member(m))
            };
        }
        Ok(expr)
    }

    fn place(&mut self, p: &Place) -> Result<Box<Expr>> {
        let decl = self.env.identifiers[p.identifier].declaration_id;
        if self.single_use.get(&decl) == Some(&true)
            && let Some(Some(temp)) = self.state.temp.remove(&decl)
        {
            return Ok(match temp {
                Temp::Expression(e) => Box::new(Rc::unwrap_or_clone(e)),
                Temp::Method(_) => return Err(unsupported("method outside object")),
                Temp::Text(text) => string(&text),
            });
        }
        if let Some(Some(expr)) = self.state.temp.get(&decl) {
            return Ok(match expr {
                Temp::Expression(e) => Box::new((**e).clone()),
                Temp::Method(_) => return Err(unsupported("method outside object")),
                Temp::Text(text) => string(text),
            });
        }
        let mut id = self.local(p.identifier)?;
        id.span = self.bindings.span(p.span);
        Ok(Box::new(Expr::Ident(id)))
    }

    fn instruction(&mut self, instr: &ReactiveInstruction<'a>) -> Result<Option<Stmt>> {
        if let ReactiveValue::Instruction(InstructionValue::ObjectMethod { lowered_func, .. }) =
            &instr.value
            && let Some(dest) = instr.lvalue
        {
            let decl = self.env.identifiers[dest.identifier].declaration_id;
            self.state.temp.insert(decl, Some(Temp::Method(lowered_func.func)));
            return Ok(None);
        }
        if let ReactiveValue::Instruction(InstructionValue::Debugger { .. }) = &instr.value {
            return Ok(Some(Stmt::Debugger(js::DebuggerStmt {
                span: self.bindings.span(instr.span),
            })));
        }
        if let ReactiveValue::Instruction(InstructionValue::TSEnumDeclaration {
            declaration: SyntaxRef { span: loc, .. },
            ..
        }) = &instr.value
        {
            let decl = self
                .bindings
                .types
                .borrow_mut()
                .enums
                .remove(&loc.start)
                .ok_or_else(|| unsupported("missing enum"))?;
            return Ok(Some(Stmt::Decl(js::Decl::TsEnum(decl))));
        }
        if let ReactiveValue::Instruction(InstructionValue::JSXText { value, .. }) = &instr.value
            && let Some(dest) = instr.lvalue
            && self.env.identifiers[dest.identifier].name.is_none()
            && let Some(raw) = value.as_str()
        {
            let decl = self.env.identifiers[dest.identifier].declaration_id;
            self.state.temp.insert(decl, Some(Temp::Text(raw.into())));
            return Ok(None);
        }
        let expr = self.value(&instr.value)?;
        let mut stmt = emit_value(self, instr, expr)?;
        if let Some(s) = &mut stmt {
            set_statement_span(s, self.bindings.span(instr.span));
        }
        Ok(stmt)
    }

    fn store(
        &mut self,
        instr: &ReactiveInstruction<'a>,
        kind: InstructionKind,
        target: LvalueRef<'_>,
        value: Option<Box<Expr>>,
    ) -> Result<Option<Stmt>> {
        let pat = match target {
            LvalueRef::Place(p) => self.binding(p)?,
            LvalueRef::Pattern(p) => self.pattern(p)?,
        };
        Ok(Some(match kind {
            InstructionKind::Const => variable(VarDeclKind::Const, pat, value),
            InstructionKind::Let => variable(VarDeclKind::Let, pat, value),
            InstructionKind::Function => {
                let (Pat::Ident(binding), Some(Expr::Fn(f))) = (pat, value.map(|v| *v)) else {
                    return Err(unsupported("function declaration target"));
                };
                Stmt::Decl(js::Decl::Fn(js::FnDecl {
                    ident: binding.id,
                    declare: false,
                    function: f.function,
                }))
            }
            InstructionKind::Reassign => {
                let lhs = pat.try_into().map_err(|_| unsupported("assignment target"))?;
                let rhs = value.ok_or_else(|| unsupported("empty assignment"))?;
                let expr = assignment(lhs, rhs);
                return codegen::emit_assignment(self, instr, expr);
            }
            _ => return Err(unsupported("unpruned declaration")),
        }))
    }

    fn terminal(&mut self, body: &mut Body, term: &ReactiveTerminalStatement<'a>) -> Result<()> {
        use ReactiveTerminal as T;
        let outer = self.scope;
        if matches!(term.terminal, T::For { .. } | T::ForIn { .. } | T::ForOf { .. }) {
            self.scope = self.bindings.fresh();
        }
        let mut stmt = match &term.terminal {
            T::Return { value, .. } => {
                let arg = self.place(value)?;
                if matches!(&*arg, Expr::Ident(i) if i.sym == "undefined") {
                    Stmt::Return(js::ReturnStmt { span: SP, arg: None })
                } else {
                    self.return_value(arg)
                }
            }
            T::Throw { value, .. } => {
                Stmt::Throw(js::ThrowStmt { span: SP, arg: self.place(value)? })
            }
            T::If { test, consequent, alternate, .. } => {
                let test = self.place(test)?;
                let yes = Body(self.scoped(consequent)?);
                let no = alternate.as_ref().map(|a| self.scoped(a).map(Body)).transpose()?;
                self.branch(test, yes, no.filter(|body| !body.0.stmts.is_empty()))
            }
            T::Label { block: inner, .. } => {
                if term.label.as_ref().is_none_or(|label| label.implicit) {
                    // This block is flattened, so declarations belong to the parent.
                    body.0.stmts.extend(codegen::block(self, inner)?.0.stmts);
                    return Ok(());
                }
                Stmt::Block(self.scoped(inner)?)
            }
            T::While { test, loop_block, .. } | T::DoWhile { test, loop_block, .. } => {
                let test = self.value(test)?;
                let body = Box::new(Stmt::Block(self.scoped(loop_block)?));
                if matches!(term.terminal, T::While { .. }) {
                    Stmt::While(js::WhileStmt { span: SP, test, body })
                } else {
                    Stmt::DoWhile(js::DoWhileStmt { span: SP, test, body })
                }
            }
            T::Break { target, target_kind, .. } | T::Continue { target, target_kind, .. } => {
                let label = match target_kind {
                    ReactiveTerminalTargetKind::Implicit => return Ok(()),
                    ReactiveTerminalTargetKind::Unlabeled => None,
                    ReactiveTerminalTargetKind::Labeled => {
                        Some(id(&codegen_label(*target), SyntaxContext::empty()))
                    }
                };
                if matches!(term.terminal, T::Break { .. }) {
                    Stmt::Break(js::BreakStmt { span: SP, label })
                } else {
                    Stmt::Continue(js::ContinueStmt { span: SP, label })
                }
            }
            T::Switch { test, cases, .. } => {
                let discriminant = self.place(test)?;
                let cases = cases
                    .iter()
                    .map(|case| {
                        let test = case.test.as_ref().map(|p| self.place(p)).transpose()?;
                        let cons = case
                            .block
                            .as_ref()
                            .map(|b| self.scoped(b))
                            .transpose()?
                            .unwrap_or_default();
                        // Each case has its own temporary bindings. Empty cases fall through.
                        let cons =
                            if cons.stmts.is_empty() { vec![] } else { vec![Stmt::Block(cons)] };
                        Ok(js::SwitchCase { span: SP, test, cons })
                    })
                    .collect::<Result<_>>()?;
                Stmt::Switch(js::SwitchStmt {
                    body_ctxt: self.bindings.fresh(),
                    span: SP,
                    discriminant,
                    cases,
                })
            }
            T::Try { block: b, handler_binding, handler, .. } => {
                let body = self.scoped(b)?;
                self.scope = self.bindings.fresh();
                self.hoist_functions(handler);
                let param = handler_binding.as_ref().map(|p| self.binding(p)).transpose()?;
                let catch = js::CatchClause {
                    span: SP,
                    param,
                    body: js::BlockStmt {
                        span: SP,
                        ctxt: self.scope,
                        stmts: codegen::block(self, handler)?.0.stmts,
                    },
                };
                Stmt::Try(Box::new(js::TryStmt {
                    span: SP,
                    block: body,
                    handler: Some(catch),
                    finalizer: None,
                }))
            }
            T::For { init, test, update, loop_block, .. } => {
                let init = self.for_init(init)?;
                let test = Some(self.value(test)?);
                let update = update.as_ref().map(|u| self.value(u)).transpose()?;
                let body = Box::new(Stmt::Block(self.scoped(loop_block)?));
                Stmt::For(js::ForStmt { span: SP, init, test, update, body })
            }
            T::ForIn { init, loop_block, span, left_span, .. } => {
                let ReactiveValue::SequenceExpression { instructions, .. } = init else {
                    return Err(unsupported("for-in initializer"));
                };
                let [collection, item] = instructions.as_slice() else {
                    return Err(unsupported("complex for-in initializer"));
                };
                let left = self.for_binding(&item.value, "for..in", span.or(*left_span))?;
                let right = self.value(&collection.value)?;
                let body = Box::new(Stmt::Block(self.scoped(loop_block)?));
                Stmt::ForIn(js::ForInStmt { span: SP, left, right, body })
            }
            T::ForOf { init, test, loop_block, span, left_span, .. } => {
                let ReactiveValue::SequenceExpression { instructions, .. } = init else {
                    return Err(unsupported("for-of initializer"));
                };
                let [
                    ReactiveInstruction {
                        value:
                            ReactiveValue::Instruction(InstructionValue::GetIterator {
                                collection, ..
                            }),
                        ..
                    },
                ] = instructions.as_slice()
                else {
                    return Err(unsupported("complex for-of initializer"));
                };
                let ReactiveValue::SequenceExpression { instructions, .. } = test else {
                    return Err(unsupported("for-of test"));
                };
                let [_, item] = instructions.as_slice() else {
                    // Continue through subsequent statements so lowering and
                    // codegen diagnostics survive together. The shared pipeline
                    // discards the entire rewrite when errors are recorded.
                    let loc = compact_loop_span(span.or(*left_span));
                    self.env.record_error(
                        react_compiler_core::diagnostics::todo_support_non_trivial_inits_2(loc),
                    )?;
                    self.scope = outer;
                    return Ok(());
                };
                let left = self.for_binding(&item.value, "for..of", span.or(*left_span))?;
                let right = self.place(collection)?;
                let body = Box::new(Stmt::Block(self.scoped(loop_block)?));
                Stmt::ForOf(js::ForOfStmt { span: SP, is_await: false, left, right, body })
            }
        };
        set_statement_span(&mut stmt, self.bindings.span(Some(term.span)));
        self.scope = outer;
        if let Some(label) = term.label.as_ref().filter(|l| !l.implicit) {
            if let Stmt::Block(block) = &mut stmt
                && block.stmts.len() == 1
                && !matches!(block.stmts[0], Stmt::Try(_) | Stmt::Decl(_))
            {
                stmt = block.stmts.pop().unwrap();
            }
            stmt = Stmt::Labeled(js::LabeledStmt {
                span: SP,
                label: id(&codegen_label(label.id), SyntaxContext::empty()),
                body: Box::new(stmt),
            });
        }
        body.0.stmts.push(stmt);
        Ok(())
    }
}

fn set_statement_span(stmt: &mut Stmt, span: swc_common::Span) {
    match stmt {
        Stmt::Decl(js::Decl::Var(v)) => v.span = span,
        Stmt::Expr(e) => e.span = span,
        Stmt::Return(s) => s.span = span,
        Stmt::Throw(s) => s.span = span,
        Stmt::If(s) => s.span = span,
        Stmt::Switch(s) => s.span = span,
        Stmt::For(s) => s.span = span,
        Stmt::While(s) => s.span = span,
        Stmt::DoWhile(s) => s.span = span,
        Stmt::Break(s) => s.span = span,
        Stmt::Continue(s) => s.span = span,
        Stmt::ForOf(s) => s.span = span,
        Stmt::ForIn(s) => s.span = span,
        Stmt::Try(s) => s.span = span,
        _ => {}
    }
}

fn compact_loop_span(span: Option<Span>) -> Option<Span> {
    span.map(|s| Span::new(s.start, s.start.saturating_add(3).min(s.end)))
}

fn optional(base: js::OptChainBase, optional: bool) -> Box<Expr> {
    Box::new(Expr::OptChain(js::OptChainExpr { span: SP, base: Box::new(base), optional }))
}
