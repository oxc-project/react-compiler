//! Destructuring uses one HIR pattern per level. Nested patterns, defaults,
//! and captured writes need temporaries followed by stores in source order.
use super::*;

// Most patterns bind names directly or need one extra store for a default.
type Followups<P> = smallvec::SmallVec<[(Place, P); 1]>;

pub struct Name<'a> {
    pub name: Ident<'a>,
    pub span: Span,
    pub symbol: Option<SymbolId>,
}

pub trait Target<'a>: Copy {
    type Expr: Syntax<'a>;
    fn loc(self) -> Span;
    fn identifier<'s>(self, builder: &ExprBuilder<'a, 's, Self::Expr>) -> Option<Name<'a>>;
    fn lower<'s>(
        self,
        builder: &mut ExprBuilder<'a, 's, Self::Expr>,
        assignment: Assignment,
    ) -> Result<Option<Place>, OxcDiagnostic>;
}

pub enum Item<P> {
    Hole,
    Value(P),
    Rest(P, Span),
}

pub enum Field<'a, P> {
    Value(ObjectPropertyKey<'a>, P),
    Rest(P, Span),
}

#[derive(Clone, Copy)]
pub struct Assignment {
    pub span: Span,
    pub kind: InstructionKind,
    pub value: Place,
    pub style: AssignmentStyle,
}

impl Assignment {
    pub fn name<'a>(
        self,
        builder: &mut HirBuilder<'a, '_, impl Scopes>,
        id: Name<'a>,
    ) -> Result<Option<Place>, OxcDiagnostic> {
        let Self { span, kind, value, .. } = self;
        let target =
            lower_identifier_for_assignment(builder, span, id.span, kind, id.name, id.symbol)?;
        let store = match target {
            None => return Ok(None),
            Some(IdentifierForAssignment::Global { name }) => {
                InstructionValue::StoreGlobal { symbol: id.symbol, name, value, span: Some(span) }
            }
            Some(IdentifierForAssignment::Place(place)) => {
                let lvalue = LValue { place, kind };
                if builder.is_context_identifier(id.symbol) {
                    if kind == InstructionKind::Const
                        && !id
                            .symbol
                            .is_some_and(|s| builder.environment().is_hoisted_identifier(s))
                    {
                        builder.record_error(
                            diagnostics::syntax_expected_const_declaration_not_reassigned(span),
                        )?;
                    }
                    InstructionValue::StoreContext { lvalue, value, span: Some(span) }
                } else {
                    InstructionValue::StoreLocal { lvalue, value, span: Some(span) }
                }
            }
        };
        lower_value_to_temporary(builder, store).map(Some)
    }

    fn slot<'a, 's, P: Target<'a>, const OBJECT: bool>(
        self,
        builder: &mut ExprBuilder<'a, 's, P::Expr>,
        path: P,
        rest: Option<Span>,
        followups: &mut Followups<P>,
    ) -> Result<Option<Place>, OxcDiagnostic> {
        let span = rest.unwrap_or_else(|| path.loc());
        if let Some(id) = path.identifier(builder)
            && (self.style == AssignmentStyle::Assignment
                || !builder.is_context_identifier(id.symbol))
        {
            match lower_identifier_for_assignment(
                builder, span, id.span, self.kind, id.name, id.symbol,
            )? {
                Some(IdentifierForAssignment::Place(place)) => return Ok(Some(place)),
                None => return Ok(None),
                Some(IdentifierForAssignment::Global { .. }) if OBJECT => {
                    let error = if rest.is_some() {
                        diagnostics::todo_expected_reassignment_globals_enable_force_temporaries_2(
                            span,
                        )
                    } else {
                        diagnostics::todo_expected_reassignment_globals_enable_force_temporaries(
                            span,
                        )
                    };
                    builder.record_error(error)?;
                    return Ok(None);
                }
                Some(IdentifierForAssignment::Global { .. }) => {}
            }
        }
        let temp = build_temporary_place(builder, Some(span));
        promote_temporary(builder, temp.identifier);
        followups.push((temp, path));
        Ok(Some(temp))
    }

    pub fn array<'a, 's, P: Target<'a>>(
        self,
        builder: &mut ExprBuilder<'a, 's, P::Expr>,
        span: Span,
        elements: impl Iterator<Item = Item<P>>,
    ) -> Result<Option<Place>, OxcDiagnostic> {
        let alloc = builder.environment().allocator;
        let mut items = ArenaVec::with_capacity_in(elements.size_hint().0, &alloc);
        let mut followups = Followups::new();
        for element in elements {
            items.push(match element {
                Item::Hole => ArrayPatternElement::Hole,
                Item::Value(p) => self
                    .slot::<_, false>(builder, p, None, &mut followups)?
                    .map_or(ArrayPatternElement::Hole, ArrayPatternElement::Place),
                Item::Rest(p, loc) => {
                    let Some(place) =
                        self.slot::<_, false>(builder, p, Some(loc), &mut followups)?
                    else {
                        continue;
                    };
                    ArrayPatternElement::Spread(SpreadPattern { place, span: Some(loc) })
                }
            });
        }
        self.finish(builder, Pattern::Array(ArrayPattern { items, span: Some(span) }), followups)
    }

    pub fn object<'a, 's, P: Target<'a>, F>(
        self,
        builder: &mut ExprBuilder<'a, 's, P::Expr>,
        span: Span,
        fields: impl Iterator<Item = F>,
        mut read: impl FnMut(
            &mut ExprBuilder<'a, 's, P::Expr>,
            F,
        ) -> Result<Option<Field<'a, P>>, OxcDiagnostic>,
    ) -> Result<Option<Place>, OxcDiagnostic> {
        let alloc = builder.environment().allocator;
        let mut properties = ArenaVec::with_capacity_in(fields.size_hint().0, &alloc);
        let mut followups = Followups::new();
        for field in fields {
            let Some(field) = read(builder, field)? else { continue };
            properties.push(match field {
                Field::Value(key, path) => {
                    let Some(place) = self.slot::<_, true>(builder, path, None, &mut followups)?
                    else {
                        continue;
                    };
                    ObjectPropertyOrSpread::Property(ObjectProperty {
                        key,
                        property_type: ObjectPropertyType::Property,
                        place,
                    })
                }
                Field::Rest(path, loc) => {
                    let Some(place) =
                        self.slot::<_, true>(builder, path, Some(loc), &mut followups)?
                    else {
                        continue;
                    };
                    ObjectPropertyOrSpread::Spread(SpreadPattern { place, span: Some(loc) })
                }
            });
        }
        self.finish(
            builder,
            Pattern::Object(ObjectPattern { properties, span: Some(span) }),
            followups,
        )
    }

    fn finish<'a, 's, P: Target<'a>>(
        self,
        builder: &mut ExprBuilder<'a, 's, P::Expr>,
        pattern: Pattern<'a>,
        followups: Followups<P>,
    ) -> Result<Option<Place>, OxcDiagnostic> {
        let temporary = lower_value_to_temporary(
            builder,
            InstructionValue::Destructure {
                lvalue: LValuePattern { pattern, kind: self.kind },
                value: self.value,
                span: Some(self.span),
            },
        )?;
        for (value, path) in followups {
            path.lower(builder, Self { value, span: path.loc(), ..self })?;
        }
        Ok(Some(temporary))
    }

    pub fn default_value<'a, 's, P: Target<'a>>(
        self,
        builder: &mut ExprBuilder<'a, 's, P::Expr>,
        span: Span,
        left: P,
        default: impl FnOnce(&mut ExprBuilder<'a, 's, P::Expr>) -> Result<Place, OxcDiagnostic>,
    ) -> Result<Option<Place>, OxcDiagnostic> {
        let value = lower_default_to_temp(builder, span, default, self.value)?;
        left.lower(builder, Self { value, span, ..self })
    }
}
