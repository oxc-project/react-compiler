use super::*;
pub(super) use react_compiler_core::react_compiler_lowering::build_hir::control_flow::*;

#[derive(Clone, Copy)]
pub(super) struct OxcStatement<'b, 'a>(pub &'b oxc::Statement<'a>, pub Option<ScopeId>);

impl<'b, 'a: 'b> Statement<'a> for OxcStatement<'b, 'a> {
    type Expr = OxcExpr<'b, 'a>;

    fn block_span(self) -> Option<Span> {
        source_block_span(self.0)
    }

    fn lower<'s>(
        self,
        builder: &mut ExprBuilder<'a, 's, Self::Expr>,
        label: Option<Ident<'a>>,
    ) -> Result<(), OxcDiagnostic> {
        lower_statement(builder, self.0, label, self.1)
    }
}
