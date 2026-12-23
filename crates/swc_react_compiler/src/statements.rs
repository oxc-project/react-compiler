//! Dispatch borrowed SWC statements to the same control-flow builders as OXC.
use super::patterns::Pattern;
use super::syntax::{Expression, span};
use oxc_diagnostics::OxcDiagnostic;
use oxc_span::Span;
use oxc_str::Ident;
use react_compiler_core::diagnostics::frontend_invariant;
use react_compiler_core::frontend::{
    BindingKind, BodyStatement, ExprBuilder, FunctionDirective, assign_iteration_value, bind_value,
    control_flow::{self as flow, Statement},
    hoist, local, syntax_diagnostics as diag, try_without_catch,
};
use swc_ecma_ast as swc;

#[derive(Clone, Copy)]
pub struct Stmt<'a>(&'a swc::Stmt, u32);

pub fn statements(list: &[swc::Stmt], base: u32) -> impl Iterator<Item = Stmt<'_>> {
    list.iter().map(move |stmt| Stmt(stmt, base))
}

pub(super) fn directive(stmt: &swc::Stmt) -> Option<&swc::Str> {
    if let swc::Stmt::Expr(e) = stmt
        && let swc::Expr::Lit(swc::Lit::Str(s)) = &*e.expr
    {
        return Some(s);
    }
    None
}

fn declaration<'a>(
    builder: &mut ExprBuilder<'a, '_, Expression<'a>>,
    decl: &'a swc::VarDecl,
    base: u32,
) -> Result<(), OxcDiagnostic> {
    if decl.declare {
        return Ok(());
    }
    let kind = match decl.kind {
        swc::VarDeclKind::Var => {
            builder.record_error(diag::var_declaration(span(decl, base)))?;
            BindingKind::Let
        }
        swc::VarDeclKind::Let => BindingKind::Let,
        swc::VarDeclKind::Const => BindingKind::Const,
    };
    declarators(builder, &decl.decls, kind, span(decl, base), base)
}

fn declarators<'a>(
    builder: &mut ExprBuilder<'a, '_, Expression<'a>>,
    decls: &'a [swc::VarDeclarator],
    kind: BindingKind,
    loc: Span,
    base: u32,
) -> Result<(), OxcDiagnostic> {
    for d in decls {
        local(
            builder,
            Pattern::new(&d.name, base),
            kind,
            loc,
            d.init.as_deref().map(|e| Expression::Node(e, base)),
        )?;
    }
    Ok(())
}

impl<'a> Statement<'a> for Stmt<'a> {
    type Expr = Expression<'a>;
    fn block_span(self) -> Option<Span> {
        if let swc::Stmt::Block(b) = self.0 { Some(span(b, self.1)) } else { None }
    }

    fn lower<'s>(
        self,
        builder: &mut ExprBuilder<'a, 's, Self::Expr>,
        label: Option<Ident<'a>>,
    ) -> Result<(), OxcDiagnostic> {
        use swc::Stmt as S;
        let Self(stmt, base) = self;
        let loc = span(stmt, base);
        if let Some(hoists) = builder.scope().hoists.get(&loc.start) {
            for &(id, first) in hoists {
                hoist(builder, id, first)?;
            }
        }
        let expr = |e| Expression::Node(e, base);
        let loop_body = |body| flow::Loop { body: Self(body, base), label, span: loc };
        match stmt {
            S::Empty(_) => Ok(()),
            S::Debugger(_) => flow::debugger(builder, loc),
            S::Expr(s) => flow::expression(builder, expr(&s.expr)),
            S::Return(s) => flow::return_statement(builder, s.arg.as_deref().map(expr), loc),
            S::Throw(s) => flow::throw_statement(builder, expr(&s.arg), loc),
            S::Decl(
                swc::Decl::TsInterface(_) | swc::Decl::TsTypeAlias(_) | swc::Decl::TsModule(_),
            ) => Ok(()),
            S::Decl(swc::Decl::TsEnum(decl)) => {
                let skip = builder.scope().unsafe_enums.contains(&loc.start);
                if !skip {
                    builder.scope().types.borrow_mut().enums.insert(loc.start, decl.clone());
                }
                react_compiler_core::frontend::enum_declaration(builder, loc, skip)
            }
            S::Decl(swc::Decl::Using(u)) => {
                react_compiler_core::frontend::using_declaration(builder);
                declarators(builder, &u.decls, BindingKind::Const, loc, base)
            }
            S::Decl(swc::Decl::Fn(f)) if f.function.body.is_none() => Ok(()),
            S::Decl(swc::Decl::Fn(f)) => super::functions::declaration(builder, f, base),
            S::Decl(swc::Decl::Var(v)) => declaration(builder, v, base),
            S::Block(b) => statements(&b.stmts, base).try_for_each(|s| s.lower(builder, None)),
            S::If(s) => flow::if_statement(
                builder,
                expr(&s.test),
                Self(&s.cons, base),
                s.alt.as_deref().map(|s| Self(s, base)),
                loc,
            ),
            S::While(s) => loop_body(&s.body).while_statement(builder, expr(&s.test), false),
            S::DoWhile(s) => loop_body(&s.body).while_statement(builder, expr(&s.test), true),
            S::For(s) => loop_body(&s.body).for_statement(
                builder,
                |builder| match &s.init {
                    None => Ok(None),
                    Some(swc::VarDeclOrExpr::VarDecl(v)) => {
                        declaration(builder, v, base)?;
                        Ok(Some(span(v, base)))
                    }
                    Some(swc::VarDeclOrExpr::Expr(init)) => {
                        builder.record_error(diag::for_initializer(Some(loc)))?;
                        flow::expression(builder, expr(init))?;
                        Ok(Some(span(&**init, base)))
                    }
                },
                s.test.as_deref().map(expr),
                s.update.as_deref().map(expr),
            ),
            S::ForIn(s) => {
                iteration(builder, loop_body(&s.body), flow::Iteration::In, &s.left, expr(&s.right))
            }
            S::ForOf(s) => iteration(
                builder,
                loop_body(&s.body),
                if s.is_await { flow::Iteration::AwaitOf } else { flow::Iteration::Of },
                &s.left,
                expr(&s.right),
            ),
            S::Break(s) => flow::jump(
                builder,
                flow::Jump::Break,
                s.label.as_ref().map(|id| id.sym.as_ref()),
                loc,
            ),
            S::Continue(s) => flow::jump(
                builder,
                flow::Jump::Continue,
                s.label.as_ref().map(|id| id.sym.as_ref()),
                loc,
            ),
            S::Labeled(s) => flow::labeled(
                builder,
                s.label.sym.as_ref().into(),
                Self(&s.body, base),
                matches!(
                    &*s.body,
                    S::While(_) | S::For(_) | S::DoWhile(_) | S::ForOf(_) | S::ForIn(_)
                ),
                loc,
            ),
            S::Try(s) => {
                let block = |builder: &mut ExprBuilder<'a, 's, Self::Expr>,
                             block: &'a swc::BlockStmt| {
                    statements(&block.stmts, base).try_for_each(|stmt| stmt.lower(builder, None))
                };
                let try_span = span(&s.block, base);
                let Some(catch) = &s.handler else {
                    let finally = s
                        .finalizer
                        .as_ref()
                        .ok_or_else(|| frontend_invariant("Missing catch and finally clauses"))?;
                    try_without_catch(
                        builder,
                        loc.start,
                        Span::new(try_span.end, span(finally, base).start),
                    )?;
                    block(builder, &s.block)?;
                    return block(builder, finally);
                };
                if let Some(finally) = &s.finalizer {
                    builder.record_error(diag::finally_clause(Some(Span::new(
                        span(catch, base).end,
                        span(finally, base).start,
                    ))))?;
                }
                let param = match &catch.param {
                    Some(p @ (swc::Pat::Array(_) | swc::Pat::Object(_))) => {
                        super::patterns::report_catch_pattern(builder, p, base)?;
                        None
                    }
                    Some(p @ swc::Pat::Ident(id)) => Some((
                        p,
                        super::typescript::identifier_span(
                            span(&id.id, base),
                            builder.scope().source,
                        ),
                    )),
                    None => None,
                    _ => {
                        return Err(frontend_invariant("Invalid catch binding"));
                    }
                };
                flow::TryCatch {
                    span: loc,
                    block_span: try_span,
                    handler_span: span(catch, base),
                    handler_body_span: span(&catch.body, base),
                    parameter: param.map(|(_, loc)| loc),
                }
                .lower(
                    builder,
                    |b| block(b, &s.block),
                    |b, value| {
                        if let Some(((id, loc), value)) = param.zip(value) {
                            bind_value(b, Pattern::new(id, base), loc, value)?;
                        }
                        block(b, &catch.body)
                    },
                )?;
                if let Some(finally) = &s.finalizer {
                    block(builder, finally)?;
                }
                Ok(())
            }
            S::With(_) => builder.record_error(diag::unsupported_with_statement(loc)),
            S::Decl(swc::Decl::Class(_)) => {
                builder.record_error(diag::unsupported_inline_class(loc))
            }
            S::Switch(s) => flow::switch(
                builder,
                expr(&s.discriminant),
                label,
                loc,
                s.cases.iter().map(|case| {
                    (case.test.as_deref().map(expr), statements(&case.cons, base), span(case, base))
                }),
                |builder, test| {
                    // Case tests are evaluated eagerly, like defaults.
                    let Expression::Node(node, _) = test else { unreachable!() };
                    super::patterns::lower_reorderable(builder, node, base)
                },
            ),
        }
    }
}

fn iteration<'a>(
    builder: &mut ExprBuilder<'a, '_, Expression<'a>>,
    body: flow::Loop<'a, Stmt<'a>>,
    kind: flow::Iteration,
    left: &'a swc::ForHead,
    right: Expression<'a>,
) -> Result<(), OxcDiagnostic> {
    let base = body.body.1;
    let loc = span(left, base);
    let declarations = match left {
        swc::ForHead::Pat(p) => {
            return body.for_each(builder, kind, loc, right, |b, value| {
                assign_iteration_value(b, Pattern::new(p, base), loc, value)
            });
        }
        swc::ForHead::VarDecl(v) => &v.decls,
        swc::ForHead::UsingDecl(u) => &u.decls,
    };
    let [decl] = declarations.as_slice() else {
        return Err(frontend_invariant("Expected a single iteration variable"));
    };
    body.for_each(builder, kind, loc, right, |b, value| {
        bind_value(b, Pattern::new(&decl.name, base), loc, value)
    })
}

impl<'a> BodyStatement<'a> for Stmt<'a> {
    fn directive(self, allocator: &'a oxc_allocator::Allocator) -> Option<FunctionDirective<'a>> {
        let Self(stmt, base) = self;
        let lit = directive(stmt)?;
        // SWC's cooked string can contain lone UTF-16 surrogates. Generated
        // literals may also omit the original token, including its quotes.
        let value = super::syntax::string(&lit.value, allocator);
        let raw = lit
            .raw
            .as_deref()
            .and_then(|token| token.get(1..token.len().saturating_sub(1)))
            .or_else(|| value.as_str())
            .unwrap_or_default();
        Some(FunctionDirective {
            value,
            raw: raw.into(),
            span: span(stmt, base),
            expression_span: span(lit, base),
        })
    }
}
