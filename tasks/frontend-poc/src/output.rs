use oxc_allocator::Allocator;
use oxc_parser::Source;
use oxc_span::SourceType;

// SWC's fixer always wraps a default-exported arrow. Only try this
// narrower check after the ordinary, parenthesis-preserving comparison
// failed. The benchmark driver reports each input requiring it.
pub fn same_default_arrow(code: &str, expected: &str, ty: SourceType) -> bool {
    use oxc_ast::ast::{ExportDefaultDeclarationKind, Expression, Statement};
    let arena = Allocator::default();
    let parsed = Source::from_str(code, ty, &arena).parse();
    if !parsed.diagnostics.is_empty() {
        return false;
    }
    for stmt in &parsed.program.body {
        if let Statement::ExportDefaultDeclaration(export) = stmt
            && let ExportDefaultDeclarationKind::ParenthesizedExpression(group) =
                &export.declaration
            && matches!(group.expression, Expression::ArrowFunctionExpression(_))
        {
            // Compare every byte except the two delimiters. Printing the inner
            // arrow again would retain OXC's parenthesized-function flag.
            let start = group.span.start as usize;
            let end = group.span.end as usize;
            let Some(inner) = code[start..end].strip_prefix('(').and_then(|s| s.strip_suffix(')'))
            else {
                return false;
            };
            return expected
                .strip_prefix(&code[..start])
                .and_then(|s| s.strip_suffix(&code[end..]))
                == Some(inner);
        }
    }
    false
}

/// Apply the same post-compiler fixes to the OXC reference when comparing
/// inferred output. SWC also edits untouched expressions, including IIFEs.
pub fn fixed_reference(text: &str, syntax: swc_ecma_parser::Syntax) -> String {
    use swc_common::{FileName, SourceMap};
    use swc_ecma_ast::Program;
    use swc_ecma_parser::parse_file_as_module;
    use swc_ecma_transforms_base::fixer::fixer;
    let map = SourceMap::default();
    let reference = map.new_source_file(FileName::Anon.into(), text.to_owned());
    let mut errors = Vec::new();
    let m =
        parse_file_as_module(&reference, syntax, Default::default(), None, &mut errors).unwrap();
    assert!(errors.is_empty());
    swc_ecma_codegen::to_code(&Program::Module(m).apply(fixer(None)))
}
