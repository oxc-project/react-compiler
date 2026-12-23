use super::*;
pub(super) use react_compiler_core::react_compiler_lowering::build_hir::patterns::*;

#[derive(Clone, Copy)]
#[repr(transparent)]
pub(super) struct OxcPattern<'b, 'a>(pub &'b oxc::BindingPattern<'a>);

impl<'b, 'a: 'b> Target<'a> for OxcPattern<'b, 'a> {
    type Expr = OxcExpr<'b, 'a>;
    fn loc(self) -> Span {
        self.0.span()
    }
    fn identifier<'s>(self, builder: &ExprBuilder<'a, 's, Self::Expr>) -> Option<Name<'a>> {
        let oxc::BindingPattern::BindingIdentifier(id) = self.0 else { return None };
        Some(Name {
            name: id.name,
            span: id.span,
            symbol: builder.scope().resolve_binding_identifier(id),
        })
    }

    fn lower<'s>(
        self,
        builder: &mut ExprBuilder<'a, 's, Self::Expr>,
        assignment: Assignment,
    ) -> Result<Option<Place>, OxcDiagnostic> {
        use oxc::BindingPattern as B;
        match self.0 {
            B::BindingIdentifier(_) => assignment.name(builder, self.identifier(builder).unwrap()),
            B::AssignmentPattern(p) => {
                assignment.default_value(builder, p.span, Self(&p.left), |b| {
                    lower_reorderable_expression(b, &p.right)
                })
            }
            B::ArrayPattern(p) => assignment.array(
                builder,
                p.span,
                p.elements
                    .iter()
                    .map(|e| e.as_binding_pattern().map_or(Item::Hole, |p| Item::Value(Self(p))))
                    .chain(p.rest.iter().map(|r| Item::Rest(Self(&r.argument), r.span))),
            ),
            B::ObjectPattern(p) => assignment.object(
                builder,
                p.span,
                p.properties.iter().map(Entry::Property).chain(p.rest.as_deref().map(Entry::Rest)),
                oxc_field,
            ),
        }
    }
}

enum Entry<'b, 'a> {
    Property(&'b oxc::BindingProperty<'a>),
    Rest(&'b oxc::BindingRestElement<'a>),
}

fn oxc_field<'b, 'a>(
    builder: &mut HirBuilder<'a, '_>,
    field: Entry<'b, 'a>,
) -> Result<Option<Field<'a, OxcPattern<'b, 'a>>>, OxcDiagnostic> {
    use oxc::BindingPattern as B;
    match field {
        Entry::Property(prop) => {
            if prop.key.is_computed() && !is_static_property_key(&prop.key) {
                builder.record_error(
                    diagnostics::todo_build_hir_lower_assignment_handle_computed_properties_object_pattern(prop.span),
                )?;
                return Ok(None);
            }
            Ok(lower_object_property_key(builder, &prop.key)?
                .map(|key| Field::Value(key, OxcPattern(&prop.value))))
        }
        Entry::Rest(rest) => {
            let kind = match &rest.argument {
                B::BindingIdentifier(_) => {
                    return Ok(Some(Field::Rest(OxcPattern(&rest.argument), rest.span)));
                }
                B::ObjectPattern(_) => "ObjectPattern",
                B::ArrayPattern(_) => "ArrayPattern",
                B::AssignmentPattern(_) => "AssignmentPattern",
            };
            builder.record_error(diagnostics::unsupported_object_pattern_rest(kind, rest.span))?;
            Ok(None)
        }
    }
}
