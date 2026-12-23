//! Shared control-flow construction. Each frontend dispatches on its native
//! statements and passes borrowed children back to the builder.
use super::*;

pub trait Statement<'a>: Copy {
    type Expr: Syntax<'a>;

    fn block_span(self) -> Option<Span>;
    fn lower<'s>(
        self,
        builder: &mut ExprBuilder<'a, 's, Self::Expr>,
        label: Option<Ident<'a>>,
    ) -> Result<(), OxcDiagnostic>;
}

pub fn expression<'a, 's, E: Syntax<'a>>(
    builder: &mut ExprBuilder<'a, 's, E>,
    expr: E,
) -> Result<(), OxcDiagnostic> {
    lower_expression_to_temporary(builder, expr)?;
    Ok(())
}

pub fn debugger<'a>(
    builder: &mut HirBuilder<'a, '_, impl Scopes>,
    loc: Span,
) -> Result<(), OxcDiagnostic> {
    lower_value_to_temporary(builder, InstructionValue::Debugger { span: Some(loc) })?;
    Ok(())
}

pub fn return_statement<'a, 's, E: Syntax<'a>>(
    builder: &mut ExprBuilder<'a, 's, E>,
    arg: Option<E>,
    loc: Span,
) -> Result<(), OxcDiagnostic> {
    let value = match arg {
        Some(expr) => lower_expression_to_temporary(builder, expr)?,
        None => lower_value_to_temporary(
            builder,
            InstructionValue::Primitive { value: PrimitiveValue::Undefined, span: None },
        )?,
    };
    let fallthrough = builder.reserve(BlockKind::Block);
    builder.terminate_with_continuation(
        Terminal::Return {
            value,
            return_variant: ReturnVariant::Explicit,
            id: EvaluationOrder::UNSET,
            span: Some(loc),
            effects: None,
        },
        fallthrough,
    );
    Ok(())
}

pub fn throw_statement<'a, 's, E: Syntax<'a>>(
    builder: &mut ExprBuilder<'a, 's, E>,
    arg: E,
    loc: Span,
) -> Result<(), OxcDiagnostic> {
    let span = Some(loc);
    let value = lower_expression_to_temporary(builder, arg)?;
    if builder.resolve_throw_handler().is_some() {
        builder.record_error(
            diagnostics::todo_build_hir_lower_statement_support_throw_statement_inside_try_catch(
                span,
            ),
        )?;
    }
    let fallthrough = builder.reserve(BlockKind::Block);
    builder.terminate_with_continuation(
        Terminal::Throw { value, id: EvaluationOrder::UNSET, span },
        fallthrough,
    );
    Ok(())
}

pub fn if_statement<'a, 's, S: Statement<'a>>(
    builder: &mut ExprBuilder<'a, 's, S::Expr>,
    test: S::Expr,
    consequent: S,
    alternate: Option<S>,
    loc: Span,
) -> Result<(), OxcDiagnostic> {
    let continuation = builder.reserve(BlockKind::Block);
    let fallthrough = continuation.id;
    let mut branch = |stmt: S| {
        builder.try_enter(BlockKind::Block, |builder, _| {
            stmt.lower(builder, None)?;
            Ok(Terminal::Goto {
                block: fallthrough,
                variant: GotoVariant::Break,
                id: EvaluationOrder::UNSET,
                span: stmt.block_span(),
            })
        })
    };
    // Preserve allocation order: both arms precede the test in the instruction table.
    let consequent_span = consequent.block_span();
    let alternate_span = alternate.and_then(Statement::block_span);
    let consequent = branch(consequent)?;
    let alternate = alternate.map(branch).transpose()?.unwrap_or(fallthrough);
    let test = lower_expression_to_temporary(builder, test)?;
    builder.terminate_with_continuation(
        Terminal::If {
            test,
            consequent,
            consequent_span,
            alternate,
            alternate_span,
            fallthrough,
            id: EvaluationOrder::UNSET,
            span: Some(loc),
        },
        continuation,
    );
    Ok(())
}

pub fn unary<'a, 's, E: Syntax<'a>>(
    builder: &mut ExprBuilder<'a, 's, E>,
    op: oxc_syntax::operator::UnaryOperator,
    arg: E,
    loc: Span,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let value = lower_expression_to_temporary(builder, arg)?;
    Ok(InstructionValue::UnaryExpression {
        operator: convert_unary_operator(op),
        value,
        span: Some(loc),
    })
}

pub fn logical<'a, 's, E: Syntax<'a>>(
    builder: &mut ExprBuilder<'a, 's, E>,
    left: E,
    operator: oxc_syntax::operator::LogicalOperator,
    right: E,
    loc: Span,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let span = Some(loc);
    let continuation_block = builder.reserve(builder.current_block_kind());
    let continuation_id = continuation_block.id;
    let test_block = builder.reserve(BlockKind::Value);
    let test_block_id = test_block.id;
    let place = build_temporary_place(builder, span);
    let left_span = Some(left.source_span());
    let left_place = build_temporary_place(builder, left_span);

    let consequent_block = builder.try_enter(BlockKind::Value, |builder, _block_id| {
        lower_value_to_temporary(
            builder,
            InstructionValue::StoreLocal {
                lvalue: LValue { kind: InstructionKind::Const, place },
                value: left_place,
                span: left_place.span,
            },
        )?;
        Ok(Terminal::Goto {
            block: continuation_id,
            variant: GotoVariant::Break,
            id: EvaluationOrder::UNSET,
            span: left_place.span,
        })
    });

    let alternate_block = builder.try_enter(BlockKind::Value, |builder, _block_id| {
        let right = lower_expression_to_temporary(builder, right)?;
        let right_span = right.span;
        lower_value_to_temporary(
            builder,
            InstructionValue::StoreLocal {
                lvalue: LValue { kind: InstructionKind::Const, place },
                value: right,
                span: right_span,
            },
        )?;
        Ok(Terminal::Goto {
            block: continuation_id,
            variant: GotoVariant::Break,
            id: EvaluationOrder::UNSET,
            span: right_span,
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

    let left_value = lower_expression_to_temporary(builder, left)?;
    builder.push(Instruction {
        id: EvaluationOrder::UNSET,
        lvalue: left_place,
        value: InstructionValue::LoadLocal { place: left_value, span },
        effects: None,
        span,
    });

    builder.terminate_with_continuation(
        Terminal::Branch {
            test: left_place,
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

pub fn conditional<'a, 's, E: Syntax<'a>>(
    builder: &mut ExprBuilder<'a, 's, E>,
    test: E,
    consequent: E,
    alternate: E,
    loc: Span,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let span = Some(loc);
    let continuation_block = builder.reserve(builder.current_block_kind());
    let continuation_id = continuation_block.id;
    let test_block = builder.reserve(BlockKind::Value);
    let test_block_id = test_block.id;
    let place = build_temporary_place(builder, span);

    // Block for the consequent (test is truthy)
    let consequent_ast_span = Some(consequent.source_span());
    let consequent_block = builder.try_enter(BlockKind::Value, |builder, _block_id| {
        let consequent = lower_expression_to_temporary(builder, consequent)?;
        lower_value_to_temporary(
            builder,
            InstructionValue::StoreLocal {
                lvalue: LValue { kind: InstructionKind::Const, place },
                value: consequent,
                span,
            },
        )?;
        Ok(Terminal::Goto {
            block: continuation_id,
            variant: GotoVariant::Break,
            id: EvaluationOrder::UNSET,
            span: consequent_ast_span,
        })
    });

    // Block for the alternate (test is falsy)
    let alternate_ast_span = Some(alternate.source_span());
    let alternate_block = builder.try_enter(BlockKind::Value, |builder, _block_id| {
        let alternate = lower_expression_to_temporary(builder, alternate)?;
        lower_value_to_temporary(
            builder,
            InstructionValue::StoreLocal {
                lvalue: LValue { kind: InstructionKind::Const, place },
                value: alternate,
                span,
            },
        )?;
        Ok(Terminal::Goto {
            block: continuation_id,
            variant: GotoVariant::Break,
            id: EvaluationOrder::UNSET,
            span: alternate_ast_span,
        })
    });

    builder.terminate_with_continuation(
        Terminal::Ternary {
            test: test_block_id,
            fallthrough: continuation_id,
            id: EvaluationOrder::UNSET,
            span,
        },
        test_block,
    );

    // Now in test block: lower test expression
    let test_place = lower_expression_to_temporary(builder, test)?;
    builder.terminate_with_continuation(
        Terminal::Branch {
            test: test_place,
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

pub struct Loop<'a, S> {
    pub body: S,
    pub label: Option<Ident<'a>>,
    pub span: Span,
}

pub enum Iteration {
    In,
    Of,
    AwaitOf,
}

impl<'a, S: Statement<'a>> Loop<'a, S> {
    fn body_block<'s>(
        &self,
        builder: &mut ExprBuilder<'a, 's, S::Expr>,
        next: BlockId,
        exit: BlockId,
    ) -> Result<BlockId, OxcDiagnostic> {
        builder.try_enter(BlockKind::Block, |builder, _| {
            builder.loop_scope(self.label, next, exit, |builder| {
                self.body.lower(builder, None)?;
                Ok(Terminal::Goto {
                    block: next,
                    variant: GotoVariant::Continue,
                    id: EvaluationOrder::UNSET,
                    span: self.body.block_span(),
                })
            })
        })
    }

    pub fn while_statement<'s>(
        self,
        builder: &mut ExprBuilder<'a, 's, S::Expr>,
        test: S::Expr,
        do_first: bool,
    ) -> Result<(), OxcDiagnostic> {
        let condition = builder.reserve(BlockKind::Loop);
        let test_id = condition.id;
        let exit = builder.reserve(BlockKind::Block);
        let fallthrough = exit.id;
        let loop_block = self.body_block(builder, test_id, fallthrough)?;
        let loop_block_span = self.body.block_span();
        let span = Some(self.span);
        let id = EvaluationOrder::UNSET;
        let terminal = if do_first {
            Terminal::DoWhile { test: test_id, loop_block, loop_block_span, fallthrough, id, span }
        } else {
            Terminal::While { test: test_id, loop_block, loop_block_span, fallthrough, id, span }
        };
        builder.terminate_with_continuation(terminal, condition);
        let test = lower_expression_to_temporary(builder, test)?;
        builder.terminate_with_continuation(
            Terminal::Branch {
                test,
                consequent: loop_block,
                alternate: fallthrough,
                fallthrough: test_id,
                id,
                span,
            },
            exit,
        );
        Ok(())
    }

    pub fn for_statement<'s>(
        self,
        builder: &mut ExprBuilder<'a, 's, S::Expr>,
        init: impl FnOnce(&mut ExprBuilder<'a, 's, S::Expr>) -> Result<Option<Span>, OxcDiagnostic>,
        test: Option<S::Expr>,
        update: Option<S::Expr>,
    ) -> Result<(), OxcDiagnostic> {
        let span = Some(self.span);
        let id = EvaluationOrder::UNSET;
        let condition = builder.reserve(BlockKind::Loop);
        let test_id = condition.id;
        let exit = builder.reserve(BlockKind::Block);
        let fallthrough = exit.id;
        let init = builder.try_enter(BlockKind::Loop, |builder, _| {
            let init_span = if let Some(loc) = init(builder)? {
                Some(loc)
            } else {
                lower_value_to_temporary(
                    builder,
                    InstructionValue::Primitive { value: PrimitiveValue::Undefined, span },
                )?;
                span
            };
            Ok(Terminal::Goto { block: test_id, variant: GotoVariant::Break, id, span: init_span })
        })?;
        let update = update
            .map(|expr| {
                builder.try_enter(BlockKind::Loop, |builder, _| {
                    expression(builder, expr)?;
                    Ok(Terminal::Goto {
                        block: test_id,
                        variant: GotoVariant::Break,
                        id,
                        span: Some(expr.source_span()),
                    })
                })
            })
            .transpose()?;
        let loop_block = self.body_block(builder, update.unwrap_or(test_id), fallthrough)?;
        builder.terminate_with_continuation(
            Terminal::For {
                init,
                test: test_id,
                update,
                loop_block,
                loop_block_span: self.body.block_span(),
                fallthrough,
                id,
                span,
            },
            condition,
        );
        let test = match test {
            Some(expr) => lower_expression_to_temporary(builder, expr)?,
            None => lower_value_to_temporary(
                builder,
                InstructionValue::Primitive { value: PrimitiveValue::Boolean(true), span },
            )?,
        };
        builder.terminate_with_continuation(
            Terminal::Branch {
                test,
                consequent: loop_block,
                alternate: fallthrough,
                fallthrough,
                id,
                span,
            },
            exit,
        );
        Ok(())
    }

    pub fn for_each<'s>(
        self,
        builder: &mut ExprBuilder<'a, 's, S::Expr>,
        kind: Iteration,
        left: Span,
        right: S::Expr,
        assign: impl FnOnce(
            &mut ExprBuilder<'a, 's, S::Expr>,
            Place,
        ) -> Result<Option<Place>, OxcDiagnostic>,
    ) -> Result<(), OxcDiagnostic> {
        let span = Some(self.span);
        let id = EvaluationOrder::UNSET;
        let left_span = Some(left);
        let exit = builder.reserve(BlockKind::Block);
        let fallthrough = exit.id;
        let init_block = builder.reserve(BlockKind::Loop);
        let init = init_block.id;
        let test_block = (!matches!(kind, Iteration::In)).then(|| builder.reserve(BlockKind::Loop));
        if matches!(kind, Iteration::AwaitOf) {
            builder.record_error(
                diagnostics::todo_build_hir_lower_statement_handle_await_loops(Some(Span::new(
                    self.span.start,
                    left.start,
                ))),
            )?;
            return Ok(());
        }
        let loop_block = self.body_block(builder, init, fallthrough)?;
        let loop_block_span = self.body.block_span();
        let value = lower_expression_to_temporary(builder, right)?;
        let next = if let Some(test_block) = test_block {
            let test = test_block.id;
            builder.terminate_with_continuation(
                Terminal::ForOf {
                    init,
                    test,
                    loop_block,
                    loop_block_span,
                    left_span,
                    fallthrough,
                    id,
                    span,
                },
                init_block,
            );
            let iterator = lower_value_to_temporary(
                builder,
                InstructionValue::GetIterator { collection: value, span: value.span },
            )?;
            builder.terminate_with_continuation(
                Terminal::Goto { block: test, variant: GotoVariant::Break, id, span },
                test_block,
            );
            InstructionValue::IteratorNext { iterator, collection: value, span: left_span }
        } else {
            builder.terminate_with_continuation(
                Terminal::ForIn {
                    init,
                    loop_block,
                    loop_block_span,
                    left_span,
                    fallthrough,
                    id,
                    span,
                },
                init_block,
            );
            InstructionValue::NextPropertyOf { value, span: left_span }
        };
        let next = lower_value_to_temporary(builder, next)?;
        let place = assign(builder, next)?.unwrap_or(next);
        let test = lower_value_to_temporary(
            builder,
            InstructionValue::LoadLocal { place, span: left_span },
        )?;
        builder.terminate_with_continuation(
            Terminal::Branch {
                test,
                consequent: loop_block,
                alternate: fallthrough,
                fallthrough,
                id,
                span,
            },
            exit,
        );
        Ok(())
    }
}

pub enum Jump {
    Break,
    Continue,
}

pub fn jump<'a>(
    builder: &mut HirBuilder<'a, '_, impl Scopes>,
    kind: Jump,
    label: Option<&str>,
    loc: Span,
) -> Result<(), OxcDiagnostic> {
    let (block, variant) = match kind {
        Jump::Break => (builder.lookup_break(label)?, GotoVariant::Break),
        Jump::Continue => (builder.lookup_continue(label)?, GotoVariant::Continue),
    };
    let fallthrough = builder.reserve(BlockKind::Block);
    builder.terminate_with_continuation(
        Terminal::Goto { block, variant, span: Some(loc), id: EvaluationOrder::UNSET },
        fallthrough,
    );
    Ok(())
}

pub fn labeled<'a, 's, S: Statement<'a>>(
    builder: &mut ExprBuilder<'a, 's, S::Expr>,
    label: Ident<'a>,
    body: S,
    is_loop: bool,
    loc: Span,
) -> Result<(), OxcDiagnostic> {
    if is_loop {
        return body.lower(builder, Some(label));
    }
    let exit = builder.reserve(BlockKind::Block);
    let fallthrough = exit.id;
    let block_span = body.block_span();
    let id = EvaluationOrder::UNSET;
    let block = builder.try_enter(BlockKind::Block, |builder, _| {
        builder.label_scope(label, fallthrough, |builder| body.lower(builder, None))?;
        Ok(Terminal::Goto { block: fallthrough, variant: GotoVariant::Break, id, span: block_span })
    })?;
    builder.terminate_with_continuation(
        Terminal::Label { block, block_span, fallthrough, id, span: Some(loc) },
        exit,
    );
    Ok(())
}

pub fn switch<'a, 's, S: Statement<'a>, I: IntoIterator<Item = S>>(
    builder: &mut ExprBuilder<'a, 's, S::Expr>,
    discriminant: S::Expr,
    label: Option<Ident<'a>>,
    loc: Span,
    arms: impl DoubleEndedIterator<Item = (Option<S::Expr>, I, Span)>,
    case_test: impl Fn(&mut ExprBuilder<'a, 's, S::Expr>, S::Expr) -> Result<Place, OxcDiagnostic>,
) -> Result<(), OxcDiagnostic> {
    let exit = builder.reserve(BlockKind::Block);
    let fallthrough = exit.id;
    let mut next = fallthrough;
    let alloc = builder.environment().allocator;
    let mut cases = ArenaVec::new_in(&alloc);
    let mut has_default = false;
    let id = EvaluationOrder::UNSET;
    // Build in reverse order to wire each case's fallthrough to its successor.
    for (expr, statements, case_span) in arms.rev() {
        let span = Some(case_span);
        if expr.is_none() {
            if has_default {
                builder.record_error(
                    diagnostics::syntax_expected_at_most_one_default_branch_switch_statement(span),
                )?;
                break;
            }
            has_default = true;
        }
        let block = builder.try_enter(BlockKind::Block, |builder, _| {
            builder.switch_scope(label, fallthrough, |builder| {
                for stmt in statements {
                    stmt.lower(builder, None)?;
                }
                Ok(Terminal::Goto { block: next, variant: GotoVariant::Break, id, span })
            })
        })?;
        let test = expr.map(|expr| case_test(builder, expr)).transpose()?;
        cases.push(Case { test, block, span });
        next = block;
    }
    cases.reverse();
    if !has_default {
        cases.push(Case { test: None, block: fallthrough, span: None });
    }
    let test = lower_expression_to_temporary(builder, discriminant)?;
    builder.terminate_with_continuation(
        Terminal::Switch { test, cases, fallthrough, id, span: Some(loc) },
        exit,
    );
    Ok(())
}

pub fn update<'a>(
    builder: &mut HirBuilder<'a, '_, impl Scopes>,
    name: Ident<'a>,
    ident_span: Span,
    symbol: Option<SymbolId>,
    operation: oxc_syntax::operator::UpdateOperator,
    prefix: bool,
    loc: Span,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let span = Some(loc);

    let is_context = builder.is_context_identifier(symbol);

    let binding = builder.resolve_identifier(name, ident_span, symbol)?;
    if matches!(binding, VariableBinding::Global { .. }) {
        builder.record_error(
            diagnostics::todo_update_expression_where_argument_global_not_yet_supported(span),
        )?;
        return Ok(InstructionValue::Primitive { value: PrimitiveValue::Undefined, span });
    }
    let identifier = match binding {
        VariableBinding::Identifier { identifier, .. } => identifier,
        _ => {
            builder.record_error(
                diagnostics::todo_build_hir_lower_expression_support_update_expression_where_argument_global(
                    span,
                ),
            )?;
            return Ok(InstructionValue::Primitive { value: PrimitiveValue::Undefined, span });
        }
    };
    let lvalue_place =
        Place { identifier, effect: Effect::Unknown, reactive: false, span: Some(ident_span) };

    // Load the current value
    let value = lower_identifier(builder, name, ident_span, symbol)?;

    if prefix {
        if is_context {
            Ok(InstructionValue::PrefixUpdateContext {
                lvalue: lvalue_place,
                operation,
                value,
                span,
            })
        } else {
            Ok(InstructionValue::PrefixUpdateLocal { lvalue: lvalue_place, operation, value, span })
        }
    } else if is_context {
        Ok(InstructionValue::PostfixUpdateContext { lvalue: lvalue_place, operation, value, span })
    } else {
        Ok(InstructionValue::PostfixUpdateLocal { lvalue: lvalue_place, operation, value, span })
    }
}

pub fn compound<'a, 's, E: Syntax<'a>>(
    builder: &mut ExprBuilder<'a, 's, E>,
    name: Ident<'a>,
    ident_span: Span,
    reference: E::Reference,
    binary_op: BinaryOperator,
    right: E,
    loc: Span,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let symbol = builder.scope().resolve(reference);
    let span = Some(loc);
    let left_place = lower_identifier(builder, name, ident_span, symbol)?;
    let is_context_identifier = builder.is_context_identifier(symbol);
    let left_place = lower_value_to_temporary(
        builder,
        if is_context_identifier {
            InstructionValue::LoadContext {
                place: left_place,
                span: Some(ident_span),
                is_compound_assignment_result: false,
            }
        } else {
            InstructionValue::LoadLocal { place: left_place, span: Some(ident_span) }
        },
    )?;
    let right = lower_expression_to_temporary(builder, right)?;
    let binary_place = lower_value_to_temporary(
        builder,
        InstructionValue::BinaryExpression { operator: binary_op, left: left_place, right, span },
    )?;
    let binding = builder.resolve_identifier(name, ident_span, symbol)?;
    match binding {
        VariableBinding::Identifier { identifier, .. } => {
            let place = Place {
                identifier,
                reactive: false,
                effect: Effect::Unknown,
                span: Some(ident_span),
            };
            if is_context_identifier {
                lower_value_to_temporary(
                    builder,
                    InstructionValue::StoreContext {
                        lvalue: LValue { kind: InstructionKind::Reassign, place },
                        value: binary_place,
                        span,
                    },
                )?;
                Ok(InstructionValue::LoadContext {
                    place,
                    span,
                    is_compound_assignment_result: true,
                })
            } else {
                lower_value_to_temporary(
                    builder,
                    InstructionValue::StoreLocal {
                        lvalue: LValue { kind: InstructionKind::Reassign, place },
                        value: binary_place,
                        span,
                    },
                )?;
                Ok(InstructionValue::LoadLocal { place, span })
            }
        }
        _ => {
            let temp = lower_value_to_temporary(
                builder,
                InstructionValue::StoreGlobal { symbol, name, value: binary_place, span },
            )?;
            Ok(InstructionValue::LoadLocal { place: temp, span: temp.span })
        }
    }
}

pub struct TryCatch {
    pub span: Span,
    pub block_span: Span,
    pub handler_span: Span,
    pub handler_body_span: Span,
    pub parameter: Option<Span>,
}

impl TryCatch {
    pub fn lower<'a, 's, S: Scopes>(
        self,
        builder: &mut HirBuilder<'a, 's, S>,
        lower_body: impl FnOnce(&mut HirBuilder<'a, 's, S>) -> Result<(), OxcDiagnostic>,
        lower_handler: impl FnOnce(
            &mut HirBuilder<'a, 's, S>,
            Option<Place>,
        ) -> Result<(), OxcDiagnostic>,
    ) -> Result<(), OxcDiagnostic> {
        let continuation = builder.reserve(BlockKind::Block);
        let param_span = self.parameter;
        let handler_binding = if param_span.is_some() {
            let id = builder.make_temporary(param_span);
            promote_temporary(builder, id);
            let place = Place {
                identifier: id,
                effect: Effect::Unknown,
                reactive: false,
                span: param_span,
            };
            // Emit DeclareLocal for the catch binding
            lower_value_to_temporary(
                builder,
                InstructionValue::DeclareLocal {
                    lvalue: LValue { kind: InstructionKind::Catch, place },
                    span: param_span,
                },
            )?;
            Some(place)
        } else {
            None
        };

        // Build the handler first so instructions in the try block can target it.
        let handler = builder.try_enter(BlockKind::Catch, |builder, _| {
            lower_handler(builder, handler_binding)?;
            Ok(Terminal::Goto {
                block: continuation.id,
                variant: GotoVariant::Break,
                id: EvaluationOrder::UNSET,
                span: Some(self.handler_span),
            })
        })?;
        let block = builder.try_enter(BlockKind::Block, |builder, _| {
            builder.try_enter_try_catch(handler, lower_body)?;
            Ok(Terminal::Goto {
                block: continuation.id,
                variant: GotoVariant::Try,
                id: EvaluationOrder::UNSET,
                span: Some(self.block_span),
            })
        })?;
        builder.terminate_with_continuation(
            Terminal::Try {
                block,
                block_span: Some(self.block_span),
                handler_binding,
                handler,
                handler_span: Some(self.handler_body_span),
                fallthrough: continuation.id,
                id: EvaluationOrder::UNSET,
                span: Some(self.span),
            },
            continuation,
        );
        Ok(())
    }
}

pub fn sequence<'a, 's, E: Syntax<'a>>(
    builder: &mut ExprBuilder<'a, 's, E>,
    items: impl ExactSizeIterator<Item = E>,
    loc: Span,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let span = Some(loc);

    if items.len() == 0 {
        builder.record_error(
            diagnostics::syntax_expected_sequence_expression_have_at_least_one_expression(span),
        )?;
        return Ok(InstructionValue::Primitive { value: PrimitiveValue::Undefined, span });
    }

    let continuation_block = builder.reserve(builder.current_block_kind());
    let continuation_id = continuation_block.id;
    let place = build_temporary_place(builder, span);

    let sequence_block = builder.try_enter(BlockKind::Sequence, |builder, _block_id| {
        let mut last: Option<Place> = None;
        for item in items {
            last = Some(lower_expression_to_temporary(builder, item)?);
        }
        if let Some(last) = last {
            lower_value_to_temporary(
                builder,
                InstructionValue::StoreLocal {
                    lvalue: LValue { kind: InstructionKind::Const, place },
                    value: last,
                    span,
                },
            )?;
        }
        Ok(Terminal::Goto {
            block: continuation_id,
            variant: GotoVariant::Break,
            id: EvaluationOrder::UNSET,
            span,
        })
    });

    builder.terminate_with_continuation(
        Terminal::Sequence {
            block: sequence_block?,
            fallthrough: continuation_id,
            id: EvaluationOrder::UNSET,
            span,
        },
        continuation_block,
    );
    Ok(InstructionValue::LoadLocal { place, span })
}
