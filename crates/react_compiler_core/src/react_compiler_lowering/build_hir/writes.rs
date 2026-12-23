//! Member writes evaluate the receiver and key before the RHS. Updates
//! and compound assignments also read through the same reference.
use super::*;
use patterns::Name;

/// Lower an operand that a read-modify-write such as `obj[key()] += v` uses
/// twice, once for the load and once for the store. Codegen inlines
/// temporaries at each use, so anything but a plain identifier or literal is
/// first bound to a constant and evaluated once.
///
/// `capture_identifiers` snapshots identifier operands too. Logical assignment
/// needs that: the reference (base + key) is fixed before `GetValue`, and
/// codegen re-reads an unbound identifier at each use.
pub fn lower_reused_operand<'a, 's, E: Syntax<'a>>(
    builder: &mut ExprBuilder<'a, 's, E>,
    expr: E,
    capture_identifiers: bool,
) -> Result<Place, OxcDiagnostic> {
    let value = lower_expression_to_temporary(builder, expr)?;
    if expr.can_reuse(capture_identifiers) {
        return Ok(value);
    }
    let span = Some(expr.source_span());
    let binding = bind_temporary(builder, InstructionKind::Const, value, span)?;
    lower_value_to_temporary(builder, InstructionValue::LoadLocal { place: binding, span })
}

struct Reference<'a> {
    object: Place,
    property: MemberProperty<'a>,
    computed: bool,
    property_span: Option<Span>,
    span: Option<Span>,
}

impl<'a> Reference<'a> {
    fn store(self, value: Place) -> InstructionValue<'a> {
        let Self { object, property, computed, property_span, span } = self;
        match property {
            MemberProperty::Literal(property) => InstructionValue::PropertyStore {
                object,
                property,
                computed,
                property_span,
                value,
                span,
            },
            MemberProperty::Computed(property) => {
                InstructionValue::ComputedStore { object, property, value, span }
            }
        }
    }
}

fn read<'a, 's, M: Member<'a>>(
    builder: &mut ExprBuilder<'a, 's, M::Expr>,
    member: M,
    capture_identifiers: bool,
) -> Result<(Reference<'a>, Place), OxcDiagnostic> {
    let span = Some(member.member_span());
    let object = if matches!(member.key(), Key::Private(_)) {
        lower_expression_to_temporary(builder, member.object())?
    } else {
        lower_reused_operand(builder, member.object(), capture_identifiers)?
    };
    let LoweredMemberExpression { object, property, computed, property_span, value } =
        lower_member_key(builder, member, object, Some(capture_identifiers))?;
    let reference = Reference { object, property, computed, property_span, span };
    Ok((reference, lower_value_to_temporary(builder, value)?))
}

fn prepare<'a, 's, M: Member<'a>>(
    builder: &mut ExprBuilder<'a, 's, M::Expr>,
    member: M,
    span: Span,
    destructuring: bool,
) -> Result<Option<Reference<'a>>, OxcDiagnostic> {
    let object = lower_expression_to_temporary(builder, member.object())?;
    let (property, computed, property_span) = match member.key() {
        Key::Static(name, loc) => {
            (MemberProperty::Literal(PropertyLiteral::String(name)), false, Some(loc))
        }
        Key::Computed(key) => match key.view() {
            View::Number(n, loc) => (
                MemberProperty::Literal(PropertyLiteral::Number(FloatValue::new(n))),
                true,
                Some(loc),
            ),
            _ => {
                (MemberProperty::Computed(lower_expression_to_temporary(builder, key)?), true, None)
            }
        },
        Key::Private(loc) if destructuring => {
            builder.record_error(diagnostics::todo_build_hir_lower_assignment_handle_private_name_properties_member_expression(loc))?;
            return Ok(None);
        }
        Key::Private(loc) => {
            (MemberProperty::Computed(lower_private_name_to_temporary(builder, loc)?), true, None)
        }
    };
    Ok(Some(Reference { object, property, computed, property_span, span: Some(span) }))
}

pub fn target<'a, 's, M: Member<'a>>(
    builder: &mut ExprBuilder<'a, 's, M::Expr>,
    span: Span,
    kind: InstructionKind,
    member: M,
    value: Place,
) -> Result<Option<Place>, OxcDiagnostic> {
    if kind != InstructionKind::Reassign {
        builder.record_error(
            diagnostics::invariant_member_expression_may_only_appear_assignment_expression(span),
        )?;
        return Ok(None);
    }
    let store = match prepare(builder, member, span, true)? {
        Some(reference) => reference.store(value),
        None => InstructionValue::Primitive { value: PrimitiveValue::Undefined, span: Some(span) },
    };
    lower_value_to_temporary(builder, store).map(Some)
}

#[cfg(feature = "external_syntax")]
impl patterns::Assignment {
    pub fn member<'a, 's, M: Member<'a>>(
        self,
        builder: &mut ExprBuilder<'a, 's, M::Expr>,
        member: M,
    ) -> Result<Option<Place>, OxcDiagnostic> {
        target(builder, self.span, self.kind, member, self.value)
    }
}

pub fn assign<'a, 's, M: Member<'a>>(
    builder: &mut ExprBuilder<'a, 's, M::Expr>,
    member: M,
    right: M::Expr,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let reference =
        prepare(builder, member, member.member_span(), false)?.expect("plain assignment");
    let value = lower_expression_to_temporary(builder, right)?;
    let place = lower_value_to_temporary(builder, reference.store(value))?;
    Ok(InstructionValue::LoadLocal { place, span: place.span })
}

pub fn compound<'a, 's, M: Member<'a>>(
    builder: &mut ExprBuilder<'a, 's, M::Expr>,
    member: M,
    operator: BinaryOperator,
    right: M::Expr,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let (reference, left) = read(builder, member, false)?;
    let right = lower_expression_to_temporary(builder, right)?;
    let result = lower_value_to_temporary(
        builder,
        InstructionValue::BinaryExpression { operator, left, right, span: reference.span },
    )?;
    Ok(reference.store(result))
}

pub fn update<'a, 's, M: Member<'a>>(
    builder: &mut ExprBuilder<'a, 's, M::Expr>,
    member: M,
    operation: oxc_syntax::operator::UpdateOperator,
    prefix: bool,
    loc: Span,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let span = Some(loc);
    let (reference, previous) = read(builder, member, false)?;
    let member_span = reference.span;
    // `++` and `--` convert the operand with ToNumeric and add a one
    // of the same type, which `previous + 1` does not do for strings
    // and BigInts. Update a local copy instead and store it back.
    let local = bind_temporary(builder, InstructionKind::Let, previous, member_span)?;

    let update_value = lower_value_to_temporary(
        builder,
        if prefix {
            InstructionValue::PrefixUpdateLocal { lvalue: local, operation, value: local, span }
        } else {
            InstructionValue::PostfixUpdateLocal { lvalue: local, operation, value: local, span }
        },
    )?;
    let result = bind_temporary(builder, InstructionKind::Const, update_value, span)?;
    let updated = lower_value_to_temporary(
        builder,
        InstructionValue::LoadLocal { place: local, span: member_span },
    )?;
    lower_value_to_temporary(builder, reference.store(updated))?;
    Ok(InstructionValue::LoadLocal { place: result, span: result.span })
}

pub enum Target<'a, M> {
    Identifier(Name<'a>),
    Member(M),
}

enum LogicalAssignmentTarget<'a> {
    Identifier(Name<'a>),
    /// `const` binding. The conditional store is not emitted: lowering it as
    /// a reassignment reports a false Syntax error when the store is dead,
    /// and emitting the store rewrites `const` to `let`, which swallows the
    /// runtime TypeError when the store is taken.
    ConstIdentifier,
    Member(Reference<'a>),
}

/// Lower `a ??= b` as `a ?? (a = b)`, and likewise `&&=` and `||=`, with the
/// value blocks of `LogicalExpression` lowering so that the right side and the
/// store only evaluate when the assignment is taken. The target, including the
/// object and computed key of a member target, is evaluated once before the
/// logical terminal. Identifier receivers and computed keys are snapshotted
/// so the store keeps the reference created before the property load.
///
/// Unlike the TS implementation, which reports logical assignment as a Todo
/// and skips the function, this compiles it: the desugaring has the same
/// evaluation order and short-circuiting as the original expression.
/// `ref.current ??=` is still treated as lazy initialization by
/// `validate_no_ref_access_in_render` (the same allowance as
/// `if (ref.current == null)`), not as a render-time ref access.
pub fn logical<'a, 's, E: Syntax<'a>>(
    builder: &mut ExprBuilder<'a, 's, E>,
    target: Option<Target<'a, E::Member>>,
    left_span: Span,
    operator: oxc_syntax::operator::LogicalOperator,
    right: E,
    loc: Span,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let span = Some(loc);
    let left_span = Some(left_span);
    let (target, previous_value) = match target {
        Some(Target::Identifier(ident)) => {
            let ident_span = Some(ident.span);
            let symbol = ident.symbol;
            let place = lower_identifier(builder, ident.name, ident.span, symbol)?;
            let value = if builder.is_context_identifier(symbol) {
                InstructionValue::LoadContext {
                    place,
                    span: ident_span,
                    is_compound_assignment_result: false,
                }
            } else {
                InstructionValue::LoadLocal { place, span: ident_span }
            };
            let previous_value = lower_value_to_temporary(builder, value)?;
            // A const target's store is conditional. `lower_identifier_for_assignment`
            // would reject it as Syntax even when the store never executes
            // (`const v = 1; v ??= 2`). Emitting the store anyway is also wrong:
            // the pipeline treats the binding as reassigned and prints `let`,
            // so `const v = null; v ??= 2` would assign instead of throwing.
            let target = if symbol
                .is_some_and(|symbol| builder.scope().binding_kind(symbol) == AstBindingKind::Const)
            {
                builder.record_error(diagnostics::todo_logical_assignment_to_const(
                    ident.name.as_str(),
                    ident.span,
                ))?;
                LogicalAssignmentTarget::ConstIdentifier
            } else {
                LogicalAssignmentTarget::Identifier(ident)
            };
            (target, previous_value)
        }
        Some(Target::Member(member)) => {
            let (reference, previous) = read(builder, member, true)?;
            (LogicalAssignmentTarget::Member(reference), previous)
        }
        None => {
            builder.record_error(
                diagnostics::todo_compound_assignment_complex_pattern_not_yet_supported(span),
            )?;
            return Ok(InstructionValue::Primitive { value: PrimitiveValue::Undefined, span });
        }
    };

    let continuation_block = builder.reserve(builder.current_block_kind());
    let continuation_id = continuation_block.id;
    let test_block = builder.reserve(BlockKind::Value);
    let test_block_id = test_block.id;
    let place = build_temporary_place(builder, span);
    let previous_value_place = build_temporary_place(builder, left_span);

    let consequent_block = builder.try_enter(BlockKind::Value, |builder, _block_id| {
        lower_value_to_temporary(
            builder,
            InstructionValue::StoreLocal {
                lvalue: LValue { kind: InstructionKind::Const, place },
                value: previous_value_place,
                span: left_span,
            },
        )?;
        Ok(Terminal::Goto {
            block: continuation_id,
            variant: GotoVariant::Break,
            id: EvaluationOrder::UNSET,
            span: left_span,
        })
    });

    let alternate_block = builder.try_enter(BlockKind::Value, |builder, _block_id| {
        let right = lower_expression_to_temporary(builder, right)?;
        let assigned_value = match target {
            LogicalAssignmentTarget::Identifier(ident) => patterns::Assignment {
                span: ident.span,
                kind: InstructionKind::Reassign,
                value: right,
                style: AssignmentStyle::Assignment,
            }
            .name(builder, ident)?
            .unwrap_or(right),
            LogicalAssignmentTarget::ConstIdentifier => right,
            LogicalAssignmentTarget::Member(reference) => {
                lower_value_to_temporary(builder, reference.store(right))?
            }
        };
        lower_value_to_temporary(
            builder,
            InstructionValue::StoreLocal {
                lvalue: LValue { kind: InstructionKind::Const, place },
                value: assigned_value,
                span,
            },
        )?;
        Ok(Terminal::Goto {
            block: continuation_id,
            variant: GotoVariant::Break,
            id: EvaluationOrder::UNSET,
            span,
        })
    });

    builder.terminate_with_continuation(
        Terminal::Logical {
            operator,
            test: test_block_id,
            fallthrough: continuation_id,
            id: EvaluationOrder::UNSET,
            span,
        },
        test_block,
    );
    builder.push(Instruction {
        id: EvaluationOrder::UNSET,
        lvalue: previous_value_place,
        value: InstructionValue::LoadLocal { place: previous_value, span: left_span },
        effects: None,
        span: left_span,
    });
    builder.terminate_with_continuation(
        Terminal::Branch {
            test: previous_value_place,
            consequent: consequent_block?,
            alternate: alternate_block?,
            fallthrough: continuation_id,
            id: EvaluationOrder::UNSET,
            span,
        },
        continuation_block,
    );

    Ok(InstructionValue::LoadLocal { place, span: place.span })
}

pub fn delete<'a, 's, M: Member<'a>>(
    builder: &mut ExprBuilder<'a, 's, M::Expr>,
    member: M,
    loc: Span,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let span = Some(loc);
    let lowered = lower_member_expression(builder, member)?;
    let property_span = lowered.property_span;
    match lowered.property {
        MemberProperty::Literal(property) => Ok(InstructionValue::PropertyDelete {
            object: lowered.object,
            property,
            property_span,
            span,
        }),
        MemberProperty::Computed(property) => {
            Ok(InstructionValue::ComputedDelete { object: lowered.object, property, span })
        }
    }
}
