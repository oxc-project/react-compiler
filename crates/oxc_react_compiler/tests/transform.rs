//! End-to-end OXC parse, semantic analysis, compiler and codegen.
use oxc_allocator::Allocator;
use oxc_ast::ast::Program;
use oxc_ast::ast::{ModuleExportName, Statement};
use oxc_codegen::Codegen;
use oxc_parser::Source;
use oxc_react_compiler::{CompileResult, PluginOptions, compile};
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;
use react_compiler_test_support::transform::TransformResult;

/// Parse `source_text` then run the compiler in place, returning the
/// (possibly rewritten) program together with the result.
fn compile_source<'a>(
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
    let (changed, diagnostics, fatal) = match result {
        CompileResult::Success { output, diagnostics } => {
            let changed = output.is_some();
            if let Some(output) = output {
                output.transform(&mut program);
            }
            (changed, diagnostics, false)
        }
        CompileResult::Fatal { diagnostics } => (false, diagnostics, true),
    };
    let code = Codegen::new().build(&program).code;
    (program, TransformResult { code, changed, diagnostics, fatal })
}

react_compiler_test_support::transform_tests!(
    transform_source,
    run_lint_messages,
    reattach_inner_comments = false
);

fn transform_source(text: &str, ty: SourceType, options: PluginOptions) -> TransformResult {
    compile_source(text, ty, &Allocator::default(), options).1
}

#[test]
fn local_reexport_keeps_its_import_binding() {
    let allocator = Allocator::default();
    let (program, result) = compile_source(
        react_compiler_test_support::transform::LOCAL_REEXPORT,
        SourceType::tsx(),
        &allocator,
        PluginOptions::default(),
    );
    assert!(result.changed, "component should be compiled");

    let export = program
        .body
        .iter()
        .find_map(|stmt| match stmt {
            Statement::ExportNamedDeclaration(decl) => Some(decl),
            _ => None,
        })
        .expect("a local `export { Foo }` should round-trip");
    let local = &export.specifiers.first().expect("export specifier").local;
    assert!(
        matches!(local, ModuleExportName::IdentifierReference(_)),
        "local export `local` must be an IdentifierReference so semantic links it to the import",
    );

    // The freshly-built scoping for the compiled program must record the
    // export's reference to the import, or import elision would drop it.
    let semantic = SemanticBuilder::new().build(&program).semantic;
    let scoping = semantic.scoping();
    let foo = scoping
        .symbol_ids()
        .find(|&id| scoping.symbol_name(id) == "Foo")
        .expect("`Foo` import binding should exist");
    assert!(
        scoping.get_resolved_references(foo).next().is_some(),
        "the local re-export must reference the `Foo` import binding",
    );
}

fn run_lint_messages(source: &str, options: PluginOptions) -> Vec<String> {
    let allocator = Allocator::default();
    let parsed = Source::from_str(source, SourceType::tsx().with_module(true), &allocator).parse();
    assert!(parsed.diagnostics.is_empty(), "parse failed: {:?}", parsed.diagnostics);
    let semantic = SemanticBuilder::new().with_build_nodes(true).build(&parsed.program).semantic;
    let res = oxc_react_compiler::lint(&parsed.program, &semantic, &allocator, options);
    res.diagnostics.iter().map(|d| d.diagnostic.message.to_string()).collect()
}
