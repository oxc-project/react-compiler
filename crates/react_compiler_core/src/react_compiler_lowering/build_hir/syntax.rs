//! Borrowed views used by expression lowering. The node borrow can be shorter
//! than the arena lifetime 'a. Child expressions, members and argument lists
//! stay in their native representation, including the member-chain worklist.

use oxc_diagnostics::OxcDiagnostic;
use oxc_span::Span;
use oxc_str::Ident;
use oxc_syntax::operator::BinaryOperator;

use super::{HirBuilder, InstructionValue};
use crate::scope::Scopes;

pub type ExprBuilder<'a, 's, E> = HirBuilder<'a, 's, <E as Syntax<'a>>::Scopes<'s>>;

pub trait Syntax<'a>: Copy {
    type Reference: Copy;
    type Scopes<'s>: Scopes<Reference = Self::Reference>
    where
        'a: 's;
    type Member: Member<'a, Expr = Self>;
    type Args: Copy;

    fn source_span(self) -> Span;
    fn can_reuse(self, capture_identifiers: bool) -> bool;
    fn view(self) -> View<'a, Self>;
    fn arguments(args: Self::Args) -> impl Iterator<Item = (Self, Option<Span>)>;

    // SWC marks each link of an optional chain. OXC wraps the whole chain
    // in a separate expression handled by lower_other.
    fn is_chain(self) -> bool {
        false
    }

    // Expressions outside the shared subset still use the frontend's lowerer.
    fn lower_other<'s>(
        self,
        _builder: &mut ExprBuilder<'a, 's, Self>,
    ) -> Result<InstructionValue<'a>, OxcDiagnostic> {
        Err(crate::diagnostics::frontend_invariant("Unsupported frontend expression"))
    }

    fn member(self) -> Option<Self::Member> {
        match self.view() {
            View::Member(m) => Some(m),
            _ => None,
        }
    }
}

pub enum View<'a, E: Syntax<'a>> {
    Identifier(Ident<'a>, Span, E::Reference),
    Number(f64, Span),
    Binary(E, BinaryOperator, E, Span),
    Member(E::Member),
    Call(Call<'a, E>),
    Paren(E),
    NonNull(E),
    Other,
}

pub struct Call<'a, E: Syntax<'a>> {
    pub callee: E,
    pub args: E::Args,
    pub span: Span,
    pub optional: bool,
}

pub trait Member<'a>: Copy {
    type Expr: Syntax<'a, Member = Self>;

    fn object(self) -> Self::Expr;
    fn key(self) -> Key<'a, Self::Expr>;
    fn optional(self) -> bool;
    fn member_span(self) -> Span;
}

pub enum Key<'a, E> {
    Static(Ident<'a>, Span),
    Computed(E),
    Private(Span),
}
