//! Runtime calls for compiled roots. Nested functions share the hook guard,
//! but never allocate a separate refresh cache or report a render.
use super::*;
use codegen::GuardKind;

impl Backend<'_, '_> {
    pub(super) fn guard(
        &self,
        name: &str,
        ctxt: SyntaxContext,
        mut body: Vec<Stmt>,
        enter: GuardKind,
        exit: GuardKind,
    ) -> Stmt {
        let invoke = |kind: GuardKind| {
            statement(call(
                reference(name, self.bindings.top),
                vec![number(kind as u8 as f64).into()],
            ))
        };
        body.insert(0, invoke(enter));
        Stmt::Try(Box::new(js::TryStmt {
            span: SP,
            block: js::BlockStmt { span: SP, ctxt, stmts: body },
            handler: None,
            finalizer: Some(js::BlockStmt {
                span: SP,
                ctxt: self.bindings.fresh(),
                stmts: vec![invoke(exit)],
            }),
        }))
    }

    pub(super) fn checked_call(&self, callee: IdentifierId, expr: Box<Expr>) -> Box<Expr> {
        let Some(name) = self.bindings.features.guard.as_deref() else { return expr };
        if self.env.get_hook_kind_for_id(callee).ok().flatten().is_none() {
            return expr;
        }
        let guarded = self.guard(
            name,
            self.bindings.fresh(),
            vec![self.return_value(expr)],
            GuardKind::AllowHook,
            GuardKind::DisallowHook,
        );
        let function = js::Function {
            ctxt: self.bindings.fresh(),
            body: Some(js::FunctionBody { span: SP, stmts: vec![guarded] }),
            ..Default::default()
        };
        call(Box::new(Expr::Fn(js::FnExpr { ident: None, function: Box::new(function) })), vec![])
    }

    // React 0572957be4, compiler/crates/react_compiler_reactive_scopes/src/codegen_reactive_function.rs
    // The gates are boolean bindings. Only the render counter is called.
    pub(super) fn instrument(&self, name: &str, config: &crate::imports::Instrument) -> Stmt {
        let global = config.global.as_deref().map(|name| reference(name, self.bindings.unresolved));
        let flag = config.flag.as_deref().map(|name| reference(name, self.bindings.top));
        let test = match (global, flag) {
            (Some(g), Some(f)) => binary(g, BinaryOp::LogicalAnd, f),
            (Some(g), None) | (None, Some(g)) => g,
            _ => unreachable!("validated instrumentation"),
        };
        let invoke = call(
            reference(&config.function, self.bindings.top),
            vec![string(name).into(), string(&config.filename).into()],
        );
        Stmt::If(js::IfStmt { span: SP, test, cons: Box::new(statement(invoke)), alt: None })
    }
}
