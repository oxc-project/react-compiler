//! Only value-level TypeScript syntax needs HIR instructions. Keep the
//! annotation's byte range in the original file and its lowering category.
use super::syntax::{Expression, Property, span};
use oxc_diagnostics::OxcDiagnostic;
use oxc_span::Span;
use react_compiler_core::diagnostics::frontend_invariant;
use react_compiler_core::frontend::{
    ExprBuilder, InstructionValue, RawTypeCategory as Category, type_cast,
};
use swc_ecma_ast::{Expr, TsEntityName, TsKeywordTypeKind as K, TsType};

fn category(ty: &TsType) -> Category {
    match ty {
        TsType::TsArrayType(_) => Category::Array,
        TsType::TsTypeRef(r) if matches!(&r.type_name,TsEntityName::Ident(id) if id.sym == "Array") => {
            Category::Array
        }
        TsType::TsKeywordType(k)
            if matches!(
                k.kind,
                K::TsNumberKeyword
                    | K::TsBooleanKeyword
                    | K::TsNullKeyword
                    | K::TsStringKeyword
                    | K::TsSymbolKeyword
                    | K::TsUndefinedKeyword
                    | K::TsVoidKeyword
            ) =>
        {
            Category::Primitive
        }
        _ => Category::Other,
    }
}

pub fn cast<'a>(
    builder: &mut ExprBuilder<'a, '_, Expression<'a>>,
    e: &'a Expr,
    base: u32,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let loc = span(e, base);
    let (inner, ty, satisfies) = match e {
        Expr::TsAs(a) => (&a.expr, &a.type_ann, false),
        Expr::TsSatisfies(a) => (&a.expr, &a.type_ann, true),
        Expr::TsTypeAssertion(a) => (&a.expr, &a.type_ann, false),
        Expr::TsConstAssertion(a) => {
            // SWC has no type node for `as const` or `<const>`.
            let annotation = if loc.start == span(&a.expr, base).start {
                Span::new(loc.end - 5, loc.end)
            } else {
                let source = builder.scope().source;
                let range = &source[loc.start as usize..span(&a.expr, base).start as usize];
                let keyword = skip_trivia(&range[1..]);
                if !keyword.starts_with("const") {
                    return Err(frontend_invariant("Missing const assertion"));
                }
                let start = loc.start + (range.len() - keyword.len()) as u32;
                Span::new(start, start + 5)
            };
            return type_cast(
                builder,
                Expression::Node(&a.expr, base),
                loc,
                annotation,
                Category::Other,
                false,
            );
        }
        _ => unreachable!(),
    };
    builder.scope().types.borrow_mut().casts.insert(span(ty, base).start, ty.clone());
    type_cast(builder, Expression::Node(inner, base), loc, span(ty, base), category(ty), satisfies)
}

// SWC includes the annotation in arrow binding spans, and in every array
// or object parameter. OXC distinguishes parameter and pattern locations.
pub fn identifier_span(loc: Span, source: &str) -> Span {
    let token = &source[loc.start as usize..loc.end as usize];
    let length = token
        .find(|c: char| matches!(c, ':' | '?' | '/') || c.is_whitespace())
        .unwrap_or(token.len());
    Span::new(loc.start, loc.start + length as u32)
}

// Search only between known tokens. A delimiter or "const" inside a
// comment must not affect a binding or assertion's byte range.
pub(super) fn skip_trivia(mut text: &str) -> &str {
    loop {
        text = text.trim_start_matches(|c: char| c.is_whitespace() || c == '\u{feff}');
        if let Some(rest) = text.strip_prefix("/*") {
            text = rest.split_once("*/").map_or("", |(_, s)| s);
        } else if let Some(rest) = text.strip_prefix("//") {
            text = rest.split_once(['\n', '\r', '\u{2028}', '\u{2029}']).map_or("", |(_, s)| s);
        } else {
            return text;
        }
    }
}

pub fn pattern_span(
    loc: Span,
    ty: Option<&swc_ecma_ast::TsTypeAnn>,
    last: Option<&impl swc_common::Spanned>,
    base: u32,
    source: &str,
    close: char,
) -> Span {
    let Some(ty) = ty else { return loc };
    let start = last.map_or(loc.start + 1, |item| span(item, base).end);
    let end = span(ty, base).start;
    let mut tail = skip_trivia(&source[start as usize..end as usize]);
    while let Some(rest) = tail.strip_prefix(',') {
        tail = skip_trivia(rest);
    }
    if tail.starts_with(close) { Span::new(loc.start, end - tail.len() as u32 + 1) } else { loc }
}

pub fn unwrap_expression(mut e: &Expr) -> &Expr {
    loop {
        e = match e {
            Expr::Paren(p) => &p.expr,
            Expr::TsAs(a) => &a.expr,
            Expr::TsSatisfies(a) => &a.expr,
            Expr::TsNonNull(a) => &a.expr,
            Expr::TsInstantiation(a) => &a.expr,
            Expr::TsTypeAssertion(a) => &a.expr,
            Expr::TsConstAssertion(a) => &a.expr,
            _ => return e,
        }
    }
}

#[derive(Clone, Copy)]
pub enum Destination<'a> {
    Ident(&'a swc_ecma_ast::Ident),
    Member(Property<'a>),
}

pub fn destination(left: &swc_ecma_ast::SimpleAssignTarget, base: u32) -> Option<Destination<'_>> {
    use swc_ecma_ast::SimpleAssignTarget as L;
    let inner = match left {
        L::Ident(id) => return Some(Destination::Ident(&id.id)),
        L::SuperProp(m) => return Some(Destination::Member(Property::Super(m, base))),
        L::Member(m) => return Some(Destination::Member(Property::Member(m, base, false))),
        L::Paren(p) => &p.expr,
        L::TsAs(a) => &a.expr,
        L::TsSatisfies(a) => &a.expr,
        L::TsNonNull(a) => &a.expr,
        L::TsTypeAssertion(a) => &a.expr,
        L::TsInstantiation(a) => &a.expr,
        _ => return None,
    };
    match unwrap_expression(inner) {
        Expr::Ident(id) => Some(Destination::Ident(id)),
        Expr::SuperProp(m) => Some(Destination::Member(Property::Super(m, base))),
        Expr::Member(m) => Some(Destination::Member(Property::Member(m, base, false))),
        _ => None,
    }
}

/// Parentheses are not part of OXC's assignment target. An assertion inside
/// those parentheses still contributes its full range to a conditional store.
pub fn target_span(left: &swc_ecma_ast::SimpleAssignTarget, base: u32) -> Span {
    let swc_ecma_ast::SimpleAssignTarget::Paren(p) = left else { return span(left, base) };
    let mut e = &*p.expr;
    while let Expr::Paren(p) = e {
        e = &p.expr;
    }
    span(e, base)
}

use swc_ecma_ast as js;

// Restore signature metadata positionally on uncached functions, like
// OXC's copy_param_ts_metadata. Memoized functions erase the signature.
fn restore(pat: &mut js::Pat, source: &mut js::Pat) {
    let (ty, optional) = match source {
        js::Pat::Assign(a) => return restore(pat, &mut a.left),
        js::Pat::Ident(p) => (p.type_ann.take(), p.optional),
        js::Pat::Object(p) => (p.type_ann.take(), p.optional),
        js::Pat::Array(p) => (p.type_ann.take(), p.optional),
        js::Pat::Rest(p) => (p.type_ann.take(), false),
        _ => return,
    };
    if let js::Pat::Ident(p) = pat {
        p.type_ann = ty;
        p.optional = optional;
    } else if let js::Pat::Rest(p) = pat {
        p.type_ann = ty;
    }
}

pub fn replace_params(f: &mut js::Function, params: Vec<js::Pat>, keep: bool) {
    let mut original = std::mem::take(&mut f.params).into_iter();
    if !keep {
        f.type_params = None;
        f.this_param = None;
        f.return_type = None;
    }
    f.params = params
        .into_iter()
        .map(|pat| {
            let mut param = js::Param::from(pat);
            if keep && let Some(mut old) = original.next() {
                restore(&mut param.pat, &mut old.pat);
                param.decorators = old.decorators;
            }
            param
        })
        .collect();
}

pub fn replace_arrow_params(f: &mut js::ArrowExpr, mut params: Vec<js::Pat>, keep: bool) {
    if keep {
        for (new, old) in params.iter_mut().zip(&mut f.params) {
            restore(new, old);
        }
    } else {
        f.type_params = None;
        f.return_type = None;
    }
    f.params = params;
}

// Keep only the opaque pieces referenced from HIR. Copy each native
// subtree once, then transfer ownership when its instruction is emitted.
#[derive(Default)]
pub struct Preserved {
    pub bindings:
        rustc_hash::FxHashMap<js::Id, react_compiler_core::react_compiler_hir::IdentifierId>,
    pub casts: rustc_hash::FxHashMap<u32, Box<TsType>>,
    pub enums: rustc_hash::FxHashMap<u32, Box<js::TsEnumDecl>>,
}
impl Preserved {
    pub fn clear(&mut self) {
        self.bindings.clear();
        self.casts.clear();
        self.enums.clear();
    }
}

// Casts survive signature erasure. A reference to an erased type parameter
// must not retain a binding to a declaration no longer in the program.
pub fn erase_generics(
    body: &mut js::FunctionBody,
    types: &js::TsTypeParamDecl,
    unresolved: swc_common::SyntaxContext,
) {
    use swc_ecma_visit::{VisitMut, VisitMutWith};
    struct Erase<'a>(&'a js::TsTypeParamDecl, swc_common::SyntaxContext);
    impl VisitMut for Erase<'_> {
        fn visit_mut_ts_type_ref(&mut self, reference: &mut js::TsTypeRef) {
            if let TsEntityName::Ident(id) = &mut reference.type_name
                && self.0.params.iter().any(|p| p.name.to_id() == id.to_id())
            {
                id.ctxt = self.1;
            }
            reference.visit_mut_children_with(self);
        }
    }
    body.visit_mut_with(&mut Erase(types, unresolved));
}

// A gate gives the optimized branch its own scope, and a guard creates a
// block inside it. Preserved enum syntax and its reads must move together.
pub fn rebind_enums(stmts: &mut [js::Stmt], target: swc_common::SyntaxContext) {
    use swc_ecma_visit::{VisitMut, VisitMutWith};
    struct Move(rustc_hash::FxHashSet<js::Id>, swc_common::SyntaxContext);
    impl VisitMut for Move {
        fn visit_mut_ident(&mut self, id: &mut js::Ident) {
            if self.0.contains(&id.to_id()) {
                id.ctxt = self.1;
            }
        }
    }
    let ids: rustc_hash::FxHashSet<_> = stmts
        .iter()
        .filter_map(|s| match s {
            js::Stmt::Decl(js::Decl::TsEnum(e)) if e.id.ctxt != target => Some(e.id.to_id()),
            _ => None,
        })
        .collect();
    if !ids.is_empty() {
        let mut mover = Move(ids, target);
        for stmt in stmts {
            stmt.visit_mut_with(&mut mover);
        }
    }
}

/// In a type query only the leftmost name is a reference to a value binding.
/// The qualifier on the right is a property name, even when it shadows a local.
pub fn rebind_queries(ty: &mut TsType, resolve: impl Fn(&js::Id) -> Option<js::Ident>) {
    use swc_ecma_visit::{VisitMut, VisitMutWith};
    struct Queries<F>(F);
    impl<F: Fn(&js::Id) -> Option<js::Ident>> VisitMut for Queries<F> {
        fn visit_mut_ts_type_query(&mut self, query: &mut js::TsTypeQuery) {
            if let js::TsTypeQueryExpr::TsEntityName(name) = &mut query.expr_name {
                let mut left = name;
                while let TsEntityName::TsQualifiedName(qualified) = left {
                    left = &mut qualified.left;
                }
                if let TsEntityName::Ident(id) = left
                    && let Some(next) = (self.0)(&id.to_id())
                {
                    id.sym = next.sym;
                    id.ctxt = next.ctxt;
                }
            }
            query.visit_mut_children_with(self);
        }
    }
    ty.visit_mut_with(&mut Queries(resolve));
}
