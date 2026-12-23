use super::functions::{self, Root};
use oxc_diagnostics::OxcDiagnostic;
use oxc_span::Span;
use oxc_str::{JSStr, JSStrBuilder, Str};
use oxc_syntax::operator::{BinaryOperator as Op, LogicalOperator, UnaryOperator};
use react_compiler_core::diagnostics::frontend_invariant;
use react_compiler_core::frontend::{
    Call, ExprBuilder, InstructionValue, Key, Member, PrimitiveValue, Scopes, Syntax, View,
    control_flow as flow, expression_value, jsx::lower_jsx, lower_name_assignment, patterns::Name,
    writes,
};
use react_compiler_core::frontend::{
    TemplateQuasi, UnsupportedExpression, aggregates, dynamic_import, unsupported_expression,
};
use swc_common::Spanned;
use swc_ecma_ast as swc;
use swc_ecma_ast::{
    BinaryOp, Callee, Expr, ExprOrSpread, Lit, MemberExpr, MemberProp, OptChainBase,
};

use super::scopes::SwcScopes;

// SWC byte positions are relative to the SourceMap. The compiler expects
// zero-based byte offsets in this file, including for spread arguments.
pub fn span(node: &impl Spanned, base: u32) -> Span {
    let s = node.span();
    // Host transforms and outlined components can both contain synthetic
    // nodes, including SWC's reserved dummy byte positions.
    if s.is_dummy() {
        return Span::default();
    }
    Span::new(s.lo.0.saturating_sub(base), s.hi.0.saturating_sub(base))
}

#[derive(Clone, Copy)]
pub enum Expression<'a> {
    Node(&'a Expr, u32),
    // SWC's SuperProp has a Super receiver, not an Expr child.
    Super(Span),
}

#[derive(Clone, Copy)]
pub enum Property<'a> {
    Member(&'a MemberExpr, u32, bool),
    Super(&'a swc::SuperPropExpr, u32),
}

// Most strings can borrow SWC's UTF-8 directly. Preserve lone surrogates
// through UTF-16 when the value cannot be represented as a Rust string.
pub(super) fn string<'a>(
    value: &'a swc_atoms::Wtf8Atom,
    alloc: &'a oxc_allocator::Allocator,
) -> JSStr<'a> {
    if let Some(value) = value.as_str() {
        return value.into();
    }
    let mut text = JSStrBuilder::new_in(&alloc);
    text.push_code_units(value.as_wtf8().to_ill_formed_utf16());
    text.into_js_str()
}

fn template<'a>(
    builder: &mut ExprBuilder<'a, '_, Expression<'a>>,
    tpl: &'a swc::Tpl,
    tag: Option<Expression<'a>>,
    base: u32,
    loc: Span,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let alloc = builder.environment().allocator;
    aggregates::template(
        builder,
        tag.map(|e| (e, span(tpl, base))),
        tpl.exprs.iter().map(|e| Expression::Node(e, base)),
        tpl.quasis.iter().map(|q| TemplateQuasi {
            span: span(q, base),
            raw: q.raw.as_ref().into(),
            cooked: q.cooked.as_ref().map(|value| string(value, alloc)),
        }),
        loc,
    )
}

impl<'a> Syntax<'a> for Expression<'a> {
    type Reference = &'a swc_ecma_ast::Ident;
    type Scopes<'s>
        = SwcScopes<'a>
    where
        'a: 's;
    type Member = Property<'a>;
    type Args = (&'a [ExprOrSpread], u32);

    fn arguments((args, base): Self::Args) -> impl Iterator<Item = (Self, Option<Span>)> {
        args.iter().map(move |arg| {
            let spread = arg
                .spread
                .map(|dots| Span::new(span(&dots, base).start, span(&*arg.expr, base).end));
            (Self::Node(&arg.expr, base), spread)
        })
    }

    fn lower_other<'s>(
        self,
        builder: &mut ExprBuilder<'a, 's, Self>,
    ) -> Result<InstructionValue<'a>, OxcDiagnostic> {
        use super::jsx::Node;
        let (expr, base) = match self {
            Self::Node(expr, base) => (expr, base),
            Self::Super(loc) => {
                return unsupported_expression(builder, UnsupportedExpression::Super, loc);
            }
        };
        let source = builder.scope().source;
        match expr {
            Expr::TsAs(_)
            | Expr::TsSatisfies(_)
            | Expr::TsTypeAssertion(_)
            | Expr::TsConstAssertion(_) => super::typescript::cast(builder, expr, base),
            Expr::Arrow(a) => functions::value(builder, Root::Arrow(a), base),
            Expr::Fn(f) => functions::value(builder, Root::Expression(f), base),
            Expr::New(n) => aggregates::construct(
                builder,
                Self::Node(&n.callee, base),
                (n.args.as_deref().unwrap_or_default(), base),
                span(n, base),
            ),
            Expr::Await(a) => Ok(InstructionValue::Await {
                value: expression_value(builder, Self::Node(&a.arg, base))?,
                span: Some(span(a, base)),
            }),
            Expr::MetaProp(m) if m.kind == swc::MetaPropKind::ImportMeta => {
                Ok(InstructionValue::MetaProperty {
                    meta: "import".into(),
                    property: "meta".into(),
                    span: Some(span(m, base)),
                })
            }
            Expr::Yield(_) => {
                unsupported_expression(builder, UnsupportedExpression::Yield, span(expr, base))
            }
            Expr::This(_) => {
                unsupported_expression(builder, UnsupportedExpression::This, span(expr, base))
            }
            Expr::MetaProp(_) => {
                unsupported_expression(builder, UnsupportedExpression::NewTarget, span(expr, base))
            }
            Expr::Class(c) => unsupported_expression(
                builder,
                UnsupportedExpression::Class(c.ident.as_ref().map(|id| span(id, base).end)),
                span(c, base),
            ),
            Expr::Call(c) if matches!(c.callee, Callee::Import(_)) => {
                dynamic_import::<Self>(builder, (&c.args, base), span(c, base))
            }
            Expr::Seq(s) => {
                flow::sequence(builder, s.exprs.iter().map(|e| Self::Node(e, base)), span(s, base))
            }
            Expr::Tpl(t) => template(builder, t, None, base, span(t, base)),
            Expr::TaggedTpl(t) => {
                template(builder, &t.tpl, Some(Self::Node(&t.tag, base)), base, span(t, base))
            }
            Expr::Array(a) => super::aggregates::array(builder, a, base),
            Expr::Object(o) => super::aggregates::object(builder, o, base),
            Expr::Cond(c) => flow::conditional(
                builder,
                Self::Node(&c.test, base),
                Self::Node(&c.cons, base),
                Self::Node(&c.alt, base),
                span(c, base),
            ),
            Expr::Bin(b) => {
                let op = match b.op {
                    BinaryOp::LogicalOr => LogicalOperator::Or,
                    BinaryOp::LogicalAnd => LogicalOperator::And,
                    BinaryOp::NullishCoalescing => LogicalOperator::Coalesce,
                    _ => {
                        return Err(frontend_invariant("Unsupported binary operator"));
                    }
                };
                flow::logical(
                    builder,
                    Self::Node(&b.left, base),
                    op,
                    Self::Node(&b.right, base),
                    span(b, base),
                )
            }
            Expr::Lit(lit) => {
                let value = match lit {
                    Lit::Null(_) => PrimitiveValue::Null,
                    Lit::Bool(b) => PrimitiveValue::Boolean(b.value),
                    Lit::Str(s) => {
                        PrimitiveValue::String(string(&s.value, builder.environment().allocator))
                    }
                    Lit::BigInt(n) => PrimitiveValue::BigInt {
                        value: Str::from_str_in(
                            &n.value.to_string(),
                            &builder.environment().allocator,
                        ),
                        raw: n.raw.as_ref().map(|raw| raw.as_ref().into()),
                    },
                    Lit::Regex(r) => {
                        let mut flags = r.flags.as_bytes().to_vec();
                        flags.sort_unstable();
                        return Ok(InstructionValue::RegExpLiteral {
                            pattern: r.exp.as_ref().into(),
                            flags: Str::from_str_in(
                                std::str::from_utf8(&flags).expect("ASCII regexp flags"),
                                &builder.environment().allocator,
                            ),
                            span: Some(span(r, base)),
                        });
                    }
                    _ => {
                        return Err(frontend_invariant("Unsupported literal"));
                    }
                };
                Ok(InstructionValue::Primitive { value, span: Some(span(lit, base)) })
            }
            Expr::Unary(u) => {
                use swc::UnaryOp;
                let op = match u.op {
                    UnaryOp::Bang => UnaryOperator::LogicalNot,
                    UnaryOp::Minus => UnaryOperator::UnaryNegation,
                    UnaryOp::Plus => UnaryOperator::UnaryPlus,
                    UnaryOp::Tilde => UnaryOperator::BitwiseNot,
                    UnaryOp::TypeOf => UnaryOperator::Typeof,
                    UnaryOp::Void => UnaryOperator::Void,
                    UnaryOp::Delete => {
                        let mut target = &*u.arg;
                        while let Expr::Paren(p) = target {
                            target = &p.expr;
                        }
                        let member = match target {
                            Expr::Member(m) => Property::Member(m, base, false),
                            Expr::SuperProp(m) => Property::Super(m, base),
                            _ => {
                                return react_compiler_core::frontend::invalid_delete(
                                    builder,
                                    span(u, base),
                                );
                            }
                        };
                        return writes::delete(builder, member, span(u, base));
                    }
                };
                flow::unary(builder, op, Self::Node(&u.arg, base), span(u, base))
            }
            Expr::Update(u) => {
                use oxc_syntax::operator::UpdateOperator;
                let op = match u.op {
                    swc::UpdateOp::PlusPlus => UpdateOperator::Increment,
                    swc::UpdateOp::MinusMinus => UpdateOperator::Decrement,
                };
                let id = match super::typescript::unwrap_expression(&u.arg) {
                    Expr::SuperProp(m) => {
                        return writes::update(
                            builder,
                            Property::Super(m, base),
                            op,
                            u.prefix,
                            span(u, base),
                        );
                    }
                    Expr::Member(member) => {
                        return writes::update(
                            builder,
                            Property::Member(member, base, false),
                            op,
                            u.prefix,
                            span(u, base),
                        );
                    }
                    Expr::Ident(id) => id,
                    _ => {
                        return Err(frontend_invariant("Unsupported update target"));
                    }
                };
                flow::update(
                    builder,
                    id.sym.as_ref().into(),
                    span(id, base),
                    builder.scope().resolve(id),
                    op,
                    u.prefix,
                    span(u, base),
                )
            }
            Expr::Assign(a)
                if let swc::AssignTarget::Pat(p) = &a.left
                    && a.op == swc::AssignOp::Assign =>
            {
                let target = super::patterns::Pattern::assignment(p, base)?;
                react_compiler_core::frontend::reassign(builder, target, Self::Node(&a.right, base))
            }
            Expr::Assign(a) if let swc::AssignTarget::Simple(left) = &a.left => {
                use super::typescript::Destination as L;
                use swc::AssignOp as A;
                let target = super::typescript::destination(left, base)
                    .ok_or_else(|| frontend_invariant("Unsupported assignment target"))?;
                let left_span = super::typescript::target_span(left, base);
                let right = Self::Node(&a.right, base);
                let op = match a.op {
                    A::Assign => {
                        return match target {
                            L::Ident(id) if left_span != span(id, base) => {
                                let name = Name {
                                    name: id.sym.as_ref().into(),
                                    span: span(id, base),
                                    symbol: builder.scope().resolve(id),
                                };
                                react_compiler_core::frontend::typed_assignment(
                                    builder, name, left_span, right,
                                )
                            }
                            L::Ident(id) => lower_name_assignment(
                                builder,
                                id.sym.as_ref().into(),
                                span(id, base),
                                id,
                                right,
                            ),
                            L::Member(member) => writes::assign(builder, member, right),
                        };
                    }
                    A::AndAssign | A::OrAssign | A::NullishAssign => {
                        let target = match target {
                            L::Ident(id) => writes::Target::Identifier(Name {
                                name: id.sym.as_ref().into(),
                                span: span(id, base),
                                symbol: builder.scope().resolve(id),
                            }),
                            L::Member(member) => writes::Target::Member(member),
                        };
                        let op = match a.op {
                            A::AndAssign => LogicalOperator::And,
                            A::OrAssign => LogicalOperator::Or,
                            _ => LogicalOperator::Coalesce,
                        };
                        return writes::logical(
                            builder,
                            Some(target),
                            left_span,
                            op,
                            right,
                            span(a, base),
                        );
                    }
                    A::AddAssign => Op::Addition,
                    A::SubAssign => Op::Subtraction,
                    A::MulAssign => Op::Multiplication,
                    A::DivAssign => Op::Division,
                    A::ModAssign => Op::Remainder,
                    A::ExpAssign => Op::Exponential,
                    A::BitAndAssign => Op::BitwiseAnd,
                    A::BitOrAssign => Op::BitwiseOR,
                    A::BitXorAssign => Op::BitwiseXOR,
                    A::LShiftAssign => Op::ShiftLeft,
                    A::RShiftAssign => Op::ShiftRight,
                    A::ZeroFillRShiftAssign => Op::ShiftRightZeroFill,
                };
                match target {
                    L::Ident(id) => flow::compound(
                        builder,
                        id.sym.as_ref().into(),
                        span(id, base),
                        id,
                        op,
                        right,
                        span(a, base),
                    ),
                    L::Member(member) => writes::compound(builder, member, op, right),
                }
            }
            Expr::JSXElement(node) => lower_jsx(builder, Node::Element(node, base, source)),
            Expr::JSXFragment(node) => lower_jsx(builder, Node::Fragment(node, base, source)),
            _ => Err(frontend_invariant("Unsupported frontend expression")),
        }
    }

    fn can_reuse(self, capture_identifiers: bool) -> bool {
        let Self::Node(expr, _) = self else { return false };
        matches!(
            expr,
            Expr::Lit(Lit::Str(_) | Lit::Num(_) | Lit::BigInt(_) | Lit::Bool(_) | Lit::Null(_))
        ) || (!capture_identifiers && matches!(expr, Expr::Ident(_)))
    }

    fn source_span(self) -> Span {
        match self {
            Self::Node(e, b) => span(e, b),
            Self::Super(loc) => loc,
        }
    }

    fn is_chain(self) -> bool {
        matches!(self, Self::Node(Expr::OptChain(_), _))
    }

    fn view(self) -> View<'a, Self> {
        let Self::Node(expr, base) = self else { return View::Other };
        match expr {
            Expr::Ident(id) => View::Identifier(id.sym.as_ref().into(), span(id, base), id),
            Expr::Lit(Lit::Num(n)) => View::Number(n.value, span(n, base)),
            Expr::Bin(b) => {
                let op = match b.op {
                    BinaryOp::Add => Op::Addition,
                    BinaryOp::Sub => Op::Subtraction,
                    BinaryOp::Mul => Op::Multiplication,
                    BinaryOp::Div => Op::Division,
                    BinaryOp::EqEqEq => Op::StrictEquality,
                    BinaryOp::EqEq => Op::Equality,
                    BinaryOp::NotEq => Op::Inequality,
                    BinaryOp::NotEqEq => Op::StrictInequality,
                    BinaryOp::Lt => Op::LessThan,
                    BinaryOp::LtEq => Op::LessEqualThan,
                    BinaryOp::Gt => Op::GreaterThan,
                    BinaryOp::GtEq => Op::GreaterEqualThan,
                    BinaryOp::Mod => Op::Remainder,
                    BinaryOp::Exp => Op::Exponential,
                    BinaryOp::BitAnd => Op::BitwiseAnd,
                    BinaryOp::BitOr => Op::BitwiseOR,
                    BinaryOp::BitXor => Op::BitwiseXOR,
                    BinaryOp::LShift => Op::ShiftLeft,
                    BinaryOp::RShift => Op::ShiftRight,
                    BinaryOp::ZeroFillRShift => Op::ShiftRightZeroFill,
                    BinaryOp::In => Op::In,
                    BinaryOp::InstanceOf => Op::Instanceof,
                    BinaryOp::LogicalOr | BinaryOp::LogicalAnd | BinaryOp::NullishCoalescing => {
                        return View::Other;
                    }
                };
                View::Binary(
                    Self::Node(&b.left, base),
                    op,
                    Self::Node(&b.right, base),
                    span(b, base),
                )
            }
            Expr::TsNonNull(n) => View::NonNull(Self::Node(&n.expr, base)),
            Expr::TsInstantiation(i) => View::Paren(Self::Node(&i.expr, base)),
            Expr::Paren(p) => View::Paren(Self::Node(&p.expr, base)),
            Expr::SuperProp(m) => View::Member(Property::Super(m, base)),
            Expr::Member(m) => View::Member(Property::Member(m, base, false)),
            Expr::Call(c) => {
                let Callee::Expr(e) = &c.callee else { return View::Other };
                View::Call(Call {
                    callee: Self::Node(e, base),
                    args: (&c.args, base),
                    optional: false,
                    span: span(c, base),
                })
            }
            Expr::OptChain(chain) => match &*chain.base {
                OptChainBase::Member(m) => View::Member(Property::Member(m, base, chain.optional)),
                OptChainBase::Call(c) => View::Call(Call {
                    callee: Self::Node(&c.callee, base),
                    args: (&c.args, base),
                    optional: chain.optional,
                    span: span(chain, base),
                }),
            },
            _ => View::Other,
        }
    }
}

impl<'a> Member<'a> for Property<'a> {
    type Expr = Expression<'a>;
    fn object(self) -> Self::Expr {
        match self {
            Self::Member(m, b, _) => Expression::Node(&m.obj, b),
            Self::Super(m, b) => Expression::Super(span(&m.obj, b)),
        }
    }
    fn key(self) -> Key<'a, Self::Expr> {
        match self {
            Self::Member(m, b, _) => match &m.prop {
                MemberProp::Ident(id) => Key::Static(id.sym.as_ref().into(), span(id, b)),
                MemberProp::Computed(c) => Key::Computed(Expression::Node(&c.expr, b)),
                MemberProp::PrivateName(id) => Key::Private(span(id, b)),
            },
            Self::Super(m, b) => match &m.prop {
                swc::SuperProp::Ident(id) => Key::Static(id.sym.as_ref().into(), span(id, b)),
                swc::SuperProp::Computed(c) => Key::Computed(Expression::Node(&c.expr, b)),
            },
        }
    }
    fn optional(self) -> bool {
        matches!(self, Self::Member(_, _, true))
    }
    fn member_span(self) -> Span {
        match self {
            Self::Member(m, b, _) => span(m, b),
            Self::Super(m, b) => span(m, b),
        }
    }
}
