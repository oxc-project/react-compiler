use super::*;
use oxc_syntax::operator::{BinaryOperator as Op, LogicalOperator, UpdateOperator};

pub(super) fn js_string(value: oxc_str::JSStr<'_>) -> swc_atoms::Wtf8Atom {
    if let Some(s) = value.as_str() {
        return s.into();
    }
    let units: Vec<_> = value.encode_utf16().collect();
    swc_atoms::wtf8::Wtf8Buf::from_ill_formed_utf16(&units).into()
}

impl<'a> Backend<'a, '_> {
    fn nested(
        &mut self,
        func_id: FunctionId,
        arrow: bool,
        name: Option<Ident<'a>>,
    ) -> Result<Box<Expr>> {
        let func = codegen::nested_function(&self.env.functions[func_id], self.env)?;
        // A closure can reference a declaration that appears later.
        // Give these bindings their enclosing context before entering it.
        for capture in &self.env.functions[func_id].context {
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
            body_scope: ctxt,
            scope: ctxt,
            env: self.env,
            state: self.state.nested(),
            plan: Default::default(),
            factories: Vec::new(),
        };
        let Output { mut body, params, .. } = inner.function(&func, None, None)?;
        self.state.finish_nested(inner.state);
        Ok(if arrow {
            let body = if body.stmts.len() == 1
                && matches!(
                    body.stmts.first(),
                    Some(Stmt::Return(js::ReturnStmt { arg: Some(_), .. }))
                ) {
                let Some(Stmt::Return(js::ReturnStmt { arg: Some(arg), .. })) = body.stmts.pop()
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
        })
    }

    // The shared plan identifies closures that would otherwise retain older
    // renders' contexts. Emit their bodies against fresh factory parameters,
    // then restore the outer contexts for subsequent uses in the component.
    fn closure(
        &mut self,
        func_id: FunctionId,
        arrow: bool,
        name: Option<Ident<'a>>,
        method: Option<&js::PropName>,
    ) -> Result<Box<Expr>> {
        let Some(captures) = self.plan.remove(&func_id) else {
            return self.nested(func_id, arrow, name);
        };
        let mut seen = IdentHashSet::default();
        let mut args = Vec::with_capacity(captures.len());
        let mut slots = Vec::with_capacity(captures.len());
        for capture in captures {
            let decl = self.env.identifiers[capture].declaration_id;
            let local = self.state.name(self.env, capture)?;
            if matches!(self.state.temp.get(&decl), Some(Some(_)))
                || self.state.hoisted_names.contains_key(&decl)
                || !seen.insert(local)
            {
                return self.nested(func_id, arrow, name);
            }
            args.push(self.local(capture)?);
            slots.push(decl);
        }
        let ctxt = self.bindings.fresh();
        for decl in &slots {
            self.bindings.locals[decl.index()].set(ctxt);
        }
        let mut value = self.nested(func_id, arrow, name)?;
        for (decl, arg) in slots.iter().zip(&args) {
            self.bindings.locals[decl.index()].set(arg.ctxt);
        }
        if let Some(key) = method {
            // Returning ({read() { ... }}).read preserves method semantics.
            let Expr::Fn(js::FnExpr { function, .. }) = *value else { unreachable!() };
            let access = match key {
                js::PropName::Ident(id) => js::MemberProp::Ident(id.clone()),
                js::PropName::Str(s) => {
                    js::MemberProp::Computed(computed(Box::new(Expr::Lit(js::Lit::Str(s.clone())))))
                }
                _ => return Err(unsupported("computed method factory")),
            };
            let prop = js::Prop::Method(js::MethodProp { key: key.clone(), function });
            let obj = Expr::Object(js::ObjectLit {
                span: SP,
                props: vec![js::PropOrSpread::Prop(Box::new(prop))],
            });
            value = Box::new(Expr::Member(member(Box::new(obj), access)));
        }
        let inner = &self.env.functions[func_id];
        let hint = inner.id.or(inner.name_hint);
        let name = loop {
            let name = self.env.generate_globally_unique_identifier_name(
                hint.as_deref(),
                Some(self.bindings.names),
            );
            if self.state.unique_identifiers.insert(name) {
                break name;
            }
        };
        let ident = id(&name, self.bindings.helper_scope);
        let params = args.iter().map(|i| js::Param::from(Pat::from(id(&i.sym, ctxt)))).collect();
        let body = js::FunctionBody { span: SP, stmts: vec![self.return_value(value)] };
        self.factories.push(js::FnDecl {
            ident: ident.clone(),
            declare: false,
            function: Box::new(js::Function {
                ctxt,
                params,
                body: Some(body),
                ..Default::default()
            }),
        });
        Ok(call(
            Box::new(Expr::Ident(ident)),
            args.into_iter().map(|i| Box::new(Expr::Ident(i)).into()).collect(),
        ))
    }

    pub(super) fn value(&mut self, value: &ReactiveValue<'a>) -> Result<Box<Expr>> {
        use ReactiveValue as V;
        Ok(match value {
            V::Instruction(i) => {
                let mut expr = self.base(i)?;
                if let Some(span) = i.span() {
                    let span = self.bindings.span(Some(*span));
                    expr.set_span(span);
                    if let Expr::JSXElement(el) = &mut *expr
                        && let InstructionValue::JsxExpression {
                            opening_span,
                            opening_name_span,
                            closing_span,
                            closing_name_span,
                            ..
                        } = i
                    {
                        el.opening.span = self.bindings.span(*opening_span);
                        if let js::JSXElementName::Ident(id) = &mut el.opening.name {
                            id.span = self.bindings.span(*opening_name_span);
                        }
                        if let Some(close) = &mut el.closing {
                            close.span = self.bindings.span(*closing_span);
                            if let js::JSXElementName::Ident(id) = &mut close.name {
                                id.span = self.bindings.span(*closing_name_span);
                            }
                        }
                    }
                }
                expr
            }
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
                                let value = self.local(p.place.identifier)?;
                                if matches!(&key, js::PropName::Ident(k) if k.sym == value.sym) {
                                    js::ObjectPatProp::Assign(js::AssignPatProp {
                                        span: SP,
                                        key: value.into(),
                                        value: None,
                                    })
                                } else {
                                    js::ObjectPatProp::KeyValue(js::KeyValuePatProp {
                                        key,
                                        value: Box::new(value.into()),
                                    })
                                }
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
            I::LoadGlobal { binding, symbol, .. } => {
                Box::new(Expr::Ident(self.bindings.global(&binding.name(), *symbol)))
            }
            I::Primitive { value, .. } => match value {
                PrimitiveValue::Undefined => reference("undefined", self.bindings.unresolved),
                PrimitiveValue::Null => Box::new(Expr::Lit(js::Lit::Null(js::Null { span: SP }))),
                PrimitiveValue::String(s) => {
                    Box::new(Expr::Lit(js::Lit::Str(js_string(*s).into())))
                }
                PrimitiveValue::Boolean(b) => Box::new(Expr::Lit(js::Lit::Bool((*b).into()))),
                PrimitiveValue::Number(n) if n.value().is_infinite() => {
                    let inf = reference("Infinity", self.bindings.unresolved);
                    if n.value().is_sign_negative() {
                        Box::new(Expr::Unary(js::UnaryExpr {
                            span: SP,
                            op: js::UnaryOp::Minus,
                            arg: inf,
                        }))
                    } else {
                        inf
                    }
                }
                PrimitiveValue::Number(n) => number(n.value()),
                PrimitiveValue::BigInt { value, raw } => {
                    Box::new(Expr::Lit(js::Lit::BigInt(js::BigInt {
                        span: SP,
                        value: Box::new(
                            value.as_str().parse().map_err(|_| unsupported("invalid bigint"))?,
                        ),
                        raw: raw.map(|s| s.as_str().into()),
                    })))
                }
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
            I::CallExpression { callee, args, .. } => {
                let expr = call(self.place(callee)?, self.args(args)?);
                self.checked_call(callee.identifier, expr)
            }
            I::MethodCall { property, args, .. } => {
                let callee = self.place(property)?;
                if !matches!(*callee, Expr::Member(_) | Expr::OptChain(_)) {
                    let actual = match *callee {
                        Expr::Ident(_) => "Identifier",
                        Expr::Call(_) => "CallExpression",
                        _ => "Expression",
                    };
                    return Err(react_compiler_core::diagnostics::invalid_method_call_property(
                        actual,
                        property.span,
                    ));
                }
                let expr = call(callee, self.args(args)?);
                self.checked_call(property.identifier, expr)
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
                                let key = self.key(p.key)?;
                                let prop = if matches!(p.property_type, ObjectPropertyType::Method)
                                {
                                    let decl =
                                        self.env.identifiers[p.place.identifier].declaration_id;
                                    let Some(Some(Temp::Method(func))) = self.state.temp.get(&decl)
                                    else {
                                        return Err(unsupported("object method value"));
                                    };
                                    let value = self.closure(*func, false, None, Some(&key))?;
                                    match *value {
                                        Expr::Fn(js::FnExpr { function, .. }) => {
                                            js::Prop::Method(js::MethodProp { key, function })
                                        }
                                        _ => js::Prop::KeyValue(js::KeyValueProp { key, value }),
                                    }
                                } else {
                                    js::Prop::KeyValue(js::KeyValueProp {
                                        key,
                                        value: self.place(&p.place)?,
                                    })
                                };
                                js::PropOrSpread::Prop(Box::new(prop))
                            }
                        })
                    })
                    .collect::<Result<_>>()?;
                Box::new(Expr::Object(js::ObjectLit { span: SP, props }))
            }
            I::FunctionExpression { lowered_func, expr_type, name, name_hint, .. } => {
                let value = self.closure(
                    lowered_func.func,
                    matches!(expr_type, FunctionExpressionType::ArrowFunctionExpression),
                    *name,
                    None,
                )?;
                if self.env.config.enable_name_anonymous_functions
                    && name.is_none()
                    && let Some(hint) = name_hint
                {
                    let key = js::PropName::Str(hint.as_str().into());
                    let prop = js::Prop::KeyValue(js::KeyValueProp { key, value });
                    let object = Expr::Object(js::ObjectLit {
                        span: SP,
                        props: vec![js::PropOrSpread::Prop(Box::new(prop))],
                    });
                    Box::new(Expr::Member(member(
                        Box::new(object),
                        js::MemberProp::Computed(computed(string(hint))),
                    )))
                } else {
                    value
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
            I::JSXText { value, .. } => Box::new(Expr::Lit(js::Lit::Str(js_string(*value).into()))),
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
                        cooked: q.cooked.map(js_string),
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
            I::TypeCastExpression {
                value,
                cast: TypeCast { annotation: SyntaxRef { span: annotation, .. }, satisfies, .. },
                ..
            } => {
                let expr = self.place(value)?;
                let Some(mut type_ann) =
                    self.bindings.scopes.types.borrow_mut().casts.remove(&annotation.start)
                else {
                    if !*satisfies && annotation.source_text(self.bindings.scopes.source) == "const"
                    {
                        return Ok(Box::new(Expr::TsConstAssertion(js::TsConstAssertion {
                            span: SP,
                            expr,
                        })));
                    }
                    return Err(unsupported("missing TypeScript annotation"));
                };
                super::super::typescript::rebind_queries(&mut type_ann, |id| {
                    let identifier = *self.bindings.scopes.types.borrow().bindings.get(id)?;
                    self.local(identifier).ok()
                });
                if *satisfies {
                    Box::new(Expr::TsSatisfies(js::TsSatisfiesExpr { span: SP, expr, type_ann }))
                } else {
                    Box::new(Expr::TsAs(js::TsAsExpr { span: SP, expr, type_ann }))
                }
            }
            I::TSEnumDeclaration { .. } => {
                return Err(unsupported("non-native TypeScript syntax"));
            }
            I::MetaProperty { meta, property, .. } => {
                let kind = match (meta.as_str(), property.as_str()) {
                    ("import", "meta") => js::MetaPropKind::ImportMeta,
                    ("new", "target") => js::MetaPropKind::NewTarget,
                    _ => return Err(unsupported("meta property")),
                };
                Box::new(Expr::MetaProp(js::MetaPropExpr { span: SP, kind }))
            }
            I::StoreLocal { lvalue, value, .. } if lvalue.kind == InstructionKind::Reassign => {
                assignment(self.local(lvalue.place.identifier)?.into(), self.place(value)?)
            }
            I::StoreGlobal { name, value, symbol, .. } => {
                assignment(self.bindings.global(name, *symbol).into(), self.place(value)?)
            }
            I::PropertyDelete { object, property: key, .. } => {
                let expr = Expr::Member(member(self.place(object)?, property(*key, false)));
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
