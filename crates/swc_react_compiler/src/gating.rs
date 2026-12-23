//! Mirrors React 0572957be4, babel-plugin-react-compiler/src/Entrypoint/Gating.ts.
//! Gate only successful rewrites. The parsed function becomes the fallback,
//! retaining its existing resolver contexts. The optimized branch owns new
//! function and private-name contexts, even when the two branches print alike.
use super::{codegen::Output, compile::Names, functions::Root};
use rustc_hash::FxHashMap;
use swc_common::{DUMMY_SP as SP, Mark, SyntaxContext, util::take::Take};
use swc_ecma_ast::*;
use swc_ecma_visit::{Visit, VisitMut, VisitMutWith};

pub fn fresh(top: SyntaxContext) -> SyntaxContext {
    SyntaxContext::empty().apply_mark(Mark::fresh(top.outer()))
}

#[derive(Default)]
pub struct References(FxHashMap<Id, u32>);
impl Visit for References {
    fn visit_ident(&mut self, i: &Ident) {
        self.0
            .entry(i.to_id())
            .and_modify(|pos| *pos = (*pos).min(i.span.lo.0))
            .or_insert(i.span.lo.0);
    }
    fn visit_ts_type(&mut self, _: &TsType) {}
}

struct Hoisted {
    result: Ident,
    optimized: Ident,
    original: Ident,
}
struct Gate {
    callee: Ident,
    ctxt: SyntaxContext,
    private: Option<SyntaxContext>,
    hoisted: Option<Hoisted>,
    output: Output,
}

#[derive(Default)]
pub struct Gates {
    plans: FxHashMap<u32, Gate>,
    before: Vec<Stmt>,
    default_export: Option<Ident>,
    var_scope: Option<SyntaxContext>,
}

impl Gates {
    pub fn apply(mut self, program: &mut Program) {
        if !self.plans.is_empty() {
            program.visit_mut_with(&mut self);
            debug_assert!(self.plans.is_empty());
        }
    }

    pub fn insert(
        &mut self,
        root: Root<'_>,
        callee: Ident,
        scope: (SyntaxContext, Option<SyntaxContext>),
        output: Output,
        names: &mut Names,
        references: &References,
    ) {
        let start = root.span().lo.0;
        let hoisted = if let Root::Declaration(_, Some(id)) = root
            && references.0.get(&id.to_id()).is_some_and(|&pos| pos < start)
        {
            let mut local = |hint: String| Ident::new(names.unique(&hint).into(), SP, id.ctxt);
            Some(Hoisted {
                result: local(format!("{}_result", callee.sym)),
                original: local(format!("{}_unoptimized", id.sym)),
                optimized: local(format!("{}_optimized", id.sym)),
            })
        } else {
            None
        };
        self.plans.insert(start, Gate { callee, ctxt: scope.0, private: scope.1, hoisted, output });
    }

    fn declaration(&mut self, mut original: FnExpr, mut gate: Gate) -> Decl {
        let id = original.ident.clone().unwrap();
        let compiled = gate.function(&original.function);
        let top = gate.callee.ctxt;
        let test = invoke(gate.callee, vec![]);
        if let Some(mut h) = gate.hoisted {
            // Unlike the TS implementation, hoist the gate result too. A
            // synchronous early call safely falls back to the original.
            h.result.ctxt = self.var_scope.unwrap_or(top);
            // Preserve the hoisted name when e.g. memo(Foo) precedes Foo.
            // Evaluate the gate once, then forward each argument including rest.
            let wrapper = h.wrapper(&original.function, id.clone(), top);
            self.before.push(Stmt::Decl(function(h.optimized, compiled)));
            self.before.push(Stmt::Decl(variable(h.result, test, VarDeclKind::Var)));
            self.before.push(Stmt::Decl(function(h.original, original.function)));
            return wrapper;
        }
        let mut optimized = FnExpr { ident: Some(id.clone()), function: compiled };
        for branch in [&mut original, &mut optimized] {
            let ctxt = fresh(top);
            branch.visit_mut_with(&mut PrivateName(id.to_id(), ctxt));
        }
        variable(id, conditional(test, Expr::Fn(optimized), Expr::Fn(original)), VarDeclKind::Const)
    }
}

struct PrivateName(Id, SyntaxContext);
impl VisitMut for PrivateName {
    fn visit_mut_ident(&mut self, id: &mut Ident) {
        if id.ctxt == self.0.1 && id.sym == self.0.0 {
            id.ctxt = self.1;
        }
    }
}

fn variable(id: Ident, value: Box<Expr>, kind: VarDeclKind) -> Decl {
    Decl::Var(Box::new(VarDecl {
        kind,
        decls: vec![VarDeclarator {
            span: SP,
            name: id.into(),
            init: Some(value),
            definite: false,
        }],
        ..Default::default()
    }))
}
fn function(ident: Ident, function: Box<Function>) -> Decl {
    Decl::Fn(FnDecl { ident, function, declare: false })
}
fn invoke(id: Ident, args: Vec<ExprOrSpread>) -> Box<Expr> {
    Box::new(Expr::Call(CallExpr {
        callee: Callee::Expr(Box::new(Expr::Ident(id))),
        args,
        ..Default::default()
    }))
}
fn conditional(test: Box<Expr>, compiled: Expr, original: Expr) -> Box<Expr> {
    Box::new(Expr::Cond(CondExpr {
        span: SP,
        test,
        cons: Box::new(compiled),
        alt: Box::new(original),
    }))
}

impl Gate {
    fn function(&mut self, original: &Function) -> Box<Function> {
        Box::new(Function {
            span: original.span,
            ctxt: self.ctxt,
            is_async: original.is_async,
            params: std::mem::take(&mut self.output.params).into_iter().map(Into::into).collect(),
            body: Some(self.output.body.take()),
            ..Default::default()
        })
    }

    fn expression(mut self, original: Expr) -> Box<Expr> {
        let compiled = match &original {
            Expr::Fn(f) => Expr::Fn(FnExpr {
                ident: f.ident.clone().map(|mut id| {
                    id.ctxt = self.private.unwrap();
                    id
                }),
                function: self.function(&f.function),
            }),
            Expr::Arrow(a) => Expr::Arrow(ArrowExpr {
                span: a.span,
                ctxt: self.ctxt,
                is_async: a.is_async,
                params: self.output.params,
                body: Box::new(ArrowFunctionBody::FunctionBody(self.output.body)),
                ..Default::default()
            }),
            _ => unreachable!(),
        };
        conditional(invoke(self.callee, vec![]), compiled, original)
    }
}

impl Hoisted {
    fn wrapper(&self, f: &Function, name: Ident, top: SyntaxContext) -> Decl {
        let ctxt = fresh(top);
        let mut args = Vec::new();
        let mut params = Vec::new();
        for (i, param) in f.params.iter().enumerate() {
            let arg = Ident::new(format!("arg{i}").into(), SP, ctxt);
            let spread = param.pat.is_rest();
            args.push(ExprOrSpread {
                expr: Box::new(Expr::Ident(arg.clone())),
                spread: spread.then_some(SP),
            });
            let mut pat = Pat::from(arg);
            if spread {
                pat = Pat::Rest(RestPat {
                    span: SP,
                    dot3_token: SP,
                    arg: Box::new(pat),
                    type_ann: None,
                });
            }
            params.push(pat.into());
        }
        let forward = |id: &Ident| {
            Stmt::Return(ReturnStmt { span: SP, arg: Some(invoke(id.clone(), args.clone())) })
        };
        let stmts = vec![
            Stmt::If(IfStmt {
                span: SP,
                test: Box::new(Expr::Ident(self.result.clone())),
                cons: Box::new(forward(&self.optimized)),
                alt: None,
            }),
            forward(&self.original),
        ];
        function(
            name,
            Box::new(Function {
                ctxt,
                params,
                body: Some(FunctionBody { span: SP, stmts }),
                ..Default::default()
            }),
        )
    }
}

impl VisitMut for Gates {
    fn visit_mut_function(&mut self, f: &mut Function) {
        let parent = self.var_scope.replace(f.ctxt);
        f.visit_mut_children_with(self);
        self.var_scope = parent;
    }
    fn visit_mut_arrow_expr(&mut self, f: &mut ArrowExpr) {
        let parent = self.var_scope.replace(f.ctxt);
        f.visit_mut_children_with(self);
        self.var_scope = parent;
    }

    fn visit_mut_expr(&mut self, e: &mut Expr) {
        let start = match e {
            Expr::Fn(f) => Some(f.function.span.lo.0),
            Expr::Arrow(a) => Some(a.span.lo.0),
            _ => None,
        };
        if let Some(gate) = start.and_then(|k| self.plans.remove(&k)) {
            *e = *gate.expression(e.take());
        } else {
            e.visit_mut_children_with(self);
        }
    }
    fn visit_mut_decl(&mut self, d: &mut Decl) {
        if let Decl::Fn(f) = d
            && let Some(gate) = self.plans.remove(&f.function.span.lo.0)
        {
            *d = self.declaration(
                FnExpr { ident: Some(f.ident.take()), function: f.function.take() },
                gate,
            );
        } else {
            d.visit_mut_children_with(self);
        }
    }
    fn visit_mut_module_item(&mut self, item: &mut ModuleItem) {
        if let ModuleItem::ModuleDecl(ModuleDecl::ExportDefaultDecl(export)) = item
            && let DefaultDecl::Fn(f) = &mut export.decl
            && let Some(gate) = self.plans.remove(&f.function.span.lo.0)
        {
            if f.ident.is_none() {
                *item = ModuleDecl::ExportDefaultExpr(ExportDefaultExpr {
                    span: export.span,
                    expr: gate.expression(Expr::Fn(f.take())),
                })
                .into();
            } else if gate.hoisted.is_some() {
                let Decl::Fn(wrapper) = self.declaration(f.take(), gate) else { unreachable!() };
                *f = FnExpr { ident: Some(wrapper.ident), function: wrapper.function };
            } else {
                self.default_export = f.ident.clone();
                *item = Stmt::Decl(self.declaration(f.take(), gate)).into();
            }
        } else {
            item.visit_mut_children_with(self);
        }
    }
    fn visit_mut_module_items(&mut self, items: &mut Vec<ModuleItem>) {
        for mut item in std::mem::take(items) {
            item.visit_mut_with(self);
            items.extend(self.before.drain(..).map(ModuleItem::Stmt));
            items.push(item);
            if let Some(id) = self.default_export.take() {
                items.push(
                    ModuleDecl::ExportDefaultExpr(ExportDefaultExpr {
                        span: SP,
                        expr: Box::new(Expr::Ident(id)),
                    })
                    .into(),
                );
            }
        }
    }
    fn visit_mut_stmts(&mut self, stmts: &mut Vec<Stmt>) {
        for mut stmt in std::mem::take(stmts) {
            stmt.visit_mut_with(self);
            stmts.append(&mut self.before);
            stmts.push(stmt);
        }
    }
}
