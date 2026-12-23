use oxc_ast::ast::{Argument, ChainElement, Expression};

use crate::lower::{Ir, Key, Lower, Op, Syntax, Value, View};

type Expr<'a> = &'a Expression<'a>;

impl<'a> Syntax<'a> for Expr<'a> {
    type Arg = Argument<'a>;

    fn argument(arg: &'a Self::Arg) -> Self {
        arg.as_expression().expect("spread argument")
    }

    #[inline(always)]
    fn view(self) -> View<'a, Self> {
        match self {
            Expression::Identifier(id) => View::Name(id.name.as_str()),
            Expression::NumericLiteral(n) => View::Number(n.value),
            Expression::BinaryExpression(b) => View::Binary(&b.left, b.operator, &b.right),
            Expression::ParenthesizedExpression(p) => View::Paren(&p.expression),
            Expression::CallExpression(c) => View::Call(&c.callee, &c.arguments, c.optional),
            Expression::StaticMemberExpression(m) => {
                View::Member(&m.object, Key::Static(m.property.name.as_str()), m.optional)
            }
            Expression::ComputedMemberExpression(m) => {
                View::Member(&m.object, Key::Computed(&m.expression), m.optional)
            }
            Expression::ChainExpression(chain) => match &chain.expression {
                ChainElement::CallExpression(c) => View::Call(&c.callee, &c.arguments, c.optional),
                ChainElement::StaticMemberExpression(m) => {
                    View::Member(&m.object, Key::Static(m.property.name.as_str()), m.optional)
                }
                ChainElement::ComputedMemberExpression(m) => {
                    View::Member(&m.object, Key::Computed(&m.expression), m.optional)
                }
                _ => View::Unsupported,
            },
            _ => View::Unsupported,
        }
    }
}

// Control: dispatch directly from native OXC matches into the same IR
// builder. No View, no second match, identical output and allocation policy.
#[derive(Clone, Copy)]
pub struct Direct<'a>(pub Expr<'a>);

impl<'a> Lower<'a> for Direct<'a> {
    fn lower(self, ir: &mut Ir<'a>) -> Value {
        match self.0 {
            Expression::Identifier(id) => ir.emit(Op::Name(id.name.as_str())),
            Expression::NumericLiteral(n) => ir.emit(Op::Number(n.value)),
            Expression::BinaryExpression(b) => {
                ir.binary(Direct(&b.left), b.operator, Direct(&b.right))
            }
            Expression::ParenthesizedExpression(p) => ir.finish(Direct(&p.expression)),
            Expression::CallExpression(c) => call(ir, c),
            Expression::StaticMemberExpression(m) => {
                ir.member(Direct(&m.object), Key::Static(m.property.name.as_str()), m.optional)
            }
            Expression::ComputedMemberExpression(m) => {
                ir.member(Direct(&m.object), Key::Computed(Direct(&m.expression)), m.optional)
            }
            Expression::ChainExpression(chain) => match &chain.expression {
                ChainElement::CallExpression(c) => call(ir, c),
                ChainElement::StaticMemberExpression(m) => {
                    ir.member(Direct(&m.object), Key::Static(m.property.name.as_str()), m.optional)
                }
                ChainElement::ComputedMemberExpression(m) => {
                    ir.member(Direct(&m.object), Key::Computed(Direct(&m.expression)), m.optional)
                }
                _ => panic!("unsupported OXC chain"),
            },
            _ => panic!("unsupported OXC expression"),
        }
    }
}

fn call<'a>(ir: &mut Ir<'a>, c: &'a oxc_ast::ast::CallExpression<'a>) -> Value {
    ir.call(
        Direct(&c.callee),
        c.arguments.iter().map(|arg| Direct(Expr::argument(arg))),
        c.optional,
    )
}
