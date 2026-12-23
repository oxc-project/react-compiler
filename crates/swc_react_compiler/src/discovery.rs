//! Component and hook discovery for JavaScript and TypeScript. In particular, the second
//! parameter of an ordinary function must not be treated as a forwarded ref.
use super::functions::Root;
use react_compiler_core::react_compiler_hir::{
    ReactFunctionType as Kind, environment::is_hook_name,
};
use swc_ecma_ast as js;
use swc_ecma_visit::{Visit, VisitWith};

fn upper(name: &str) -> bool {
    name.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
}

fn valid_params<'a>(mut params: impl ExactSizeIterator<Item = &'a js::Pat>) -> bool {
    if params.len() > 2 || params.next().is_some_and(|p| !valid_props(p)) {
        return false;
    }
    match params.next() {
        None => true,
        Some(js::Pat::Ident(id)) => id.sym.contains("ref") || id.sym.contains("Ref"),
        _ => false,
    }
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

pub fn kind(root: Root<'_>, inferred: Option<&str>, wrapper: bool) -> Kind {
    let name = match root {
        Root::Declaration(_, id) => id.map(|i| i.sym.as_ref()),
        _ => inferred,
    };
    let hook = name.is_some_and(is_hook_name);
    if !hook && !wrapper && !name.is_some_and(upper) {
        return Kind::Other;
    }
    let mut body = Body::default();
    let valid = match root {
        Root::Arrow(a) => {
            a.visit_children_with(&mut body);
            if let js::ArrowFunctionBody::Expr(expr) = &*a.body {
                body.non_node = non_node(expr);
            }
            valid_params(a.params.iter())
        }
        Root::Expression(js::FnExpr { function: f, .. }) => inspect(f, &mut body),
        Root::Declaration(f, _) => inspect(f, &mut body),
    };
    if !body.react {
        Kind::Other
    } else if hook {
        Kind::Hook
    } else if wrapper || (valid && !body.non_node) {
        Kind::Component
    } else {
        Kind::Other
    }
}

fn inspect(f: &js::Function, body: &mut Body) -> bool {
    f.visit_children_with(body);
    valid_params(f.params.iter().map(|p| &p.pat))
}

#[derive(Default)]
struct Body {
    react: bool,
    non_node: bool,
}

impl Visit for Body {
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
            self.react |= callee(expr, is_hook_name, upper);
        }
        if !self.react {
            call.visit_children_with(self);
        }
    }
}

fn callee(expr: &js::Expr, matches: impl Fn(&str) -> bool, object: impl Fn(&str) -> bool) -> bool {
    match expr {
        js::Expr::Ident(id) => matches(&id.sym),
        js::Expr::Member(m) => matches!((&*m.obj, &m.prop),
            (js::Expr::Ident(id), js::MemberProp::Ident(key)) if object(&id.sym) && matches(&key.sym)),
        _ => false,
    }
}

pub fn wrapper(call: &js::CallExpr) -> bool {
    matches!(&call.callee, js::Callee::Expr(expr) if callee(expr, |s| matches!(s, "forwardRef" | "memo"), |s| s=="React"))
}
