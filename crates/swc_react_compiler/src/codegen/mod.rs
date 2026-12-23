//! Native SWC emission. Only the handles in the temporary table are shared
//! across branches. The resulting tree owns all of its nodes.
mod expressions;
mod jsx;

use oxc_diagnostics::OxcDiagnostic;
use oxc_span::Span;
use oxc_str::{Ident, IdentHashSet};
use react_compiler_core::codegen::{self, Emitter, LvalueRef, State, codegen_label, emit_value};
use react_compiler_core::react_compiler_hir::{environment::Environment, *};
use react_compiler_core::react_compiler_reactive_scopes::visitors::ReactiveFunctionVisitor;
use rustc_hash::FxHashMap;
use std::rc::Rc;
use swc_common::DUMMY_SP as SP;
use swc_ecma_ast::{self as js, BinaryOp, Expr, Pat, Stmt, VarDeclKind};

type Result<T> = std::result::Result<T, OxcDiagnostic>;
fn unsupported(feature: &str) -> OxcDiagnostic {
    OxcDiagnostic::error(format!("Unsupported SWC code generation for {feature}"))
}

fn id(name: &str) -> js::Ident {
    js::Ident::new_no_ctxt(name.into(), SP)
}

fn reference(name: &str) -> Box<Expr> {
    Box::new(Expr::Ident(id(name)))
}

fn string(value: &str) -> Box<Expr> {
    Box::new(Expr::Lit(js::Lit::Str(value.into())))
}

fn number(value: f64) -> Box<Expr> {
    Box::new(Expr::Lit(js::Lit::Num(value.into())))
}

fn binary(left: Box<Expr>, op: BinaryOp, right: Box<Expr>) -> Box<Expr> {
    Box::new(Expr::Bin(js::BinExpr { span: SP, left, op, right }))
}

fn call(callee: Box<Expr>, args: Vec<js::ExprOrSpread>) -> Box<Expr> {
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

fn slot(cache: Ident<'_>, index: u32) -> js::MemberExpr {
    member(reference(&cache), js::MemberProp::Computed(computed(number(f64::from(index)))))
}

fn assignment(left: js::AssignTarget, right: Box<Expr>) -> Box<Expr> {
    Box::new(Expr::Assign(js::AssignExpr { span: SP, op: js::AssignOp::Assign, left, right }))
}

fn statement(expr: Box<Expr>) -> Stmt {
    Stmt::Expr(js::ExprStmt { span: SP, expr })
}

fn variable(kind: VarDeclKind, name: Pat, init: Option<Box<Expr>>) -> Stmt {
    Stmt::Decl(js::Decl::Var(declaration(kind, name, init)))
}

fn declaration(kind: VarDeclKind, name: Pat, init: Option<Box<Expr>>) -> Box<js::VarDecl> {
    let decl = js::VarDeclarator { name, init, span: SP, definite: false };
    Box::new(js::VarDecl { kind, decls: vec![decl], ..Default::default() })
}

fn block(stmts: Vec<Stmt>) -> js::BlockStmt {
    js::BlockStmt { stmts, ..Default::default() }
}

#[derive(Clone)]
enum Temp {
    Expression(Rc<Expr>),
    Text(swc_atoms::Atom),
}

struct Backend<'a, 'e> {
    env: &'e Environment<'a>,
    state: State<'a, Temp>,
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
}

pub(super) fn generate<'a>(
    func: &ReactiveFunction<'a>,
    env: &Environment<'a>,
    names: IdentHashSet<'a>,
    runtime: &str,
) -> Result<Output> {
    let mut cx =
        Backend { env, state: State::new(env.allocator, names), single_use: FxHashMap::default() };
    cx.function(func, Some(runtime))
}

impl<'a> Backend<'a, '_> {
    fn for_binding(&mut self, value: &ReactiveValue<'a>) -> Result<js::ForHead> {
        let (pat, kind) = match value {
            ReactiveValue::Instruction(InstructionValue::StoreLocal { lvalue, .. }) => {
                (self.binding(&lvalue.place)?, lvalue.kind)
            }
            ReactiveValue::Instruction(InstructionValue::Destructure { lvalue, .. }) => {
                (self.pattern(&lvalue.pattern)?, lvalue.kind)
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
        let mut decl: Option<Box<js::VarDecl>> = None;
        for stmt in codegen::sequence(self, instructions, true)? {
            let Stmt::Decl(js::Decl::Var(mut next)) = stmt else {
                return Err(unsupported("complex for initializer"));
            };
            if let Some(prev) = &mut decl {
                if prev.kind != next.kind {
                    return Err(unsupported("mixed for declarations"));
                }
                prev.decls.append(&mut next.decls);
            } else {
                decl = Some(next);
            }
        }
        Ok(decl.map(js::VarDeclOrExpr::VarDecl))
    }

    fn binding(&self, p: &Place) -> Result<Pat> {
        Ok(id(&self.state.name(self.env, p.identifier)?).into())
    }

    fn function(&mut self, func: &ReactiveFunction<'a>, runtime: Option<&str>) -> Result<Output> {
        Uses(self.env).visit_block(&func.body, &mut self.single_use);
        self.state.register_parameters(self.env, func);
        let mut params = Vec::with_capacity(func.params.len());
        for p in &func.params {
            params.push(match p {
                ParamPattern::Place(p) => self.binding(p)?,
                ParamPattern::Spread(s) => rest(self.binding(&s.place)?),
            });
        }
        let mut body = codegen::block(self, &func.body)?;
        if matches!(body.last(), Some(Stmt::Return(js::ReturnStmt { arg: None, .. }))) {
            body.pop();
        }
        let slots = self.state.next_cache_index;
        let mut prefix = Vec::new();
        for directive in &func.directives {
            let text =
                directive.value.as_str().ok_or_else(|| unsupported("non-UTF-8 directive"))?;
            prefix.push(statement(string(text)));
        }
        if slots > 0 {
            let runtime = runtime.ok_or_else(|| unsupported("nested memo cache"))?;
            let cache = self.state.cache_name();
            prefix.push(self.constant(
                None,
                cache,
                call(reference(runtime), vec![number(f64::from(slots)).into()]),
            ));
        }
        for name in &self.state.hoisted {
            prefix.push(variable(VarDeclKind::Let, id(name).into(), None));
        }
        body.splice(..0, prefix);
        Ok(Output { params, body: js::FunctionBody { span: SP, stmts: body }, slots })
    }
}

fn rest(arg: Pat) -> Pat {
    Pat::Rest(js::RestPat { arg: Box::new(arg), span: SP, dot3_token: SP, type_ann: None })
}

impl<'a> Emitter<'a> for Backend<'a, '_> {
    type Expr = Box<Expr>;
    type Value = Box<Expr>;
    type Stmt = Stmt;
    type Body = Vec<Stmt>;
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

    fn statements(&self) -> Vec<Stmt> {
        vec![]
    }

    fn identifier(&self, name: Ident<'a>) -> Box<Expr> {
        reference(&name)
    }

    fn symbol_for(&self, symbol: &'static str) -> Box<Expr> {
        let callee = Expr::Member(member(reference("Symbol"), js::MemberProp::Ident("for".into())));
        call(Box::new(callee), vec![string(symbol).into()])
    }

    fn compare(&self, left: Box<Expr>, equal: bool, right: Box<Expr>) -> Box<Expr> {
        binary(left, if equal { BinaryOp::EqEqEq } else { BinaryOp::NotEqEq }, right)
    }

    fn or(&self, left: Box<Expr>, right: Box<Expr>) -> Box<Expr> {
        binary(left, BinaryOp::LogicalOr, right)
    }

    fn cache_read(&self, cache: Ident<'a>, index: u32) -> Box<Expr> {
        Box::new(Expr::Member(slot(cache, index)))
    }

    fn cache_write(&self, cache: Ident<'a>, index: u32, value: Box<Expr>) -> Stmt {
        statement(assignment(slot(cache, index).into(), value))
    }

    fn assign(&self, _: Option<Span>, name: Ident<'a>, value: Box<Expr>) -> Stmt {
        statement(assignment(id(&name).into(), value))
    }

    fn declare_output(&self, _: IdentifierId, name: Ident<'a>) -> Stmt {
        variable(VarDeclKind::Let, id(&name).into(), None)
    }

    fn constant(&self, _: Option<Span>, name: Ident<'a>, value: Box<Expr>) -> Stmt {
        variable(VarDeclKind::Const, id(&name).into(), Some(value))
    }

    fn branch(&self, test: Box<Expr>, yes: Vec<Stmt>, no: Option<Vec<Stmt>>) -> Stmt {
        let wrap = |body| Box::new(Stmt::Block(block(body)));
        Stmt::If(js::IfStmt { span: SP, test, cons: wrap(yes), alt: no.map(wrap) })
    }

    fn return_value(&self, value: Box<Expr>) -> Stmt {
        Stmt::Return(js::ReturnStmt { span: SP, arg: Some(value) })
    }

    fn dependency(&self, dep: &ReactiveScopeDependency<'a>) -> Result<Box<Expr>> {
        let mut expr = self.identifier(self.state.name(self.env, dep.identifier)?);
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
                Temp::Text(text) => string(&text),
            });
        }
        if let Some(Some(expr)) = self.state.temp.get(&decl) {
            return Ok(match expr {
                Temp::Expression(e) => Box::new((**e).clone()),
                Temp::Text(text) => string(text),
            });
        }
        Ok(self.identifier(self.state.name(self.env, p.identifier)?))
    }

    fn instruction(&mut self, instr: &ReactiveInstruction<'a>) -> Result<Option<Stmt>> {
        if let ReactiveValue::Instruction(InstructionValue::Debugger { .. }) = &instr.value {
            return Ok(Some(Stmt::Debugger(js::DebuggerStmt { span: SP })));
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
        emit_value(self, instr, expr)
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

    fn terminal(
        &mut self,
        body: &mut Vec<Stmt>,
        term: &ReactiveTerminalStatement<'a>,
    ) -> Result<()> {
        use ReactiveTerminal as T;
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
                let yes = codegen::block(self, consequent)?;
                let no = alternate.as_ref().map(|a| codegen::block(self, a)).transpose()?;
                self.branch(test, yes, no.filter(|body| !body.is_empty()))
            }
            T::Label { block: inner, .. } => Stmt::Block(block(codegen::block(self, inner)?)),
            T::While { test, loop_block, .. } | T::DoWhile { test, loop_block, .. } => {
                let test = self.value(test)?;
                let body = Box::new(Stmt::Block(block(codegen::block(self, loop_block)?)));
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
                    ReactiveTerminalTargetKind::Labeled => Some(id(&codegen_label(*target))),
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
                            .map(|b| codegen::block(self, b))
                            .transpose()?
                            .unwrap_or_default();
                        // Each case has its own temporary bindings. Empty cases fall through.
                        let cons =
                            if cons.is_empty() { cons } else { vec![Stmt::Block(block(cons))] };
                        Ok(js::SwitchCase { span: SP, test, cons })
                    })
                    .collect::<Result<_>>()?;
                Stmt::Switch(js::SwitchStmt {
                    body_ctxt: Default::default(),
                    span: SP,
                    discriminant,
                    cases,
                })
            }
            T::Try { block: b, handler_binding, handler, .. } => {
                let param = handler_binding.as_ref().map(|p| self.binding(p)).transpose()?;
                let body = block(codegen::block(self, b)?);
                let catch = js::CatchClause {
                    span: SP,
                    param,
                    body: block(codegen::block(self, handler)?),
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
                let body = Box::new(Stmt::Block(block(codegen::block(self, loop_block)?)));
                Stmt::For(js::ForStmt { span: SP, init, test, update, body })
            }
            T::ForIn { init, loop_block, .. } => {
                let ReactiveValue::SequenceExpression { instructions, .. } = init else {
                    return Err(unsupported("for-in initializer"));
                };
                let [collection, item] = instructions.as_slice() else {
                    return Err(unsupported("complex for-in initializer"));
                };
                let left = self.for_binding(&item.value)?;
                let right = self.value(&collection.value)?;
                let body = Box::new(Stmt::Block(block(codegen::block(self, loop_block)?)));
                Stmt::ForIn(js::ForInStmt { span: SP, left, right, body })
            }
            T::ForOf { init, test, loop_block, .. } => {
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
                    return Err(unsupported("complex for-of binding"));
                };
                let left = self.for_binding(&item.value)?;
                let right = self.place(collection)?;
                let body = Box::new(Stmt::Block(block(codegen::block(self, loop_block)?)));
                Stmt::ForOf(js::ForOfStmt { span: SP, is_await: false, left, right, body })
            }
        };
        if let Some(label) = term.label.as_ref().filter(|l| !l.implicit) {
            stmt = Stmt::Labeled(js::LabeledStmt {
                span: SP,
                label: id(&codegen_label(label.id)),
                body: Box::new(stmt),
            });
        } else if let Stmt::Block(b) = stmt {
            body.extend(b.stmts);
            return Ok(());
        }
        body.push(stmt);
        Ok(())
    }
}

fn optional(base: js::OptChainBase, optional: bool) -> Box<Expr> {
    Box::new(Expr::OptChain(js::OptChainExpr { span: SP, base: Box::new(base), optional }))
}
