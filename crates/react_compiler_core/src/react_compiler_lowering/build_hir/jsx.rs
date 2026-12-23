//! Borrow one JSX node at a time. Each adapter keeps its own child and
//! attribute slices and supplies the parser's original byte offsets.
use super::*;

pub trait Jsx<'a>: Copy {
    type Expr: Syntax<'a>;
    type Member: Copy;

    fn spans(self) -> Spans;
    /// Fragments have no tag.
    fn tag(self) -> Option<Tag<'a, Self>>;
    fn member(link: Self::Member) -> (Tag<'a, Self>, Ident<'a>, Span, Span);
    fn attributes(self) -> impl DoubleEndedIterator<Item = Attribute<'a, Self>>;
    /// The fbt validation pass ignores spread children. Normal lowering includes them.
    fn children<const INCLUDE_SPREADS: bool>(
        self,
    ) -> impl DoubleEndedIterator<Item = Child<'a, Self>>;

    /// Lowercase JSX tags have no ordinary reference ID.
    fn fbt_symbol<'s>(
        builder: &ExprBuilder<'a, 's, Self::Expr>,
        name: &str,
        span: Span,
    ) -> Option<SymbolId>;
    /// Append only the expression children visited by fbt validation, in reverse order.
    fn push_fbt_expression(self, expr: Self::Expr, pending: &mut Vec<Child<'a, Self>>);
}

pub struct Spans {
    pub node: Span,
    pub opening: Span,
    pub opening_name: Option<Span>,
    pub closing: Option<Span>,
    pub closing_name: Option<Span>,
}

pub enum Tag<'a, J: Jsx<'a>> {
    Builtin(Ident<'a>),
    Reference(Ident<'a>, Span, <J::Expr as Syntax<'a>>::Reference),
    Namespace(&'a str, &'a str, Span),
    Member(J::Member),
}

pub enum Attribute<'a, J: Jsx<'a>> {
    Spread(J::Expr, Span),
    Named(Ident<'a>, Span, Child<'a, J>),
    Namespaced(&'a str, &'a str, Span, Child<'a, J>),
    #[cfg(feature = "external_syntax")]
    Invalid,
}

pub enum Child<'a, J: Jsx<'a>> {
    Empty,
    True(Span),
    String(JSStr<'a>, Span),
    Text(&'a str, Span),
    Expr(J::Expr),
    Node(J),
}

pub fn lower_jsx<'a, 's, J: Jsx<'a>>(
    builder: &mut ExprBuilder<'a, 's, J::Expr>,
    node: J,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let loc = node.spans();
    let alloc = builder.environment().allocator;
    let span = Some(loc.node);
    let opening_span = Some(loc.opening);
    let closing_span = loc.closing;
    let Some(name) = node.tag() else {
        let children = lower_children(builder, node)?;
        return Ok(InstructionValue::JsxFragment { children, span, opening_span, closing_span });
    };
    let tag = match name {
        Tag::Builtin(name) => JsxTag::Builtin(BuiltinTag { name }),
        name => lower_tag(builder, name)?,
    };
    let attrs = node.attributes();
    let mut props = ArenaVec::with_capacity_in(attrs.size_hint().0, &alloc);
    for attr in attrs {
        let (name, name_span, value) = match attr {
            Attribute::Spread(expr, span) => {
                let argument = lower_expression_to_temporary(builder, expr)?;
                props.push(JsxAttribute::SpreadAttribute { argument, span: Some(span) });
                continue;
            }
            Attribute::Named(name, span, value) => (name, span, value),
            Attribute::Namespaced(ns, name, span, value) => {
                (format_ident!(alloc, "{}:{}", ns, name), span, value)
            }
            #[cfg(feature = "external_syntax")]
            Attribute::Invalid => return Err(OxcDiagnostic::error("Unsupported JSX attribute")),
        };
        if let Some(place) = lower_child(builder, value)? {
            props.push(JsxAttribute::Attribute { name, name_span: Some(name_span), place });
        }
    }
    let children = if let JsxTag::Builtin(b) = &tag
        && (b.name == "fbt" || b.name == "fbs")
    {
        validate_fbt(builder, node, b.name, loc.opening_name.unwrap())?;
        builder.fbt_depth += 1;
        let result = lower_children(builder, node);
        builder.fbt_depth -= 1;
        result?
    } else {
        lower_children(builder, node)?
    };
    Ok(InstructionValue::JsxExpression {
        tag,
        props,
        children: (!children.is_empty()).then_some(children),
        span,
        opening_span,
        opening_name_span: loc.opening_name,
        closing_span,
        closing_name_span: loc.closing_name,
    })
}

fn lower_children<'a, 's, J: Jsx<'a>>(
    builder: &mut ExprBuilder<'a, 's, J::Expr>,
    node: J,
) -> Result<ArenaVec<'a, Place>, OxcDiagnostic> {
    let alloc = builder.environment().allocator;
    let children = node.children::<true>();
    let mut places = ArenaVec::with_capacity_in(children.size_hint().0, &alloc);
    for child in children {
        if let Some(place) = lower_child(builder, child)? {
            places.push(place);
        }
    }
    Ok(places)
}

fn lower_child<'a, 's, J: Jsx<'a>>(
    builder: &mut ExprBuilder<'a, 's, J::Expr>,
    child: Child<'a, J>,
) -> Result<Option<Place>, OxcDiagnostic> {
    let alloc = builder.environment().allocator;
    let value = match child {
        Child::Empty => return Ok(None),
        Child::Expr(expr) => {
            return lower_expression_to_temporary(builder, expr).map(Some);
        }
        Child::Node(node) => lower_jsx(builder, node)?,
        Child::True(span) => {
            InstructionValue::Primitive { value: PrimitiveValue::Boolean(true), span: Some(span) }
        }
        Child::String(raw, span) => {
            let decoded = raw.as_str().map_or(raw, |s| decode_jsx_entities(s, alloc));
            InstructionValue::Primitive { value: PrimitiveValue::String(decoded), span: Some(span) }
        }
        Child::Text(raw, mut span) => {
            let decoded = decode_jsx_entities(raw, alloc);
            let (value, start) = if builder.fbt_depth > 0 {
                (decoded, 0)
            } else if let Some(trimmed) = trim_jsx_text(decoded, alloc) {
                trimmed
            } else {
                return Ok(None);
            };
            span.start += source_offset_for_decoded_jsx_text(raw, start) as u32;
            InstructionValue::JSXText { value, span: Some(span) }
        }
    };
    lower_value_to_temporary(builder, value).map(Some)
}

fn lower_tag<'a, 's, J: Jsx<'a>>(
    builder: &mut ExprBuilder<'a, 's, J::Expr>,
    mut tag: Tag<'a, J>,
) -> Result<JsxTag<'a>, OxcDiagnostic> {
    // Walk dotted tags iteratively. The root load uses the innermost member
    // span while the underlying identifier retains its own source location.
    let mut chain = smallvec::SmallVec::<[(_, _, _); 2]>::new();
    let mut object = loop {
        match tag {
            Tag::Builtin(name) => return Ok(JsxTag::Builtin(BuiltinTag { name })),
            Tag::Member(link) => {
                let (parent, name, property_span, span) = J::member(link);
                chain.push((name, property_span, span));
                tag = parent;
            }
            Tag::Namespace(ns, name, span) => {
                if ns.contains(':') || name.contains(':') {
                    builder.record_error(diagnostics::invalid_jsx_namespace(
                        ns,
                        name,
                        Some(span),
                    ))?;
                }
                let value =
                    JSStr::from_str_in(&format!("{ns}:{name}"), &builder.environment().allocator);
                break lower_value_to_temporary(
                    builder,
                    InstructionValue::Primitive {
                        value: PrimitiveValue::String(value),
                        span: Some(span),
                    },
                )?;
            }
            Tag::Reference(name, span, reference) => {
                let symbol = builder.scope().resolve(reference);
                let place = lower_identifier(builder, name, span, symbol)?;
                let span = Some(chain.last().map_or(span, |link| link.2));
                let value = if builder.is_context_identifier(symbol) {
                    InstructionValue::LoadContext {
                        place,
                        span,
                        is_compound_assignment_result: false,
                    }
                } else {
                    InstructionValue::LoadLocal { place, span }
                };
                break lower_value_to_temporary(builder, value)?;
            }
        }
    };
    for (name, property_span, span) in chain.into_iter().rev() {
        object = lower_value_to_temporary(
            builder,
            InstructionValue::PropertyLoad {
                object,
                property: PropertyLiteral::String(name),
                computed: false,
                property_span: Some(property_span),
                span: Some(span),
            },
        )?;
    }
    Ok(JsxTag::Place(object))
}

/// Only fbt/fbs tags need a prepass. Visit children before attributes, in
/// source order, so duplicate labels retain the native compiler's ordering.
#[cold]
fn validate_fbt<'a, 's, J: Jsx<'a>>(
    builder: &mut ExprBuilder<'a, 's, J::Expr>,
    root: J,
    tag: Ident<'a>,
    span: Span,
) -> Result<(), OxcDiagnostic> {
    let name = tag.as_str();
    if let Some(id) = J::fbt_symbol(builder, name, span)
        && builder.scope().symbol_scope(id) != builder.scope().program_scope()
    {
        // Resolving local fbt emits the earlier reserved-name diagnostic and
        // caches the binding for forward references. fbs uses the invariant.
        builder.resolve_binding_with_span(tag, id, Some(span))?;
        if name != "fbt" {
            return Err(diagnostics::local_fbt_tag(name, Some(span)));
        }
    }

    let mut groups = [("enum", Vec::new()), ("plural", Vec::new()), ("pronoun", Vec::new())];
    let relevant = |child: &Child<'a, J>| matches!(child, Child::Node(_) | Child::Expr(_));
    let mut pending: Vec<_> = root.children::<false>().rev().filter(relevant).collect();
    while let Some(child) = pending.pop() {
        match child {
            Child::Node(node) => {
                if let Some(Tag::Namespace(ns, key, loc)) = node.tag()
                    && ns == name
                    && let Some((_, spans)) = groups.iter_mut().find(|(k, _)| *k == key)
                {
                    spans.push(loc);
                }
                for attr in node.attributes().rev() {
                    if let Attribute::Named(_, _, value) | Attribute::Namespaced(_, _, _, value) =
                        attr
                    {
                        match value {
                            Child::Expr(_) => pending.push(value),
                            Child::Node(el) if el.tag().is_some() => pending.push(value),
                            _ => {}
                        }
                    }
                }
                pending.extend(node.children::<false>().rev().filter(relevant));
            }
            Child::Expr(e) => root.push_fbt_expression(e, &mut pending),
            _ => {}
        }
    }
    for (key, spans) in groups {
        if spans.len() > 1 {
            builder.record_diagnostic(diagnostics::duplicate_fbt_tags(name, key, spans));
        }
    }
    Ok(())
}
