use super::*;
use oxc_syntax::operator::{BinaryOperator as Op, LogicalOperator, UpdateOperator};

impl<'a> Backend<'a, '_> {
    pub(super) fn value(&mut self, value: &ReactiveValue<'a>) -> Result<Box<Expr>> {
        use ReactiveValue as V;
        Ok(match value {
            V::Instruction(i) => self.base(i)?,
            V::LogicalExpression { operator, left, right } => {
                let op = match operator {
                    LogicalOperator::And => BinaryOp::LogicalAnd,
                    LogicalOperator::Or => BinaryOp::LogicalOr,
                    LogicalOperator::Coalesce => BinaryOp::NullishCoalescing,
                };
                binary(self.value(left)?, op, self.value(right)?)
            }
            V::ConditionalExpression { test, consequent, alternate } => {
                Box::new(Expr::Cond(js::CondExpr {
                    span: SP,
                    test: self.value(test)?,
                    cons: self.value(consequent)?,
                    alt: self.value(alternate)?,
                }))
            }
            V::SequenceExpression { instructions, value, .. } => {
                self.state.hoist_sequence_declarations(self.env, instructions, false);
                let mut exprs = Vec::new();
                for stmt in codegen::sequence(self, instructions, false)?.0.stmts {
                    let Stmt::Expr(e) = stmt else {
                        return Err(unsupported("statement in a value block"));
                    };
                    exprs.push(e.expr);
                }
                let last = self.value(value)?;
                if exprs.is_empty() {
                    return Ok(last);
                }
                exprs.push(last);
                Box::new(Expr::Seq(js::SeqExpr { span: SP, exprs }))
            }
            V::OptionalExpression { value, optional: flag } => {
                let base = match *self.value(value)? {
                    Expr::Member(m) => js::OptChainBase::Member(m),
                    Expr::Call(c) => {
                        let js::Callee::Expr(callee) = c.callee else {
                            return Err(unsupported("optional callee"));
                        };
                        js::OptChainBase::Call(js::OptCall {
                            span: SP,
                            ctxt: c.ctxt,
                            callee,
                            args: c.args,
                            type_args: c.type_args,
                        })
                    }
                    Expr::OptChain(c) => *c.base,
                    _ => return Err(unsupported("optional expression")),
                };
                optional(base, *flag)
            }
        })
    }

    fn args(&mut self, args: &[PlaceOrSpread]) -> Result<Vec<js::ExprOrSpread>> {
        args.iter()
            .map(|arg| {
                Ok(match arg {
                    PlaceOrSpread::Place(p) => self.place(p)?.into(),
                    PlaceOrSpread::Spread(s) => {
                        js::ExprOrSpread { spread: Some(SP), expr: self.place(&s.place)? }
                    }
                })
            })
            .collect()
    }

    fn key(&mut self, key: ObjectPropertyKey<'_>) -> Result<js::PropName> {
        Ok(match key {
            ObjectPropertyKey::Identifier { name, .. } => js::PropName::Ident(name.as_str().into()),
            ObjectPropertyKey::String { name, .. } => js::PropName::Str(name.as_str().into()),
            ObjectPropertyKey::Computed { name, .. } => {
                js::PropName::Computed(computed(self.place(&name)?))
            }
        })
    }

    pub(super) fn pattern(&mut self, p: &Pattern<'_>) -> Result<Pat> {
        Ok(match p {
            Pattern::Array(a) => {
                let elems = a
                    .items
                    .iter()
                    .map(|item| {
                        Ok(match item {
                            ArrayPatternElement::Place(p) => Some(self.binding(p)?),
                            ArrayPatternElement::Spread(s) => Some(rest(self.binding(&s.place)?)),
                            ArrayPatternElement::Hole => None,
                        })
                    })
                    .collect::<Result<_>>()?;
                Pat::Array(js::ArrayPat { elems, span: SP, optional: false, type_ann: None })
            }
            Pattern::Object(o) => {
                let props = o
                    .properties
                    .iter()
                    .map(|prop| {
                        Ok(match prop {
                            ObjectPropertyOrSpread::Property(p) => {
                                let key = self.key(p.key)?;
                                let value = Box::new(self.binding(&p.place)?);
                                js::ObjectPatProp::KeyValue(js::KeyValuePatProp { key, value })
                            }
                            ObjectPropertyOrSpread::Spread(s) => {
                                js::ObjectPatProp::Rest(js::RestPat {
                                    arg: Box::new(self.binding(&s.place)?),
                                    span: SP,
                                    dot3_token: SP,
                                    type_ann: None,
                                })
                            }
                        })
                    })
                    .collect::<Result<_>>()?;
                Pat::Object(js::ObjectPat { props, span: SP, optional: false, type_ann: None })
            }
        })
    }

    fn base(&mut self, i: &InstructionValue<'a>) -> Result<Box<Expr>> {
        use InstructionValue as I;
        Ok(match i {
            I::LoadLocal { place, .. } | I::LoadContext { place, .. } => self.place(place)?,
            I::GetIterator { collection, .. } => self.place(collection)?,
            I::IteratorNext { iterator, .. } => self.place(iterator)?,
            I::NextPropertyOf { value, .. } => self.place(value)?,
            I::LoadGlobal { binding, .. } => {
                Box::new(Expr::Ident(self.bindings.global(&binding.name())))
            }
            I::Primitive { value, .. } => match value {
                PrimitiveValue::Undefined => reference("undefined", self.bindings.unresolved),
                PrimitiveValue::Null => Box::new(Expr::Lit(js::Lit::Null(js::Null { span: SP }))),
                PrimitiveValue::String(s) => {
                    string(s.as_str().ok_or_else(|| unsupported("non-UTF-8 string"))?)
                }
                PrimitiveValue::Boolean(b) => Box::new(Expr::Lit(js::Lit::Bool((*b).into()))),
                PrimitiveValue::Number(n) => number(n.value()),
                PrimitiveValue::BigInt { .. } => return Err(unsupported("bigint")),
            },
            I::BinaryExpression { operator, left, right, .. } => {
                binary(self.place(left)?, binary_op(*operator), self.place(right)?)
            }
            I::UnaryExpression { operator, value, .. } => {
                let op = match operator {
                    UnaryOperator::Minus => js::UnaryOp::Minus,
                    UnaryOperator::Plus => js::UnaryOp::Plus,
                    UnaryOperator::Not => js::UnaryOp::Bang,
                    UnaryOperator::BitwiseNot => js::UnaryOp::Tilde,
                    UnaryOperator::TypeOf => js::UnaryOp::TypeOf,
                    UnaryOperator::Void => js::UnaryOp::Void,
                };
                Box::new(Expr::Unary(js::UnaryExpr { span: SP, op, arg: self.place(value)? }))
            }
            I::PropertyLoad { object, property: key, computed, .. }
            | I::PropertyStore { object, property: key, computed, .. } => {
                let m = member(self.place(object)?, property(*key, *computed));
                if let I::PropertyStore { value, .. } = i {
                    assignment(m.into(), self.place(value)?)
                } else {
                    Box::new(Expr::Member(m))
                }
            }
            I::ComputedLoad { object, property, .. }
            | I::ComputedStore { object, property, .. } => {
                let m = member(
                    self.place(object)?,
                    js::MemberProp::Computed(computed(self.place(property)?)),
                );
                if let I::ComputedStore { value, .. } = i {
                    assignment(m.into(), self.place(value)?)
                } else {
                    Box::new(Expr::Member(m))
                }
            }
            I::CallExpression { callee, args, .. } => call(self.place(callee)?, self.args(args)?),
            I::MethodCall { property, args, .. } => {
                let callee = self.place(property)?;
                if !matches!(*callee, Expr::Member(_) | Expr::OptChain(_)) {
                    return Err(unsupported("detached method"));
                }
                call(callee, self.args(args)?)
            }
            I::NewExpression { callee, args, .. } => Box::new(Expr::New(js::NewExpr {
                callee: self.place(callee)?,
                args: Some(self.args(args)?),
                ..Default::default()
            })),
            I::ArrayExpression { elements, .. } => {
                let elems = elements
                    .iter()
                    .map(|elem| {
                        Ok(match elem {
                            ArrayElement::Place(p) => Some(self.place(p)?.into()),
                            ArrayElement::Spread(s) => Some(js::ExprOrSpread {
                                spread: Some(SP),
                                expr: self.place(&s.place)?,
                            }),
                            ArrayElement::Hole => None,
                        })
                    })
                    .collect::<Result<_>>()?;
                Box::new(Expr::Array(js::ArrayLit { span: SP, elems }))
            }
            I::ObjectExpression { properties, .. } => {
                let props = properties
                    .iter()
                    .map(|prop| {
                        Ok(match prop {
                            ObjectPropertyOrSpread::Spread(s) => {
                                js::PropOrSpread::Spread(js::SpreadElement {
                                    dot3_token: SP,
                                    expr: self.place(&s.place)?,
                                })
                            }
                            ObjectPropertyOrSpread::Property(p) => {
                                if matches!(p.property_type, ObjectPropertyType::Method) {
                                    return Err(unsupported("object method"));
                                }
                                let key = self.key(p.key)?;
                                let value = self.place(&p.place)?;
                                js::PropOrSpread::Prop(Box::new(js::Prop::KeyValue(
                                    js::KeyValueProp { key, value },
                                )))
                            }
                        })
                    })
                    .collect::<Result<_>>()?;
                Box::new(Expr::Object(js::ObjectLit { span: SP, props }))
            }
            I::FunctionExpression { lowered_func, expr_type, name, .. } => {
                let func =
                    codegen::nested_function(&self.env.functions[lowered_func.func], self.env)?;
                // A closure can reference a declaration that appears later.
                // Give these bindings their enclosing context before entering it.
                for capture in &self.env.functions[lowered_func.func].context {
                    let decl = self.env.identifiers[capture.identifier].declaration_id;
                    let slot = &self.bindings.locals[decl.index()];
                    if slot.get() == SyntaxContext::empty() {
                        slot.set(self.scope);
                    }
                }
                let ctxt = self.bindings.fresh();
                if let Some(p) = &func.self_binding {
                    self.set_context(p, self.bindings.fresh());
                }
                let mut inner = Backend {
                    bindings: self.bindings,
                    function: ctxt,
                    scope: ctxt,
                    env: self.env,
                    state: self.state.nested(),
                    single_use: FxHashMap::default(),
                };
                let Output { mut body, params, .. } = inner.function(&func, None)?;
                self.state.finish_nested(inner.state);
                if matches!(expr_type, FunctionExpressionType::ArrowFunctionExpression) {
                    let body = if body.stmts.len() == 1
                        && matches!(
                            body.stmts.first(),
                            Some(Stmt::Return(js::ReturnStmt { arg: Some(_), .. }))
                        ) {
                        let Some(Stmt::Return(js::ReturnStmt { arg: Some(arg), .. })) =
                            body.stmts.pop()
                        else {
                            unreachable!()
                        };
                        js::ArrowFunctionBody::Expr(arg)
                    } else {
                        js::ArrowFunctionBody::FunctionBody(body)
                    };
                    Box::new(Expr::Arrow(js::ArrowExpr {
                        ctxt,
                        params,
                        body: Box::new(body),
                        is_async: func.is_async,
                        ..Default::default()
                    }))
                } else {
                    let ident = match &func.self_binding {
                        Some(p) => Some(self.local(p.identifier)?),
                        None => name.map(|n| id(&n, self.bindings.fresh())),
                    };
                    let function = js::Function {
                        ctxt,
                        params: params.into_iter().map(Into::into).collect(),
                        body: Some(body),
                        is_async: func.is_async,
                        is_generator: func.generator,
                        ..Default::default()
                    };
                    Box::new(Expr::Fn(js::FnExpr { ident, function: Box::new(function) }))
                }
            }
            I::JsxExpression { tag, props, children, .. } => {
                self.jsx(tag, props, children.as_ref().map(|v| v.as_slice()))?
            }
            I::JsxFragment { children, .. } => Box::new(Expr::JSXFragment(js::JSXFragment {
                children: self.children(children)?,
                span: SP,
                opening: js::JSXOpeningFragment { span: SP },
                closing: js::JSXClosingFragment { span: SP },
            })),
            I::JSXText { value, .. } => {
                string(value.as_str().ok_or_else(|| unsupported("non-UTF-8 JSX"))?)
            }
            I::Await { value, .. } => {
                Box::new(Expr::Await(js::AwaitExpr { span: SP, arg: self.place(value)? }))
            }
            I::RegExpLiteral { pattern, flags, .. } => {
                Box::new(Expr::Lit(js::Lit::Regex(js::Regex {
                    span: SP,
                    exp: pattern.as_str().into(),
                    flags: flags.as_str().into(),
                })))
            }
            I::TemplateLiteral { quasis, subexprs, .. }
            | I::TaggedTemplateExpression { quasis, subexprs, .. } => {
                let exprs = subexprs.iter().map(|p| self.place(p)).collect::<Result<_>>()?;
                let quasis = quasis
                    .iter()
                    .enumerate()
                    .map(|(index, q)| js::TplElement {
                        span: SP,
                        tail: index + 1 == quasis.len(),
                        raw: q.raw.as_str().into(),
                        cooked: q.cooked.and_then(|v| v.as_str().map(Into::into)),
                    })
                    .collect();
                let tpl = js::Tpl { span: SP, exprs, quasis };
                if let I::TaggedTemplateExpression { tag, .. } = i {
                    Box::new(Expr::TaggedTpl(js::TaggedTpl {
                        tag: self.place(tag)?,
                        tpl: Box::new(tpl),
                        ..Default::default()
                    }))
                } else {
                    Box::new(Expr::Tpl(tpl))
                }
            }
            I::PrefixUpdateLocal { lvalue: value, operation, .. }
            | I::PrefixUpdateContext { lvalue: value, operation, .. }
            | I::PostfixUpdateLocal { lvalue: value, operation, .. }
            | I::PostfixUpdateContext { lvalue: value, operation, .. } => {
                let prefix =
                    matches!(i, I::PrefixUpdateLocal { .. } | I::PrefixUpdateContext { .. });
                let op = match operation {
                    UpdateOperator::Increment => js::UpdateOp::PlusPlus,
                    UpdateOperator::Decrement => js::UpdateOp::MinusMinus,
                };
                Box::new(Expr::Update(js::UpdateExpr {
                    span: SP,
                    op,
                    prefix,
                    arg: self.place(value)?,
                }))
            }
            I::ObjectMethod { .. } => return Err(unsupported("object method")),
            I::TypeCastExpression { .. } | I::TSEnumDeclaration { .. } => {
                return Err(unsupported("preserved TypeScript syntax"));
            }
            I::MetaProperty { meta, property, .. } => {
                let kind = match (meta.as_str(), property.as_str()) {
                    ("import", "meta") => js::MetaPropKind::ImportMeta,
                    ("new", "target") => js::MetaPropKind::NewTarget,
                    _ => return Err(unsupported("meta property")),
                };
                Box::new(Expr::MetaProp(js::MetaPropExpr { span: SP, kind }))
            }
            I::StoreGlobal { name, value, .. } => {
                assignment(self.bindings.global(name).into(), self.place(value)?)
            }
            I::PropertyDelete { object, property: key, .. } => {
                let expr = Expr::Member(member(self.place(object)?, property(*key, true)));
                Box::new(Expr::Unary(js::UnaryExpr {
                    span: SP,
                    op: js::UnaryOp::Delete,
                    arg: Box::new(expr),
                }))
            }
            I::ComputedDelete { object, property, .. } => {
                let expr = Expr::Member(member(
                    self.place(object)?,
                    js::MemberProp::Computed(computed(self.place(property)?)),
                ));
                Box::new(Expr::Unary(js::UnaryExpr {
                    span: SP,
                    op: js::UnaryOp::Delete,
                    arg: Box::new(expr),
                }))
            }
            _ => return Err(unsupported("instruction")),
        })
    }
}

fn binary_op(op: Op) -> BinaryOp {
    match op {
        Op::Addition => BinaryOp::Add,
        Op::Subtraction => BinaryOp::Sub,
        Op::Multiplication => BinaryOp::Mul,
        Op::Division => BinaryOp::Div,
        Op::StrictEquality => BinaryOp::EqEqEq,
        Op::Equality => BinaryOp::EqEq,
        Op::Inequality => BinaryOp::NotEq,
        Op::StrictInequality => BinaryOp::NotEqEq,
        Op::LessThan => BinaryOp::Lt,
        Op::LessEqualThan => BinaryOp::LtEq,
        Op::GreaterThan => BinaryOp::Gt,
        Op::GreaterEqualThan => BinaryOp::GtEq,
        Op::Remainder => BinaryOp::Mod,
        Op::Exponential => BinaryOp::Exp,
        Op::BitwiseAnd => BinaryOp::BitAnd,
        Op::BitwiseOR => BinaryOp::BitOr,
        Op::BitwiseXOR => BinaryOp::BitXor,
        Op::ShiftLeft => BinaryOp::LShift,
        Op::ShiftRight => BinaryOp::RShift,
        Op::ShiftRightZeroFill => BinaryOp::ZeroFillRShift,
        Op::In => BinaryOp::In,
        Op::Instanceof => BinaryOp::InstanceOf,
    }
}
