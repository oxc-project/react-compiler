//! Borrowed function headers and bodies for both roots and nested functions.
use super::{
    patterns::{Pattern, parameter},
    scopes::SwcScopes,
    statements::{Stmt, statements},
    syntax::{Expression, span},
};
use oxc_diagnostics::OxcDiagnostic;
use react_compiler_core::diagnostics::frontend_invariant;
use react_compiler_core::frontend::{
    Body, ExprBuilder, Function, FunctionExpressionType as Kind, InstructionValue, Parameter,
    Scopes, function_declaration, lower_body, lower_function_value, patterns::Name,
};
use swc_ecma_ast as swc;

#[derive(Clone, Copy)]
pub enum Root<'a> {
    Declaration(&'a swc::Function, Option<&'a swc::Ident>),
    Expression(&'a swc::FnExpr),
    Arrow(&'a swc::ArrowExpr),
}

// SWC transforms can synthesize nodes or reuse their spans. The boxed
// function and arrow body stay in place until their edits are applied,
// even when the surrounding statement list is rebuilt. Never dereference
// an address or retain it beyond the current traversal and edit batch.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct FunctionKey(usize);

impl FunctionKey {
    pub fn function(f: &swc::Function) -> Self {
        Self(std::ptr::from_ref(f).addr())
    }

    pub fn arrow(a: &swc::ArrowExpr) -> Self {
        Self(std::ptr::from_ref(&*a.body).addr())
    }
}

impl Root<'_> {
    pub fn key(self) -> FunctionKey {
        match self {
            Self::Arrow(a) => FunctionKey::arrow(a),
            Self::Expression(f) => FunctionKey::function(&f.function),
            Self::Declaration(f, _) => FunctionKey::function(f),
        }
    }

    pub fn span(self) -> swc_common::Span {
        match self {
            Self::Arrow(a) => a.span,
            Self::Expression(f) => f.function.span,
            Self::Declaration(f, _) => f.span,
        }
    }

    pub fn diagnostic_span(self, base: u32) -> oxc_span::Span {
        let mut loc = span(&self.span(), base);
        loc.end = match self {
            Self::Declaration(_, Some(id)) => return span(id, base),
            Self::Expression(swc::FnExpr { ident: Some(id), .. }) => return span(id, base),
            Self::Arrow(a) => match &*a.body {
                swc::ArrowFunctionBody::Expr(e) => span(&**e, base).start,
                swc::ArrowFunctionBody::FunctionBody(b) => span(b, base).start + 1,
            },
            Self::Expression(f) => {
                f.function.body.as_ref().map_or(loc.end, |b| span(b, base).start + 1)
            }
            Self::Declaration(f, _) => f.body.as_ref().map_or(loc.end, |b| span(b, base).start + 1),
        };
        loc
    }
    pub fn directives(&self, base: u32) -> impl Iterator<Item = (&str, oxc_span::Span)> + Clone {
        let body = match self {
            Self::Arrow(a) => match &*a.body {
                swc::ArrowFunctionBody::Expr(_) => None,
                swc::ArrowFunctionBody::FunctionBody(b) => Some(b),
            },
            Self::Expression(f) => f.function.body.as_ref(),
            Self::Declaration(f, _) => f.body.as_ref(),
        };
        body.into_iter()
            .flat_map(|b| &b.stmts)
            .map_while(super::statements::directive)
            .filter_map(move |s| Some((s.value.as_str()?, span(s, base))))
    }
}

pub fn arrow<'a>(
    scopes: &SwcScopes<'a>,
    arrow: &'a swc::ArrowExpr,
    base: u32,
) -> Function<
    'a,
    Expression<'a>,
    impl Iterator<Item = Parameter<Pattern<'a>>>,
    impl Iterator<Item = Stmt<'a>>,
> {
    let body = match &*arrow.body {
        swc::ArrowFunctionBody::Expr(e) => Body::Expression(Expression::Node(e, base)),
        swc::ArrowFunctionBody::FunctionBody(b) => {
            Body::Block(statements(&b.stmts, base), span(b, base))
        }
    };
    Function {
        name: None,
        self_symbol: None,
        is_async: arrow.is_async,
        generator: false,
        span: span(arrow, base),
        scope: scopes.function_scope(FunctionKey::arrow(arrow)),
        params: arrow.params.iter().map(move |p| parameter(p, base)),
        body,
    }
}

pub fn regular<'a>(
    scopes: &SwcScopes<'a>,
    f: &'a swc::Function,
    id: Option<&'a swc::Ident>,
    base: u32,
) -> Result<
    Function<
        'a,
        Expression<'a>,
        impl Iterator<Item = Parameter<Pattern<'a>>>,
        impl Iterator<Item = Stmt<'a>>,
    >,
    OxcDiagnostic,
> {
    let b = f.body.as_ref().ok_or_else(|| frontend_invariant("Missing function body"))?;
    let scope = scopes.function_scope(FunctionKey::function(f));
    Ok(Function {
        name: id.map(|id| (id.sym.as_ref().into(), span(id, base))),
        self_symbol: id.and_then(|id| scopes.self_binding(id, scope)),
        is_async: f.is_async,
        generator: f.is_generator,
        span: span(f, base),
        scope,
        params: f.params.iter().map(move |p| parameter(&p.pat, base)),
        body: Body::Block(statements(&b.stmts, base), span(b, base)),
    })
}

pub fn value<'a>(
    builder: &mut ExprBuilder<'a, '_, Expression<'a>>,
    node: Root<'a>,
    base: u32,
) -> Result<InstructionValue<'a>, OxcDiagnostic> {
    let (f, kind) = match node {
        Root::Arrow(a) => {
            let f = arrow(builder.scope(), a, base);
            return lower_function_value(
                builder,
                f.scope,
                f.span,
                None,
                Kind::ArrowFunctionExpression,
                |nested| lower_body(nested, f),
            );
        }
        Root::Expression(e) => (
            regular(builder.scope(), &e.function, e.ident.as_ref(), base)?,
            Kind::FunctionExpression,
        ),
        Root::Declaration(f, id) => {
            (regular(builder.scope(), f, id, base)?, Kind::FunctionDeclaration)
        }
    };
    lower_function_value(builder, f.scope, f.span, f.name, kind, |nested| lower_body(nested, f))
}

pub fn declaration<'a>(
    builder: &mut ExprBuilder<'a, '_, Expression<'a>>,
    decl: &'a swc::FnDecl,
    base: u32,
) -> Result<(), OxcDiagnostic> {
    let id = &decl.ident;
    let result = value(builder, Root::Declaration(&decl.function, Some(id)), base)?;
    let name = Name {
        name: id.sym.as_ref().into(),
        span: span(id, base),
        symbol: builder.scope().resolve(id),
    };
    function_declaration(
        builder,
        builder.scope().function_scope(FunctionKey::function(&decl.function)),
        name,
        span(decl, base),
        result,
    )
}
