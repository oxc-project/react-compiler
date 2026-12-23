use super::*;

fn container(expr: Box<Expr>) -> js::JSXExprContainer {
    js::JSXExprContainer { span: SP, expr: js::JSXExpr::Expr(expr) }
}

// JSX strings use entities instead of JS escapes. Re-encode ampersands
// that would otherwise introduce a second entity during reparsing.
fn attribute_string(mut literal: js::Str, fbt: bool) -> js::JSXAttrValue {
    if let Some(s) = literal.value.as_str()
        && (fbt || (s.bytes().all(|b| (32..127).contains(&b)) && !s.contains(['"', '\\'])))
    {
        if s.contains(['"', '\\', '&', '\n', '\r']) {
            let quote = if s.contains('"') && !s.contains('\'') { '\'' } else { '"' };
            let mut raw = String::with_capacity(s.len() + 2);
            raw.push(quote);
            for (index, part) in s.split('&').enumerate() {
                if index != 0 {
                    let entity = part.split_once(';').is_some_and(|(name, _)| {
                        oxc_syntax::xml_entities::decode_entity(name).is_some()
                    });
                    raw.push_str(if entity { "&amp;" } else { "&" });
                }
                for ch in part.chars() {
                    if ch == quote {
                        raw.push_str("&quot;");
                    } else {
                        raw.push(ch);
                    }
                }
            }
            raw.push(quote);
            literal.raw = Some(raw.into());
        }
        return js::JSXAttrValue::Str(literal);
    }
    js::JSXAttrValue::JSXExprContainer(container(Box::new(Expr::Lit(js::Lit::Str(literal)))))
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
        Expr::Lit(js::Lit::Str(s)) => Name::JSXNamespacedName(
            s.value.as_str().and_then(namespace).ok_or_else(|| unsupported("JSX namespace"))?,
        ),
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
            JsxTag::Builtin(t) => namespace(&t.name).map_or_else(
                || js::JSXElementName::Ident(id(&t.name, self.bindings.unresolved)),
                js::JSXElementName::JSXNamespacedName,
            ),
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
                JsxAttribute::Attribute { name, place, name_span } => {
                    let name = namespace(name).map_or_else(
                        || {
                            js::JSXAttrName::Ident(js::IdentName::new(
                                name.as_str().into(),
                                self.bindings.span(*name_span),
                            ))
                        },
                        js::JSXAttrName::JSXNamespacedName,
                    );
                    let value = Some(match *self.place(place)? {
                        Expr::Lit(js::Lit::Str(s)) => {
                            attribute_string(s, self.bindings.fbt.contains(&place.identifier))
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
