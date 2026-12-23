//! Component and hook discovery for JavaScript and TypeScript. In particular, the second
//! parameter of an ordinary function must not be treated as a forwarded ref.
use super::functions::Root;
use react_compiler_core::program::{BodyInfo, Callee, valid_component_params};
use swc_ecma_ast as js;
use swc_ecma_visit::{Visit, VisitWith};

pub fn valid_params(root: Root<'_>) -> bool {
    match root {
        Root::Arrow(a) => params(a.params.iter()),
        Root::Expression(f) => params(f.function.params.iter().map(|p| &p.pat)),
        Root::Declaration(f, _) => params(f.params.iter().map(|p| &p.pat)),
    }
}

fn params<'a>(mut params: impl ExactSizeIterator<Item = &'a js::Pat>) -> bool {
    valid_component_params(
        params.len(),
        params.next().is_some_and(valid_props),
        params.next().and_then(|p| {
            let pat = match p {
                js::Pat::Assign(a) => &*a.left,
                pat => pat,
            };
            if let js::Pat::Ident(id) = pat { Some(id.sym.as_ref()) } else { None }
        }),
    )
}

fn valid_props(pat: &js::Pat) -> bool {
    use js::{TsKeywordTypeKind::*, TsType::*};
    let ann = match pat {
        js::Pat::Ident(p) => &p.type_ann,
        js::Pat::Array(p) => &p.type_ann,
        js::Pat::Object(p) => &p.type_ann,
        js::Pat::Assign(p) => return valid_props(&p.left),
        js::Pat::Rest(_) => return false,
        _ => return true,
    };
    !matches!(
        ann.as_ref().map(|a| &*a.type_ann),
        Some(
            TsArrayType(_)
                | TsFnOrConstructorType(_)
                | TsLitType(_)
                | TsTupleType(_)
                | TsKeywordType(js::TsKeywordType {
                    kind: TsBigIntKeyword
                        | TsBooleanKeyword
                        | TsNeverKeyword
                        | TsNumberKeyword
                        | TsStringKeyword
                        | TsSymbolKeyword,
                    ..
                })
        )
    )
}

fn non_node(value: &js::Expr) -> bool {
    use js::Expr::*;
    matches!(
        value.unwrap_parens(),
        Object(_) | Arrow(_) | Fn(_) | Lit(js::Lit::BigInt(_)) | Class(_) | New(_)
    )
}

pub fn inspect_candidate(root: Root<'_>) -> BodyInfo {
    let mut body = Body::default();
    match root {
        Root::Arrow(a) => {
            a.visit_children_with(&mut body);
            if let js::ArrowFunctionBody::Expr(expr) = &*a.body {
                body.non_node = non_node(expr);
            }
        }
        Root::Expression(f) => f.function.visit_children_with(&mut body),
        Root::Declaration(f, _) => {
            f.visit_children_with(&mut body);
        }
    }
    BodyInfo { calls_hooks_or_creates_jsx: body.react, returns_non_node: body.non_node }
}

#[derive(Default)]
struct Body {
    react: bool,
    non_node: bool,
}

impl Body {
    // Object methods contribute JSX and hook calls to the containing
    // function, but their returns do not determine the outer return type.
    fn method(&mut self, f: &js::Function) {
        let mut inner = Self::default();
        f.body.visit_with(&mut inner);
        self.react |= inner.react;
    }
}

impl Visit for Body {
    fn visit_method_prop(&mut self, p: &js::MethodProp) {
        self.method(&p.function);
    }
    fn visit_getter_prop(&mut self, p: &js::GetterProp) {
        self.method(&p.function);
    }
    fn visit_setter_prop(&mut self, p: &js::SetterProp) {
        self.method(&p.function);
    }
    // Match OXC's inference scan. Parameter defaults are examined, but
    // variable binding patterns, property keys and assignment targets aren't.
    fn visit_var_declarator(&mut self, decl: &js::VarDeclarator) {
        decl.init.visit_with(self);
    }
    fn visit_prop_name(&mut self, _: &js::PropName) {}
    fn visit_assign_expr(&mut self, expr: &js::AssignExpr) {
        expr.right.visit_with(self);
    }
    fn visit_function(&mut self, _: &js::Function) {}
    fn visit_arrow_expr(&mut self, _: &js::ArrowExpr) {}
    fn visit_class(&mut self, _: &js::Class) {}
    fn visit_jsx_element(&mut self, _: &js::JSXElement) {
        self.react = true;
    }
    fn visit_jsx_fragment(&mut self, _: &js::JSXFragment) {
        self.react = true;
    }
    fn visit_return_stmt(&mut self, stmt: &js::ReturnStmt) {
        self.non_node = stmt.arg.as_deref().is_none_or(non_node);
        stmt.visit_children_with(self);
    }
    fn visit_call_expr(&mut self, call: &js::CallExpr) {
        if let js::Callee::Expr(expr) = &call.callee {
            self.react |= callee(expr).is_some_and(Callee::is_hook);
        }
        if !self.react {
            call.visit_children_with(self);
        }
    }
}

fn callee(expr: &js::Expr) -> Option<Callee<'_>> {
    match expr {
        js::Expr::Ident(id) => Some(Callee { object: None, name: &id.sym }),
        js::Expr::Member(m) => {
            let (js::Expr::Ident(id), js::MemberProp::Ident(key)) = (&*m.obj, &m.prop) else {
                return None;
            };
            Some(Callee { object: Some(&id.sym), name: &key.sym })
        }
        _ => None,
    }
}

pub fn wrapper(call: &js::CallExpr) -> bool {
    matches!(&call.callee, js::Callee::Expr(expr) if callee(expr).and_then(Callee::wrapper_name).is_some())
}
