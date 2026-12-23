use super::syntax::{Expression, span};
use oxc_span::Span;
use oxc_str::Ident;
use react_compiler_core::frontend::jsx::{Attribute, Child, Jsx, Spans, Tag};
use react_compiler_core::frontend::{ExprBuilder, Scopes, SymbolId};
use swc_ecma_ast as swc;

#[derive(Clone, Copy)]
pub enum Node<'a> {
    Element(&'a swc::JSXElement, u32, &'a str),
    Fragment(&'a swc::JSXFragment, u32, &'a str),
}

pub fn builtin(name: &str) -> bool {
    name.as_bytes()[0].is_ascii_lowercase() || name.contains('-')
}

fn container<'a>(c: &'a swc::JSXExprContainer, base: u32) -> Child<'a, Node<'a>> {
    match &c.expr {
        swc::JSXExpr::JSXEmptyExpr(_) => Child::Empty,
        swc::JSXExpr::Expr(e) => Child::Expr(Expression::Node(e, base)),
    }
}

impl<'a> Jsx<'a> for Node<'a> {
    type Expr = Expression<'a>;
    type Member = (&'a swc::JSXMemberExpr, u32);

    fn spans(self) -> Spans {
        match self {
            Self::Element(e, b, _) => Spans {
                node: span(e, b),
                opening: span(&e.opening, b),
                opening_name: Some(span(&e.opening.name, b)),
                closing: e.closing.as_ref().map(|c| span(c, b)),
                closing_name: e.closing.as_ref().map(|c| span(&c.name, b)),
            },
            Self::Fragment(f, b, _) => Spans {
                node: span(f, b),
                opening: span(&f.opening, b),
                opening_name: None,
                closing: Some(span(&f.closing, b)),
                closing_name: None,
            },
        }
    }

    fn tag(self) -> Option<Tag<'a, Self>> {
        use swc::JSXElementName as Name;
        let Self::Element(e, b, _) = self else { return None };
        Some(match &e.opening.name {
            Name::Ident(id) if builtin(&id.sym) => Tag::Builtin(id.sym.as_ref().into()),
            Name::Ident(id) => Tag::Reference(id.sym.as_ref().into(), span(id, b), id),
            Name::JSXMemberExpr(m) => Tag::Member((m, b)),
            Name::JSXNamespacedName(n) => Tag::Namespace(&n.ns.sym, &n.name.sym, span(n, b)),
        })
    }

    fn member((m, b): Self::Member) -> (Tag<'a, Self>, Ident<'a>, Span, Span) {
        let obj = match &m.obj {
            swc::JSXObject::Ident(id) => Tag::Reference(id.sym.as_ref().into(), span(id, b), id),
            swc::JSXObject::JSXMemberExpr(m) => Tag::Member((m.as_ref(), b)),
        };
        (obj, m.prop.sym.as_ref().into(), span(&m.prop, b), span(m, b))
    }

    fn attributes(self) -> impl DoubleEndedIterator<Item = Attribute<'a, Self>> {
        use swc::{JSXAttrName as Name, JSXAttrOrSpread as Attr, JSXAttrValue as Value};
        let (attrs, b, source) = match self {
            Self::Element(e, b, src) => (e.opening.attrs.as_slice(), b, src),
            Self::Fragment(_, b, src) => (&[][..], b, src),
        };
        attrs.iter().map(move |attr| {
            let a = match attr {
                Attr::JSXAttr(a) => a,
                Attr::SpreadElement(s) => {
                    // SWC omits the braces around JSX spreads. Recover them
                    // from the parsed file, including intervening whitespace.
                    let loc = span(s, b);
                    let left = source[..loc.start as usize].trim_end();
                    let right = source[loc.end as usize..].trim_start();
                    if !left.ends_with('{') || !right.starts_with('}') {
                        return Attribute::Invalid;
                    }
                    let full =
                        Span::new((left.len() - 1) as u32, (source.len() - right.len() + 1) as u32);
                    return Attribute::Spread(Expression::Node(&s.expr, b), full);
                }
            };
            let value = match &a.value {
                None => Child::True(span(a, b)),
                Some(Value::Str(s)) => {
                    let loc = span(s, b);
                    // The common lowerer decodes entities. Use the raw string once.
                    if loc.size() < 2 {
                        let Some(text) = s.value.as_str() else {
                            return Attribute::Invalid;
                        };
                        Child::String(text.into(), loc)
                    } else {
                        Child::String(
                            source[loc.start as usize + 1..loc.end as usize - 1].into(),
                            loc,
                        )
                    }
                }
                Some(Value::JSXExprContainer(c)) => container(c, b),
                Some(Value::JSXElement(e)) => Child::Node(Self::Element(e, b, source)),
                Some(Value::JSXFragment(f)) => Child::Node(Self::Fragment(f, b, source)),
            };
            match &a.name {
                Name::Ident(id) => Attribute::Named(id.sym.as_ref().into(), span(id, b), value),
                Name::JSXNamespacedName(ns) => {
                    Attribute::Namespaced(&ns.ns.sym, &ns.name.sym, span(ns, b), value)
                }
            }
        })
    }
    fn children<const INCLUDE_SPREADS: bool>(
        self,
    ) -> impl DoubleEndedIterator<Item = Child<'a, Self>> {
        use swc::JSXElementChild as C;
        let (children, b, source) = match self {
            Self::Element(e, b, src) => (&e.children, b, src),
            Self::Fragment(f, b, src) => (&f.children, b, src),
        };
        children.iter().map(move |c| match c {
            C::JSXText(t) => Child::Text(&t.raw, span(t, b)),
            C::JSXExprContainer(c) => container(c, b),
            C::JSXSpreadChild(s) if INCLUDE_SPREADS => Child::Expr(Expression::Node(&s.expr, b)),
            C::JSXSpreadChild(_) => Child::Empty,
            C::JSXElement(e) => Child::Node(Self::Element(e, b, source)),
            C::JSXFragment(f) => Child::Node(Self::Fragment(f, b, source)),
        })
    }

    fn fbt_symbol<'s>(
        builder: &ExprBuilder<'a, 's, Self::Expr>,
        name: &str,
        span: Span,
    ) -> Option<SymbolId> {
        let scopes = builder.scope();
        let mut scope = *scopes.fbt_scopes.get(&span.start)?;
        loop {
            if let Some(symbol) = scopes.get_binding(scope, name) {
                return Some(symbol);
            }
            scope = scopes.scope_parent(scope)?;
        }
    }

    fn push_fbt_expression(self, expr: Self::Expr, pending: &mut Vec<Child<'a, Self>>) {
        use swc::{BinaryOp as Op, Expr as E};
        let Self::Element(_, _, source) = self else { unreachable!() };
        let Expression::Node(e, base) = expr else { return };
        let child = |e| Child::Expr(Expression::Node(e, base));
        match e {
            E::JSXElement(el) => pending.push(Child::Node(Self::Element(el, base, source))),
            E::JSXFragment(f) => pending.push(Child::Node(Self::Fragment(f, base, source))),
            E::Paren(p) => pending.push(child(&p.expr)),
            E::Cond(c) => pending.extend([child(&c.alt), child(&c.cons)]),
            E::Bin(b) if matches!(b.op, Op::LogicalAnd | Op::LogicalOr | Op::NullishCoalescing) => {
                pending.extend([child(&b.right), child(&b.left)])
            }
            E::Call(c) if matches!(c.callee, swc::Callee::Expr(_)) => {
                pending.extend(
                    c.args
                        .iter()
                        .rev()
                        .filter(|arg| arg.spread.is_none())
                        .map(|arg| child(&arg.expr)),
                );
            }
            E::Arrow(a) => match &*a.body {
                swc::ArrowFunctionBody::Expr(e) => pending.push(child(e)),
                swc::ArrowFunctionBody::FunctionBody(b) => {
                    for stmt in b.stmts.iter().rev() {
                        match stmt {
                            swc::Stmt::Return(s) => pending.extend(s.arg.as_deref().map(child)),
                            swc::Stmt::Expr(s) => pending.push(child(&s.expr)),
                            _ => {}
                        }
                    }
                }
            },
            _ => {}
        }
    }
}
