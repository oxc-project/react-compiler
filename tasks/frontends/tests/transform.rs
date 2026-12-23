//! Reuse the OXC integration assertions on native SWC output.
#[path = "../../../crates/oxc_react_compiler/tests/common/transform.rs"]
mod cases;
mod common;

const REATTACH_INNER_COMMENTS: bool = true;
use cases::TransformResult;
use oxc_allocator::Allocator;
use oxc_ast::ast::Program;
use oxc_parser::Source;
use oxc_span::SourceType;
use swc_ecma_transforms_base::fixer::fixer;
use swc_react_compiler::options::PluginOptions;

fn transform_source<'a>(
    text: &str,
    ty: SourceType,
    allocator: &'a Allocator,
    options: PluginOptions,
) -> (Program<'a>, TransformResult) {
    common::resolved(text, ty, |mut program, file, unresolved, top, comments| {
        let report = swc_react_compiler::compile(
            &mut program,
            file,
            unresolved,
            top,
            options,
            Some(comments),
        )
        .unwrap();
        let result = TransformResult {
            changed: report.compiled > 0,
            fatal: report.fatal,
            diagnostics: report.diagnostics,
        };
        if result.changed {
            compiler_frontends::bindings::check_bindings(
                "transform",
                &program,
                unresolved,
                top,
                ty.is_typescript(),
            );
        }
        let code = swc_ecma_codegen::to_code_with_comments(
            Some(comments),
            &program.apply(fixer(Some(comments))),
        );
        // Canonicalize printer formatting for the original assertions only.
        let parsed = Source::from_str(allocator.alloc_str(&code), ty, allocator).parse();
        assert!(parsed.diagnostics.is_empty(), "{code}\n{:?}", parsed.diagnostics);
        (parsed.program, result)
    })
}
