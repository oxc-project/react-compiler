//! Read SWC property names directly. Computed string keys retain the literal
//! token's span, without the brackets. A computed __proto__ must stay computed.
use super::syntax::{Expression, span};
use oxc_diagnostics::OxcDiagnostic;
use react_compiler_core::diagnostics::frontend_invariant;
use react_compiler_core::frontend::{
    ExprBuilder, InstructionValue, ObjectPropertyKey as Key,
    aggregates::{self, Element, Property},
    lower_body, lower_method, syntax_diagnostics as diag,
};
use swc_ecma_ast as swc;

pub fn key<'a>(
    builder: &mut ExprBuilder<'a, '_, Expression<'a>>,
    key: &'a swc::PropName,
    base: u32,
) -> Result<Key<'a>, OxcDiagnostic> {
    use swc::PropName as K;
    let mut string = |s: &'a swc::Str| {
        let Some(name) = s.value.as_str() else {
            let diagnostic = diag::invalid_key(Some(span(s, base)));
            builder.record_error(diagnostic.clone())?;
            return Err(diagnostic);
        };
        Ok(Key::String { name: name.into(), span: Some(span(s, base)) })
    };
    match key {
        K::Ident(id) => {
            Ok(Key::Identifier { name: id.sym.as_ref().into(), span: Some(span(id, base)) })
        }
        K::Str(s) => string(s),
        K::Num(n) => Ok(aggregates::numeric_key(builder, n.value, span(n, base))),
        K::Computed(k) => {
            if let swc::Expr::Lit(swc::Lit::Str(s)) = &*k.expr
                && s.value != "__proto__"
            {
                return string(s);
            }
            aggregates::computed_key(builder, Expression::Node(&k.expr, base))
        }
        K::BigInt(n) => Ok(Key::String {
            name: oxc_str::Ident::from_str_in(
                &n.value.to_string(),
                &builder.environment().allocator,
            ),
            span: Some(span(n, base)),
        }),
    }
}

pub fn object<'a>(
    builder: &mut ExprBuilder<'a, '_, Expression<'a>>,
    obj: &'a swc::ObjectLit,
    base: u32,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    use swc::{Prop, PropOrSpread};
    aggregates::object(builder, span(obj, base), obj.props.iter(), |builder, prop| {
        Ok(Some(match prop {
            PropOrSpread::Spread(s) => {
                Property::Spread(Expression::Node(&s.expr, base), span(s, base))
            }
            PropOrSpread::Prop(p) => match &**p {
                Prop::Shorthand(id) => aggregates::shorthand::<Expression>(
                    builder,
                    id.sym.as_ref().into(),
                    span(id, base),
                    id,
                )?,
                Prop::KeyValue(p) => {
                    Property::Value(key(builder, &p.key, base)?, Expression::Node(&p.value, base))
                }
                Prop::Method(m) => {
                    let key = key(builder, &m.key, base)?;
                    let mut f =
                        super::functions::regular(builder.scope(), &m.function, None, base)?;
                    f.span = span(m, base);
                    lower_method::<Expression>(builder, key, f.scope, f.span, |nested| {
                        lower_body(nested, f)
                    })?
                }
                Prop::Getter(_) | Prop::Setter(_) => {
                    let kind = if matches!(&**p, Prop::Getter(_)) { "get" } else { "set" };
                    let loc = span(&**p, base);
                    builder.record_error(diag::unsupported_object_method(
                        kind,
                        oxc_span::Span::new(loc.start, loc.start + 3),
                    ))?;
                    return Ok(None);
                }
                Prop::Assign(_) => {
                    return Err(frontend_invariant("Invalid object initializer"));
                }
            },
        }))
    })
}

pub fn array<'a>(
    builder: &mut ExprBuilder<'a, '_, Expression<'a>>,
    array: &'a swc::ArrayLit,
    base: u32,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    aggregates::array(
        builder,
        span(array, base),
        array.elems.iter().map(|elem| {
            let Some(item) = elem else { return Element::Hole };
            let value = Expression::Node(&item.expr, base);
            if item.spread.is_some() {
                Element::Spread(value, span(item, base))
            } else {
                Element::Value(value)
            }
        }),
    )
}
