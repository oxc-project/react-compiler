use super::*;
use crate::scope::ReferenceId;
pub(super) use react_compiler_core::react_compiler_lowering::build_hir::syntax::*;

#[derive(Clone, Copy)]
#[repr(transparent)]
pub(super) struct OxcExpr<'b, 'a>(pub &'b oxc::Expression<'a>);
#[derive(Clone, Copy)]
#[repr(transparent)]
pub(super) struct OxcMember<'b, 'a>(pub &'b oxc::MemberExpression<'a>);

impl<'b, 'a: 'b> Syntax<'a> for OxcExpr<'b, 'a> {
    type Reference = Option<ReferenceId>;
    type Scopes<'s>
        = ScopeResolver<'s>
    where
        'a: 's;
    type Member = OxcMember<'b, 'a>;
    type Args = &'b [oxc::Argument<'a>];

    fn can_reuse(self, capture_identifiers: bool) -> bool {
        use oxc::Expression as Expr;
        matches!(
            self.0,
            Expr::StringLiteral(_)
                | Expr::NumericLiteral(_)
                | Expr::BigIntLiteral(_)
                | Expr::BooleanLiteral(_)
                | Expr::NullLiteral(_)
        ) || (!capture_identifiers && matches!(self.0, Expr::Identifier(_)))
    }

    fn source_span(self) -> Span {
        GetSpan::span(self.0)
    }

    #[inline(always)]
    fn view(self) -> View<'a, Self> {
        use oxc::Expression as Expr;
        match self.0 {
            Expr::Identifier(id) => View::Identifier(id.name, id.span, id.reference_id.get()),
            Expr::NumericLiteral(n) => View::Number(n.value, n.span),
            Expr::BinaryExpression(b) => {
                View::Binary(Self(&b.left), b.operator, Self(&b.right), b.span)
            }
            Expr::StaticMemberExpression(_)
            | Expr::ComputedMemberExpression(_)
            | Expr::PrivateFieldExpression(_) => {
                View::Member(OxcMember(self.0.as_member_expression().unwrap()))
            }
            Expr::CallExpression(c) => View::Call(call(c.as_ref())),
            Expr::ParenthesizedExpression(p) => View::Paren(Self(&p.expression)),
            Expr::TSNonNullExpression(n) => View::NonNull(Self(&n.expression)),
            _ => View::Other,
        }
    }

    fn arguments(args: Self::Args) -> impl Iterator<Item = (Self, Option<Span>)> {
        args.iter().map(|arg| match arg {
            oxc::Argument::SpreadElement(spread) => (Self(&spread.argument), Some(spread.span)),
            _ => (Self(arg.as_expression().expect("non-spread argument is an expression")), None),
        })
    }

    fn lower_other<'s>(
        self,
        builder: &mut ExprBuilder<'a, 's, Self>,
    ) -> Result<InstructionValue<'a>, OxcDiagnostic> {
        super::lower_oxc_expression(builder, self.0)
    }
}

pub(super) fn call<'b, 'a: 'b>(c: &'b oxc::CallExpression<'a>) -> Call<'a, OxcExpr<'b, 'a>> {
    Call { callee: OxcExpr(&c.callee), args: &c.arguments, optional: c.optional, span: c.span }
}

impl<'b, 'a: 'b> Member<'a> for OxcMember<'b, 'a> {
    type Expr = OxcExpr<'b, 'a>;

    fn object(self) -> Self::Expr {
        OxcExpr(oxc::MemberExpression::object(self.0))
    }

    fn key(self) -> Key<'a, Self::Expr> {
        match self.0 {
            oxc::MemberExpression::StaticMemberExpression(m) => {
                Key::Static(m.property.name, m.property.span)
            }
            oxc::MemberExpression::ComputedMemberExpression(m) => {
                Key::Computed(OxcExpr(&m.expression))
            }
            oxc::MemberExpression::PrivateFieldExpression(m) => Key::Private(m.field.span),
        }
    }

    fn optional(self) -> bool {
        oxc::MemberExpression::optional(self.0)
    }

    fn member_span(self) -> Span {
        GetSpan::span(self.0)
    }
}
