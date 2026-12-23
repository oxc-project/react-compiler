//! Borrow SWC patterns, including shorthand properties which have no Pat node.
use super::{
    aggregates::key,
    syntax::{Expression, span},
};
use oxc_diagnostics::OxcDiagnostic;
use oxc_span::Span;
use react_compiler_core::diagnostics::frontend_invariant;
use react_compiler_core::frontend::{
    ExprBuilder, ObjectPropertyKey, Parameter, Place, Scopes, expression_value,
    patterns::{Assignment, Field, Item, Name, Target},
    syntax_diagnostics as diag,
};
use swc_ecma_ast as swc;

#[derive(Clone, Copy)]
enum Node<'a> {
    Ident(&'a swc::Ident),
    Indirect(&'a swc::Ident),
    Array(&'a swc::ArrayPat),
    Object(&'a swc::ObjectPat),
    Default(&'a swc::AssignPatProp),
    Pattern(&'a swc::Pat),
}

#[derive(Clone, Copy)]
pub struct Pattern<'a>(Node<'a>, u32);

// SWC can exclude the dots from RestPat.span in arrows and assignment targets.
fn rest_span(r: &swc::RestPat, base: u32) -> Span {
    Span::new(
        span(&r.dot3_token, base).start,
        r.type_ann.as_ref().map_or_else(|| span(&*r.arg, base).end, |t| span(t, base).end),
    )
}

pub fn parameter(p: &swc::Pat, base: u32) -> Parameter<Pattern<'_>> {
    match p {
        swc::Pat::Assign(a)
            if matches!(&*a.right, swc::Expr::JSXElement(_) | swc::Expr::JSXFragment(_)) =>
        {
            Parameter::JsxDefault(Pattern::new(&a.left, base), Pattern::new(p, base), span(a, base))
        }
        swc::Pat::Rest(r) => Parameter::Rest(Pattern::new(&r.arg, base), rest_span(r, base)),
        _ => Parameter::Pattern(Pattern::new(p, base)),
    }
}

impl<'a> Pattern<'a> {
    pub fn new(p: &'a swc::Pat, base: u32) -> Self {
        match p {
            swc::Pat::Array(a) => Self(Node::Array(a), base),
            swc::Pat::Object(o) => Self(Node::Object(o), base),
            swc::Pat::Ident(id) => Self(Node::Ident(&id.id), base),
            swc::Pat::Expr(e)
                if let swc::Expr::Ident(id) = super::typescript::unwrap_expression(e) =>
            {
                Self(Node::Ident(id), base)
            }
            _ => Self(Node::Pattern(p), base),
        }
    }

    pub fn assignment(p: &'a swc::AssignTargetPat, base: u32) -> Result<Self, OxcDiagnostic> {
        Ok(Self(
            match p {
                swc::AssignTargetPat::Array(a) => Node::Array(a),
                swc::AssignTargetPat::Object(o) => Node::Object(o),
                _ => {
                    return Err(frontend_invariant("Invalid assignment target"));
                }
            },
            base,
        ))
    }

    fn indirect(self, force: bool) -> Self {
        if force && let Node::Ident(id) = self.0 {
            return Self(Node::Indirect(id), self.1);
        }
        self
    }

    fn force_temporaries(
        self,
        builder: &mut ExprBuilder<'a, '_, Expression<'a>>,
        assignment: Assignment,
    ) -> Result<bool, OxcDiagnostic> {
        use swc::{ObjectPatProp as Prop, Pat};
        if !assignment.is_reassignment() {
            return Ok(false);
        }
        let mut direct = |id: &'a swc::Ident, shorthand| {
            let name = Self(Node::Ident(id), self.1).identifier(builder).unwrap();
            assignment.direct_target(builder, name, shorthand)
        };
        match self.0 {
            Node::Array(a) => {
                if matches!(a.elems.last(), Some(Some(Pat::Rest(_)))) {
                    return Ok(true);
                }
                for element in &a.elems {
                    let Some(pat) = element else { return Ok(true) };
                    let Node::Ident(id) = Self::new(pat, self.1).0 else { return Ok(true) };
                    if !direct(id, false)? {
                        return Ok(true);
                    }
                }
            }
            Node::Object(o) => {
                if matches!(o.props.last(), Some(Prop::Rest(_))) {
                    return Ok(true);
                }
                for prop in &o.props {
                    let local = match prop {
                        Prop::Assign(p) if p.value.is_none() => direct(&p.key.id, true)?,
                        Prop::KeyValue(p)
                            if let Node::Ident(id) = Self::new(&p.value, self.1).0 =>
                        {
                            direct(id, false)?
                        }
                        _ => false,
                    };
                    if !local {
                        return Ok(true);
                    }
                }
            }
            _ => {}
        }
        Ok(false)
    }
}

// Conservatively admit the subset known to pass OXC's reorderability check.
fn reorderable<'a>(
    expr: &'a swc::Expr,
    scopes: &super::scopes::SwcScopes<'a>,
    locals: bool,
) -> bool {
    use swc::{Expr, Prop, PropOrSpread};
    let check = |expr| reorderable(expr, scopes, locals);
    let global =
        |id| scopes.resolve(id).is_none_or(|s| scopes.symbol_scope(s) == scopes.program_scope());
    match super::typescript::unwrap_expression(expr) {
        Expr::Ident(id) => locals || global(id),
        Expr::Lit(_) => true,
        Expr::Unary(u) => {
            matches!(u.op, swc::UnaryOp::Bang | swc::UnaryOp::Plus | swc::UnaryOp::Minus)
                && check(&u.arg)
        }
        Expr::Cond(c) => check(&c.test) && check(&c.cons) && check(&c.alt),
        Expr::Bin(b)
            if matches!(
                b.op,
                swc::BinaryOp::LogicalAnd
                    | swc::BinaryOp::LogicalOr
                    | swc::BinaryOp::NullishCoalescing
            ) =>
        {
            check(&b.left) && check(&b.right)
        }
        Expr::Arrow(a) => match &*a.body {
            swc::ArrowFunctionBody::Expr(e) => reorderable(e, scopes, false),
            swc::ArrowFunctionBody::FunctionBody(body) => body.stmts.is_empty(),
        },
        Expr::New(n) => {
            check(&n.callee)
                && n.args.iter().flatten().all(|a| a.spread.is_none() && check(&a.expr))
        }
        Expr::Call(c) => {
            matches!(&c.callee, swc::Callee::Expr(e) if check(e))
                && c.args.iter().all(|arg| arg.spread.is_none() && check(&arg.expr))
        }
        Expr::Member(m) => {
            let mut root = &*m.obj;
            while let Expr::Member(member) = root {
                root = &member.obj;
            }
            matches!(root, Expr::Ident(id) if global(id))
        }
        Expr::Array(a) => {
            a.elems.iter().all(|e| e.as_ref().is_some_and(|v| v.spread.is_none() && check(&v.expr)))
        }
        Expr::Object(o) => o.props.iter().all(|p| match p {
            PropOrSpread::Prop(p) => match &**p {
                Prop::Shorthand(id) => locals || global(id),
                Prop::KeyValue(kv) => {
                    !matches!(kv.key, swc::PropName::Computed(_)) && check(&kv.value)
                }
                _ => false,
            },
            _ => false,
        }),
        _ => false,
    }
}

// OXC reports unsafe defaults and case tests, then still lowers them.
// Arrow diagnostics highlight just the function header.
pub fn lower_reorderable<'a>(
    builder: &mut ExprBuilder<'a, '_, Expression<'a>>,
    expr: &'a swc::Expr,
    base: u32,
) -> Result<Place, OxcDiagnostic> {
    use swc::Expr;
    if !reorderable(expr, builder.scope(), true) {
        let mut loc = span(expr, base);
        let kind = match expr {
            Expr::Arrow(a) => {
                loc.end = match &*a.body {
                    swc::ArrowFunctionBody::Expr(e) => span(&**e, base).start,
                    swc::ArrowFunctionBody::FunctionBody(b) => span(b, base).start + 1,
                };
                "ArrowFunctionExpression"
            }
            Expr::Call(c) if matches!(c.callee, swc::Callee::Import(_)) => "Import",
            Expr::Call(_) => "CallExpression",
            Expr::Update(_) => "UpdateExpression",
            Expr::Member(_) | Expr::SuperProp(_) => "MemberExpression",
            Expr::OptChain(_) => "OptionalMemberExpression",
            Expr::Assign(_) => "AssignmentExpression",
            Expr::Seq(_) => "SequenceExpression",
            Expr::New(_) => "NewExpression",
            Expr::Tpl(_) => "TemplateLiteral",
            Expr::TaggedTpl(_) => "TaggedTemplateExpression",
            Expr::Array(_) => "ArrayExpression",
            Expr::Object(_) => "ObjectExpression",
            Expr::TsAs(_) => "TSAsExpression",
            Expr::TsSatisfies(_) => "TSSatisfiesExpression",
            Expr::TsNonNull(_) => "TSNonNullExpression",
            Expr::TsTypeAssertion(_) => "TSTypeAssertion",
            Expr::TsInstantiation(_) => "TSInstantiationExpression",
            Expr::Paren(_) => "ParenthesizedExpression",
            Expr::Bin(b)
                if matches!(
                    b.op,
                    swc::BinaryOp::LogicalOr
                        | swc::BinaryOp::LogicalAnd
                        | swc::BinaryOp::NullishCoalescing
                ) =>
            {
                "LogicalExpression"
            }
            Expr::Bin(_) => "BinaryExpression",
            Expr::Unary(_) => "UnaryExpression",
            Expr::Cond(_) => "ConditionalExpression",
            Expr::Fn(f) => {
                if let Some(id) = &f.ident {
                    loc = span(id, base);
                } else if let Some(body) = &f.function.body {
                    loc.end = span(body, base).start + 1;
                }
                "FunctionExpression"
            }
            Expr::This(_) => "ThisExpression",
            Expr::MetaProp(_) => "MetaProperty",
            Expr::Class(_) => "ClassExpression",
            Expr::Await(_) => "AwaitExpression",
            Expr::Yield(_) => "YieldExpression",
            Expr::JSXElement(_) => "JSXElement",
            Expr::JSXFragment(_) => "JSXFragment",
            Expr::TsConstAssertion(a) if span(&*a.expr, base).start == loc.start => {
                "TSAsExpression"
            }
            Expr::TsConstAssertion(_) => "TSTypeAssertion",
            _ => {
                return Err(frontend_invariant("Invalid default or case test"));
            }
        };
        react_compiler_core::frontend::unsafe_reorderable(builder, kind, loc)?;
    }
    expression_value(builder, Expression::Node(expr, base))
}

impl<'a> Target<'a> for Pattern<'a> {
    type Expr = Expression<'a>;
    fn loc(self) -> Span {
        match self.0 {
            Node::Ident(id) | Node::Indirect(id) => span(id, self.1),
            Node::Object(o) => span(o, self.1),
            Node::Array(a) => span(a, self.1),
            Node::Default(p) => span(p, self.1),
            Node::Pattern(p) => span(p, self.1),
        }
    }

    fn identifier<'s>(self, builder: &ExprBuilder<'a, 's, Self::Expr>) -> Option<Name<'a>> {
        let Node::Ident(id) = self.0 else { return None };
        Some(Name {
            name: id.sym.as_ref().into(),
            span: super::typescript::identifier_span(self.loc(), builder.scope().source),
            symbol: builder.scope().resolve(id),
        })
    }

    fn lower<'s>(
        self,
        builder: &mut ExprBuilder<'a, 's, Self::Expr>,
        assignment: Assignment,
    ) -> Result<Option<Place>, OxcDiagnostic> {
        use swc::{ObjectPatProp as Prop, Pat};
        let Self(node, base) = self;
        let force = self.force_temporaries(builder, assignment)?;
        let default = |builder: &mut ExprBuilder<'a, 's, Self::Expr>, left, expr: &'a swc::Expr| {
            assignment
                .default_value(builder, self.loc(), left, |b| lower_reorderable(b, expr, base))
        };
        match node {
            Node::Indirect(id) => Self(Node::Ident(id), base).lower(builder, assignment),
            Node::Ident(_) => assignment.name(builder, self.identifier(builder).unwrap()),
            Node::Default(p) => {
                default(builder, Self(Node::Ident(&p.key.id), base), p.value.as_deref().unwrap())
            }
            Node::Pattern(Pat::Expr(expr)) => match super::typescript::unwrap_expression(expr) {
                swc::Expr::Member(m) => {
                    assignment.member(builder, super::syntax::Property::Member(m, base, false))
                }
                swc::Expr::SuperProp(m) => {
                    assignment.member(builder, super::syntax::Property::Super(m, base))
                }
                swc::Expr::Ident(id) => Self(Node::Ident(id), base).lower(builder, assignment),
                _ => Err(frontend_invariant("Invalid assignment pattern")),
            },
            Node::Pattern(Pat::Assign(p)) => default(builder, Self::new(&p.left, base), &p.right),
            Node::Array(a) => assignment.array(
                builder,
                super::typescript::pattern_span(
                    self.loc(),
                    a.type_ann.as_deref(),
                    a.elems.iter().rev().flatten().next(),
                    base,
                    builder.scope().source,
                    ']',
                ),
                a.elems.iter().map(|elem| match elem {
                    None => Item::Hole,
                    Some(Pat::Rest(r)) => {
                        Item::Rest(Self::new(&r.arg, base).indirect(force), rest_span(r, base))
                    }
                    Some(p) => Item::Value(Self::new(p, base).indirect(force)),
                }),
            ),
            Node::Object(o) => assignment.object(
                builder,
                super::typescript::pattern_span(
                    self.loc(),
                    o.type_ann.as_deref(),
                    o.props.last(),
                    base,
                    builder.scope().source,
                    '}',
                ),
                o.props.iter(),
                |b, prop| {
                    Ok(Some(match prop {
                        Prop::Rest(r) => {
                            let loc = rest_span(r, base);
                            if !matches!(Self::new(&r.arg, base).0, Node::Ident(_)) {
                                let kind = match &*r.arg {
                                    Pat::Array(_) => "ArrayPattern",
                                    Pat::Object(_) => "ObjectPattern",
                                    Pat::Expr(e)
                                        if matches!(
                                            &**e,
                                            swc::Expr::Member(_) | swc::Expr::SuperProp(_)
                                        ) =>
                                    {
                                        "MemberExpression"
                                    }
                                    _ => "unknown",
                                };
                                b.record_error(diag::unsupported_object_pattern_rest(kind, loc))?;
                                return Ok(None);
                            }
                            Field::Rest(Self::new(&r.arg, base).indirect(force), loc)
                        }
                        Prop::KeyValue(kv) => {
                            if let swc::PropName::Computed(k) = &kv.key
                                && !matches!(&*k.expr, swc::Expr::Lit(swc::Lit::Str(_)))
                            {
                                let loc = span(kv, base);
                                b.record_error(if assignment.is_reassignment() {
                                    diag::computed_assignment(loc)
                                } else {
                                    diag::computed_binding(loc)
                                })?;
                                return Ok(None);
                            }
                            Field::Value(
                                key(b, &kv.key, base)?,
                                Self::new(&kv.value, base).indirect(force),
                            )
                        }
                        Prop::Assign(p) => {
                            let id = &p.key.id;
                            let key = ObjectPropertyKey::Identifier {
                                name: id.sym.as_ref().into(),
                                span: Some(span(id, base)),
                            };
                            let node =
                                if p.value.is_some() { Node::Default(p) } else { Node::Ident(id) };
                            Field::Value(key, Self(node, base).indirect(force))
                        }
                    }))
                },
            ),
            _ => Err(frontend_invariant("Invalid binding pattern")),
        }
    }
}

// OXC reports every plain binding in a destructured catch, skipping
// assignment patterns and their initializers entirely.
pub fn report_catch_pattern<'a>(
    builder: &mut ExprBuilder<'a, '_, Expression<'a>>,
    pattern: &swc::Pat,
    base: u32,
) -> Result<(), OxcDiagnostic> {
    use swc::{ObjectPatProp as Prop, Pat};
    enum Entry<'a> {
        Pattern(&'a Pat),
        Name(&'a swc::Ident),
    }
    let mut stack = vec![Entry::Pattern(pattern)];
    while let Some(entry) = stack.pop() {
        match entry {
            Entry::Name(id) => builder.record_error(diag::catch_binding(span(id, base)))?,
            Entry::Pattern(Pat::Ident(id)) => stack.push(Entry::Name(&id.id)),
            Entry::Pattern(Pat::Array(a)) => {
                stack.extend(a.elems.iter().rev().flatten().map(Entry::Pattern))
            }
            Entry::Pattern(Pat::Rest(r)) => stack.push(Entry::Pattern(&r.arg)),
            Entry::Pattern(Pat::Object(o)) => {
                stack.extend(o.props.iter().rev().filter_map(|p| match p {
                    Prop::Rest(r) => Some(Entry::Pattern(&r.arg)),
                    Prop::KeyValue(kv) => Some(Entry::Pattern(&kv.value)),
                    Prop::Assign(a) if a.value.is_none() => Some(Entry::Name(&a.key.id)),
                    _ => None,
                }))
            }
            _ => {}
        }
    }
    Ok(())
}
