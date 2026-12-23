//! End-to-end OXC parse, semantic analysis, compiler and codegen.
#[path = "common/transform.rs"]
mod cases;

const REATTACH_INNER_COMMENTS: bool = false;
use cases::TransformResult;
use oxc_allocator::Allocator;
use oxc_ast::ast::Program;
use oxc_parser::Source;
use oxc_react_compiler::{CompileResult, PluginOptions, compile};
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;

/// Parse `source_text` then run the compiler in place, returning the
/// (possibly rewritten) program together with the result.
fn transform_source<'a>(
    source_text: &str,
    source_type: SourceType,
    allocator: &'a Allocator,
    options: PluginOptions,
) -> (Program<'a>, TransformResult) {
    let mut program = Source::from_str(source_text, source_type, allocator).parse().program;
    let result = {
        let semantic = SemanticBuilder::new().with_build_nodes(true).build(&program).semantic;
        compile(&program, &semantic, allocator, options)
    };
    let result = match result {
        CompileResult::Success { output, diagnostics } => {
            let changed = output.is_some();
            if let Some(output) = output {
                output.transform(&mut program);
            }
            TransformResult { changed, diagnostics, fatal: false }
        }
        CompileResult::Fatal { diagnostics } => {
            TransformResult { changed: false, diagnostics, fatal: true }
        }
    };
    (program, result)
}
