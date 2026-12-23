//! Lower borrowed literal children in source order, including computed keys
//! before their values. Only the final HIR collections live in the arena.
use super::*;

pub enum Element<E> {
    Hole,
    Value(E),
    Spread(E, Span),
}

pub fn array<'a, 's, E: Syntax<'a>>(
    builder: &mut ExprBuilder<'a, 's, E>,
    loc: Span,
    items: impl ExactSizeIterator<Item = Element<E>>,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let alloc = builder.environment().allocator;
    let mut elements = ArenaVec::with_capacity_in(items.len(), &alloc);
    for item in items {
        elements.push(match item {
            Element::Hole => ArrayElement::Hole,
            Element::Value(expr) => {
                ArrayElement::Place(lower_expression_to_temporary(builder, expr)?)
            }
            Element::Spread(expr, span) => ArrayElement::Spread(SpreadPattern {
                place: lower_expression_to_temporary(builder, expr)?,
                span: Some(span),
            }),
        });
    }
    Ok(InstructionValue::ArrayExpression { elements, span: Some(loc) })
}

pub enum Property<'a, E> {
    Value(ObjectPropertyKey<'a>, E),
    Spread(E, Span),
    // Method bodies and SWC shorthand identifiers have no expression node.
    Lowered(ObjectProperty<'a>),
}

pub fn object<'a, 's, E: Syntax<'a>, P>(
    builder: &mut ExprBuilder<'a, 's, E>,
    loc: Span,
    props: impl ExactSizeIterator<Item = P>,
    mut read: impl FnMut(
        &mut ExprBuilder<'a, 's, E>,
        P,
    ) -> Result<Option<Property<'a, E>>, OxcDiagnostic>,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let alloc = builder.environment().allocator;
    let mut properties = ArenaVec::with_capacity_in(props.len(), &alloc);
    for prop in props {
        let Some(item) = read(builder, prop)? else { continue };
        properties.push(match item {
            Property::Value(key, expr) => ObjectPropertyOrSpread::Property(ObjectProperty {
                key,
                property_type: ObjectPropertyType::Property,
                place: lower_expression_to_temporary(builder, expr)?,
            }),
            Property::Spread(expr, span) => ObjectPropertyOrSpread::Spread(SpreadPattern {
                place: lower_expression_to_temporary(builder, expr)?,
                span: Some(span),
            }),
            Property::Lowered(prop) => ObjectPropertyOrSpread::Property(prop),
        });
    }
    Ok(InstructionValue::ObjectExpression { properties, span: Some(loc) })
}

pub fn computed_key<'a, 's, E: Syntax<'a>>(
    builder: &mut ExprBuilder<'a, 's, E>,
    expr: E,
) -> Result<ObjectPropertyKey<'a>, OxcDiagnostic> {
    let name = lower_expression_to_temporary(builder, expr)?;
    Ok(ObjectPropertyKey::Computed { name, span: Some(expr.source_span()) })
}

pub fn numeric_key<'a>(
    builder: &HirBuilder<'a, '_, impl Scopes>,
    number: f64,
    span: Span,
) -> ObjectPropertyKey<'a> {
    ObjectPropertyKey::Identifier {
        name: format_ident!(builder.environment().allocator, "{}", number),
        span: Some(span),
    }
}

pub fn shorthand<'a, 's, E: Syntax<'a>>(
    builder: &mut ExprBuilder<'a, 's, E>,
    name: Ident<'a>,
    span: Span,
    reference: E::Reference,
) -> Result<Property<'a, E>, OxcDiagnostic> {
    // Unlike the TS implementation, retain the data-property semantics
    // of {__proto__} even when renaming prevents emitting a shorthand.
    // A non-computed __proto__: value would set the object's prototype.
    let key = if name == "__proto__" {
        let literal = InstructionValue::Primitive {
            value: PrimitiveValue::String("__proto__".into()),
            span: Some(span),
        };
        ObjectPropertyKey::Computed {
            name: lower_value_to_temporary(builder, literal)?,
            span: Some(span),
        }
    } else {
        ObjectPropertyKey::Identifier { name, span: Some(span) }
    };
    let symbol = builder.scope().resolve(reference);
    let value = read_identifier(builder, name, span, symbol)?;
    Ok(Property::Lowered(ObjectProperty {
        key,
        property_type: ObjectPropertyType::Property,
        place: lower_value_to_temporary(builder, value)?,
    }))
}

pub fn method<'a>(
    builder: &mut HirBuilder<'a, '_, impl Scopes>,
    key: ObjectPropertyKey<'a>,
    span: Span,
    lowered_func: LoweredFunction,
) -> Result<ObjectProperty<'a>, OxcDiagnostic> {
    let value = InstructionValue::ObjectMethod { span: Some(span), lowered_func };
    let place = lower_value_to_temporary(builder, value)?;
    Ok(ObjectProperty { key, property_type: ObjectPropertyType::Method, place })
}

/// Constructor calls use the same ordered argument and spread lowering as calls.
pub fn construct<'a, 's, E: Syntax<'a>>(
    builder: &mut ExprBuilder<'a, 's, E>,
    callee: E,
    args: E::Args,
    span: Span,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let callee = lower_expression_to_temporary(builder, callee)?;
    let args = lower_arguments::<E>(builder, args)?;
    Ok(InstructionValue::NewExpression { callee, args, span: Some(span) })
}

/// Evaluate the tag before substitutions. Both kinds of template preserve
/// raw text and the optional cooked value of every quasi.
pub fn template<'a, 's, E: Syntax<'a>>(
    builder: &mut ExprBuilder<'a, 's, E>,
    tag: Option<(E, Span)>,
    substitutions: impl ExactSizeIterator<Item = E>,
    quasis: impl Iterator<Item = TemplateQuasi<'a>>,
    loc: Span,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let tag = match tag {
        Some((tag, span)) => Some((lower_expression_to_temporary(builder, tag)?, span)),
        None => None,
    };
    let alloc = builder.environment().allocator;
    let mut subexprs = ArenaVec::with_capacity_in(substitutions.len(), &alloc);
    for expr in substitutions {
        subexprs.push(lower_expression_to_temporary(builder, expr)?);
    }
    let quasis = ArenaVec::from_iter_in(quasis, &alloc);
    let span = Some(loc);
    Ok(match tag {
        Some((tag, quasi_span)) => InstructionValue::TaggedTemplateExpression {
            tag,
            quasis,
            subexprs,
            quasi_span: Some(quasi_span),
            span,
        },
        None => InstructionValue::TemplateLiteral { quasis, subexprs, span },
    })
}
