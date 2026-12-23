pub mod build_hir;
pub mod find_context_identifiers;
use oxc_ast::ast::*;
use oxc_span::{GetSpan, Span};
pub use react_compiler_core::react_compiler_lowering::{
    convert_binding_kind, hir_builder, identifier_loc_index,
};
/// Represents a reference to a function AST node for lowering.
/// Analogous to TS's `NodePath<t.Function>` / `BabelFn`.
///
/// oxc collapses Babel's `FunctionDeclaration`/`FunctionExpression` into one
/// [`Function`] (discriminated by `r#type`); arrows are separate.
#[derive(Clone, Copy)]
pub enum FunctionNode<'b, 'a> {
    Function(&'b Function<'a>),
    Arrow(&'b ArrowFunctionExpression<'a>),
}

impl FunctionNode<'_, '_> {
    /// The scope the function node creates (its semantic `scope_id` cell).
    pub fn scope_id(&self) -> Option<oxc_syntax::scope::ScopeId> {
        match self {
            FunctionNode::Function(f) => f.scope_id.get(),
            FunctionNode::Arrow(a) => a.scope_id.get(),
        }
    }

    /// A compact source location for diagnostics that do not have a more
    /// specific span of their own.
    ///
    /// Prefer a declared function's name. Anonymous functions and arrows use
    /// only their header, stopping before the body, so a fallback diagnostic
    /// never highlights the entire function.
    pub fn diagnostic_span(&self) -> Span {
        match self {
            FunctionNode::Function(function) => {
                if let Some(id) = &function.id {
                    return id.span;
                }
                let end = function
                    .body
                    .as_ref()
                    .map_or(function.params.span.end, |body| body.span.start.saturating_add(1));
                Span::new(function.span.start, end.min(function.span.end))
            }
            FunctionNode::Arrow(arrow) => {
                let end = arrow.get_expression().map_or_else(
                    || {
                        arrow
                            .get_function_body()
                            .map_or(arrow.params.span.end, |body| body.span.start.saturating_add(1))
                    },
                    |expression| expression.span().start,
                );
                Span::new(arrow.span.start, end.min(arrow.span.end))
            }
        }
    }
}

// The main lower() function - delegates to build_hir
pub use build_hir::lower;
