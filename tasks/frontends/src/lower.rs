//! The only shared input representation is a view of one node. Children and
//! argument slices still point into the parser's native tree.
use oxc_syntax::operator::BinaryOperator;

pub trait Syntax<'a>: Copy {
    type Arg: 'a;
    fn view(self) -> View<'a, Self>;
    fn argument(arg: &'a Self::Arg) -> Self;
}

pub enum View<'a, E: Syntax<'a>> {
    Name(&'a str),
    Number(f64),
    Binary(E, BinaryOperator, E),
    Member(E, Key<'a, E>, bool),
    Call(E, &'a [E::Arg], bool),
    Paren(E),
    Unsupported,
}

pub enum Key<'a, E> {
    Static(&'a str),
    Computed(E),
}

pub trait Lower<'a>: Copy {
    fn lower(self, ir: &mut Ir<'a>) -> Value;
}

impl<'a, E: Syntax<'a>> Lower<'a> for E {
    fn lower(self, ir: &mut Ir<'a>) -> Value {
        match self.view() {
            View::Name(name) => ir.emit(Op::Name(name)),
            View::Number(n) => ir.emit(Op::Number(n)),
            View::Binary(l, op, r) => ir.binary(l, op, r),
            View::Member(obj, key, optional) => ir.member(obj, key, optional),
            View::Call(callee, args, optional) => {
                ir.call(callee, args.iter().map(E::argument), optional)
            }
            View::Paren(inner) => ir.finish(inner),
            View::Unsupported => panic!("unsupported expression"),
        }
    }
}

// Small expression IR for the experiment. A value's slot is its instruction
// index. Calls consume the last N arguments, including across nested calls.
type Slot = u32;

#[derive(Debug, PartialEq)]
pub enum Op<'a> {
    Name(&'a str),
    Number(f64),
    Binary(Slot, BinaryOperator, Slot),
    Property(Slot, &'a str),
    Computed(Slot, Slot),
    Argument(Slot),
    Call { callee: Slot, receiver: Option<Slot>, argc: usize },
    // On nullish input, set the result to undefined and skip through it.
    Guard { test: Slot, result: Option<Slot> },
}

pub struct Value {
    slot: Slot,
    receiver: Option<Slot>,
    pending: Option<Slot>,
}

#[derive(Default)]
pub struct Ir<'a>(pub Vec<Op<'a>>);

impl<'a> Ir<'a> {
    fn push(&mut self, op: Op<'a>) -> Slot {
        let slot = self.0.len() as Slot;
        self.0.push(op);
        slot
    }

    pub fn emit(&mut self, op: Op<'a>) -> Value {
        Value { slot: self.push(op), receiver: None, pending: None }
    }

    // Thread unresolved guards through the result field until the end of
    // this chain. No side allocation or scan of the chain is necessary.
    fn guard(&mut self, mut value: Value, optional: bool) -> Value {
        if optional {
            value.pending = Some(self.push(Op::Guard { test: value.slot, result: value.pending }));
        }
        value
    }

    // Fix the inlining policy on both sides of the microbenchmark.
    #[inline(always)]
    pub fn finish(&mut self, expr: impl Lower<'a>) -> Value {
        let mut value = expr.lower(self);
        while let Some(index) = value.pending {
            let Op::Guard { result, .. } = &mut self.0[index as usize] else { unreachable!() };
            value.pending = result.replace(value.slot);
        }
        value
    }

    #[inline(always)]
    pub fn binary<E: Lower<'a>>(&mut self, l: E, op: BinaryOperator, r: E) -> Value {
        let left = self.finish(l).slot;
        let right = self.finish(r).slot;
        self.emit(Op::Binary(left, op, right))
    }

    #[inline(always)]
    pub fn member<E: Lower<'a>>(&mut self, obj: E, key: Key<'a, E>, optional: bool) -> Value {
        let obj = obj.lower(self);
        let obj = self.guard(obj, optional);
        let op = match key {
            Key::Static(name) => Op::Property(obj.slot, name),
            Key::Computed(expr) => Op::Computed(obj.slot, self.finish(expr).slot),
        };
        Value { slot: self.push(op), receiver: Some(obj.slot), pending: obj.pending }
    }

    #[inline(always)]
    pub fn call<E: Lower<'a>>(
        &mut self,
        callee: E,
        args: impl ExactSizeIterator<Item = E>,
        optional: bool,
    ) -> Value {
        let callee = callee.lower(self);
        let callee = self.guard(callee, optional);
        let argc = args.len();
        for arg in args {
            let slot = self.finish(arg).slot;
            self.push(Op::Argument(slot));
        }
        let slot = self.push(Op::Call { callee: callee.slot, receiver: callee.receiver, argc });
        Value { slot, receiver: None, pending: callee.pending }
    }
}
