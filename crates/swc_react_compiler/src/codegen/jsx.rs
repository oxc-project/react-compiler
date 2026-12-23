use super::*;

fn container(expr: Box<Expr>) -> js::JSXExprContainer {
    js::JSXExprContainer { span: SP, expr: js::JSXExpr::Expr(expr) }
}

fn namespace(name: &str) -> Option<js::JSXNamespacedName> {
    name.split_once(':').map(|(ns, name)| js::JSXNamespacedName {
        span: SP,
        ns: ns.into(),
        name: name.into(),
    })
}

fn tag(expr: Expr) -> Result<js::JSXElementName> {
    use js::JSXElementName as Name;
    Ok(match expr {
        Expr::Ident(i) => Name::Ident(i),
        Expr::Member(js::MemberExpr { obj, prop: js::MemberProp::Ident(prop), .. }) => {
            let obj = match tag(*obj)? {
                Name::Ident(i) => js::JSXObject::Ident(i),
                Name::JSXMemberExpr(m) => js::JSXObject::JSXMemberExpr(Box::new(m)),
                _ => return Err(unsupported("JSX member namespace")),
            };
            Name::JSXMemberExpr(js::JSXMemberExpr { span: SP, obj, prop })
        }
        _ => return Err(unsupported("JSX tag")),
    })
}

impl Backend<'_, '_> {
    pub(super) fn children(&mut self, children: &[Place]) -> Result<Vec<js::JSXElementChild>> {
        use js::JSXElementChild as Child;
        children
            .iter()
            .map(|p| {
                let decl = self.env.identifiers[p.identifier].declaration_id;
                if let Some(Some(Temp::Text(raw))) = self.state.temp.get(&decl)
                    && !raw.contains(['<', '>', '&', '{', '}'])
                {
                    return Ok(Child::JSXText(js::JSXText {
                        span: SP,
                        value: raw.clone().into(),
                        raw: raw.clone(),
                    }));
                }
                Ok(match *self.place(p)? {
                    Expr::JSXElement(e) => Child::JSXElement(e),
                    Expr::JSXFragment(f) => Child::JSXFragment(f),
                    expr => Child::JSXExprContainer(container(Box::new(expr))),
                })
            })
            .collect()
    }

    pub(super) fn jsx(
        &mut self,
        element: &JsxTag<'_>,
        props: &[JsxAttribute<'_>],
        children: Option<&[Place]>,
    ) -> Result<Box<Expr>> {
        let name = match element {
            JsxTag::Place(p) => {
                let mut name = tag(*self.place(p)?)?;
                // After inlining, SWC resolves a lowercase standalone JSX
                // name as an intrinsic. Member expression bases stay lexical.
                if let js::JSXElementName::Ident(i) = &mut name
                    && i.sym.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                {
                    i.ctxt = self.bindings.unresolved;
                }
                name
            }
            JsxTag::Builtin(t) => {
                if matches!(t.name.as_str(), "fbt" | "fbs") {
                    return Err(unsupported("FBT"));
                }
                namespace(&t.name).map_or_else(
                    || js::JSXElementName::Ident(id(&t.name, self.bindings.unresolved)),
                    js::JSXElementName::JSXNamespacedName,
                )
            }
        };
        let mut attrs = Vec::with_capacity(props.len());
        for attr in props {
            attrs.push(match attr {
                JsxAttribute::SpreadAttribute { argument, .. } => {
                    js::JSXAttrOrSpread::SpreadElement(js::SpreadElement {
                        dot3_token: SP,
                        expr: self.place(argument)?,
                    })
                }
                JsxAttribute::Attribute { name, place, .. } => {
                    let name = namespace(name).map_or_else(
                        || js::JSXAttrName::Ident(name.as_str().into()),
                        js::JSXAttrName::JSXNamespacedName,
                    );
                    let value = Some(match *self.place(place)? {
                        Expr::Lit(js::Lit::Str(s))
                            if s.value
                                .as_str()
                                .is_some_and(|v| !v.contains(['"', '\\', '&', '\n', '\r'])) =>
                        {
                            js::JSXAttrValue::Str(s)
                        }
                        expr => js::JSXAttrValue::JSXExprContainer(container(Box::new(expr))),
                    });
                    js::JSXAttrOrSpread::JSXAttr(js::JSXAttr { span: SP, name, value })
                }
            });
        }
        let closing = children.map(|_| js::JSXClosingElement { span: SP, name: name.clone() });
        let opening = js::JSXOpeningElement {
            span: SP,
            name,
            attrs,
            self_closing: children.is_none(),
            type_args: None,
        };
        let children = self.children(children.unwrap_or_default())?;
        Ok(Box::new(Expr::JSXElement(Box::new(js::JSXElement {
            span: SP,
            opening,
            children,
            closing,
        }))))
    }
}
