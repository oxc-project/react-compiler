use oxc_syntax::operator::BinaryOperator;
use swc_ecma_ast::{
    BinaryOp, Callee, Expr, ExprOrSpread, Lit, MemberExpr, MemberProp, OptChainBase,
};

use crate::lower::{Ir, Key, Lower, Op, Syntax, Value, View};

fn operator(op: BinaryOp) -> BinaryOperator {
    match op {
        BinaryOp::Add => BinaryOperator::Addition,
        BinaryOp::Sub => BinaryOperator::Subtraction,
        BinaryOp::Mul => BinaryOperator::Multiplication,
        BinaryOp::Div => BinaryOperator::Division,
        BinaryOp::EqEqEq => BinaryOperator::StrictEquality,
        _ => panic!("unsupported SWC operator"),
    }
}

fn member(m: &MemberExpr, optional: bool) -> View<'_, &Expr> {
    let key = match &m.prop {
        MemberProp::Ident(id) => Key::Static(id.sym.as_ref()),
        MemberProp::Computed(c) => Key::Computed(c.expr.as_ref()),
        MemberProp::PrivateName(_) => panic!("private name"),
    };
    View::Member(&m.obj, key, optional)
}

impl<'a> Syntax<'a> for &'a Expr {
    type Arg = ExprOrSpread;

    fn argument(arg: &'a Self::Arg) -> Self {
        assert!(arg.spread.is_none(), "spread argument");
        &arg.expr
    }

    #[inline(always)]
    fn view(self) -> View<'a, Self> {
        match self {
            Expr::Ident(id) => View::Name(id.sym.as_ref()),
            Expr::Lit(Lit::Num(n)) => View::Number(n.value),
            Expr::Bin(b) => View::Binary(&b.left, operator(b.op), &b.right),
            Expr::Paren(p) => View::Paren(&p.expr),
            Expr::Member(m) => member(m, false),
            Expr::Call(c) => {
                let Callee::Expr(e) = &c.callee else { panic!("unsupported SWC callee") };
                View::Call(e, &c.args, false)
            }
            Expr::OptChain(chain) => match &*chain.base {
                OptChainBase::Member(m) => member(m, chain.optional),
                OptChainBase::Call(c) => View::Call(&c.callee, &c.args, chain.optional),
            },
            _ => panic!("unsupported SWC expression"),
        }
    }
}

// Same control as the OXC adapter, including the same operator mapping as
// the SWC view. This isolates the abstraction from SWC's representation.
#[derive(Clone, Copy)]
pub struct Direct<'a>(pub &'a Expr);

impl<'a> Lower<'a> for Direct<'a> {
    fn lower(self, ir: &mut Ir<'a>) -> Value {
        match self.0 {
            Expr::Ident(id) => ir.emit(Op::Name(id.sym.as_ref())),
            Expr::Lit(Lit::Num(n)) => ir.emit(Op::Number(n.value)),
            Expr::Bin(b) => ir.binary(Direct(&b.left), operator(b.op), Direct(&b.right)),
            Expr::Paren(p) => ir.finish(Direct(&p.expr)),
            Expr::Member(m) => direct_member(ir, m, false),
            Expr::Call(c) => {
                let Callee::Expr(e) = &c.callee else { panic!("unsupported SWC callee") };
                direct_call(ir, e, &c.args, false)
            }
            Expr::OptChain(chain) => match &*chain.base {
                OptChainBase::Member(m) => direct_member(ir, m, chain.optional),
                OptChainBase::Call(c) => direct_call(ir, &c.callee, &c.args, chain.optional),
            },
            _ => panic!("unsupported SWC expression"),
        }
    }
}

#[inline(always)]
fn direct_member<'a>(ir: &mut Ir<'a>, m: &'a MemberExpr, optional: bool) -> Value {
    let key = match &m.prop {
        MemberProp::Ident(id) => Key::Static(id.sym.as_ref()),
        MemberProp::Computed(c) => Key::Computed(Direct(&c.expr)),
        MemberProp::PrivateName(_) => panic!("private name"),
    };
    ir.member(Direct(&m.obj), key, optional)
}

#[inline(always)]
fn direct_call<'a>(
    ir: &mut Ir<'a>,
    callee: &'a Expr,
    args: &'a [ExprOrSpread],
    optional: bool,
) -> Value {
    ir.call(Direct(callee), args.iter().map(|arg| Direct(<&Expr>::argument(arg))), optional)
}
