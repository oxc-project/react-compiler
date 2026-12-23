use super::*;
pub(super) use react_compiler_core::react_compiler_lowering::build_hir::jsx::*;

#[derive(Clone, Copy)]
pub(super) enum OxcJsx<'b, 'a> {
    Element(&'b oxc::JSXElement<'a>),
    Fragment(&'b oxc::JSXFragment<'a>),
}

impl<'b, 'a: 'b> OxcJsx<'b, 'a> {
    fn expr(container: &'b oxc::JSXExpressionContainer<'a>) -> Child<'a, Self> {
        container.expression.as_expression().map_or(Child::Empty, |expr| Child::Expr(OxcExpr(expr)))
    }
    fn reference(id: &oxc::IdentifierReference<'a>) -> Tag<'a, Self> {
        Tag::Reference(id.name, id.span, id.reference_id.get())
    }
}

impl<'b, 'a: 'b> Jsx<'a> for OxcJsx<'b, 'a> {
    type Expr = OxcExpr<'b, 'a>;
    type Member = &'b oxc::JSXMemberExpression<'a>;
    fn spans(self) -> Spans {
        match self {
            Self::Element(e) => Spans {
                node: e.span,
                opening: e.opening_element.span,
                opening_name: Some(e.opening_element.name.span()),
                closing: e.closing_element.as_ref().map(|c| c.span),
                closing_name: e.closing_element.as_ref().map(|c| c.name.span()),
            },
            Self::Fragment(f) => Spans {
                node: f.span,
                opening: f.opening_fragment.span,
                opening_name: None,
                closing: Some(f.closing_fragment.span),
                closing_name: None,
            },
        }
    }
    fn tag(self) -> Option<Tag<'a, Self>> {
        use oxc::JSXElementName as Name;
        let Self::Element(e) = self else { return None };
        Some(match &e.opening_element.name {
            Name::Identifier(id) => Tag::Builtin(id.name.as_str().into()),
            Name::IdentifierReference(id) => Self::reference(id),
            Name::ThisExpression(_) => Tag::Builtin("this".into()),
            Name::MemberExpression(m) => Tag::Member(m.as_ref()),
            Name::NamespacedName(ns) => {
                Tag::Namespace(ns.namespace.name.as_str(), ns.name.name.as_str(), ns.span)
            }
        })
    }
    fn member(m: Self::Member) -> (Tag<'a, Self>, Ident<'a>, Span, Span) {
        use oxc::JSXMemberExpressionObject as Object;
        let parent = match &m.object {
            Object::IdentifierReference(id) => Self::reference(id),
            Object::ThisExpression(t) => Tag::Reference("this".into(), t.span, None),
            Object::MemberExpression(inner) => Tag::Member(inner.as_ref()),
        };
        (parent, m.property.name.as_str().into(), m.property.span, m.span)
    }
    fn attributes(self) -> impl DoubleEndedIterator<Item = Attribute<'a, Self>> {
        use oxc::{JSXAttributeItem as Item, JSXAttributeName as Name, JSXAttributeValue as Value};
        let attrs = match self {
            Self::Element(e) => e.opening_element.attributes.as_slice(),
            Self::Fragment(_) => &[],
        };
        attrs.iter().map(|attr| match attr {
            Item::SpreadAttribute(s) => Attribute::Spread(OxcExpr(&s.argument), s.span),
            Item::Attribute(a) => {
                let value = match &a.value {
                    None => Child::True(a.span),
                    Some(Value::StringLiteral(s)) => Child::String(s.value, s.span),
                    Some(Value::ExpressionContainer(c)) => Self::expr(c),
                    Some(Value::Element(e)) => Child::Node(Self::Element(e)),
                    Some(Value::Fragment(f)) => Child::Node(Self::Fragment(f)),
                };
                match &a.name {
                    Name::Identifier(id) => {
                        Attribute::Named(id.name.as_str().into(), id.span, value)
                    }
                    Name::NamespacedName(ns) => Attribute::Namespaced(
                        ns.namespace.name.as_str(),
                        ns.name.name.as_str(),
                        ns.span,
                        value,
                    ),
                }
            }
        })
    }
    fn children<const INCLUDE_SPREADS: bool>(
        self,
    ) -> impl DoubleEndedIterator<Item = Child<'a, Self>> {
        use oxc::JSXChild as C;
        let children = match self {
            Self::Element(e) => &e.children,
            Self::Fragment(f) => &f.children,
        };
        children.iter().map(|c| match c {
            C::Text(t) => Child::Text(t.value.as_str(), t.span),
            C::Element(e) => Child::Node(Self::Element(e)),
            C::Fragment(f) => Child::Node(Self::Fragment(f)),
            C::ExpressionContainer(c) => Self::expr(c),
            C::Spread(s) if INCLUDE_SPREADS => Child::Expr(OxcExpr(&s.expression)),
            C::Spread(_) => Child::Empty,
        })
    }
    fn fbt_symbol<'s>(
        builder: &ExprBuilder<'a, 's, Self::Expr>,
        name: &str,
        span: Span,
    ) -> Option<SymbolId> {
        builder.scope().find_binding_at_position(name, builder.component_scope(), span.start)
    }

    fn push_fbt_expression(self, expr: Self::Expr, pending: &mut Vec<Child<'a, Self>>) {
        use oxc::Expression as E;
        match expr.0 {
            E::JSXElement(el) => pending.push(Child::Node(Self::Element(el))),
            E::JSXFragment(f) => pending.push(Child::Node(Self::Fragment(f))),
            E::ParenthesizedExpression(p) => pending.push(Child::Expr(OxcExpr(&p.expression))),
            E::ConditionalExpression(c) => {
                pending.push(Child::Expr(OxcExpr(&c.alternate)));
                pending.push(Child::Expr(OxcExpr(&c.consequent)));
            }
            E::LogicalExpression(l) => {
                pending.push(Child::Expr(OxcExpr(&l.right)));
                pending.push(Child::Expr(OxcExpr(&l.left)));
            }
            E::CallExpression(c) => {
                pending.extend(
                    c.arguments.iter().rev().filter_map(|arg| {
                        arg.as_expression().map(|expr| Child::Expr(OxcExpr(expr)))
                    }),
                );
            }
            E::ArrowFunctionExpression(a) => {
                if let Some(e) = a.get_expression() {
                    pending.push(Child::Expr(OxcExpr(e)));
                } else if let Some(body) = a.get_function_body() {
                    for stmt in body.statements.iter().rev() {
                        match stmt {
                            oxc::Statement::ReturnStatement(s) => pending
                                .extend(s.argument.as_ref().map(|expr| Child::Expr(OxcExpr(expr)))),
                            oxc::Statement::ExpressionStatement(s) => {
                                pending.push(Child::Expr(OxcExpr(&s.expression)))
                            }
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
    }
}
