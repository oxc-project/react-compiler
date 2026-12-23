//! Snapshot tests over the upstream React Compiler fixture corpus.
//!
//! Each input under `fixtures/` (copied from upstream
//! `babel-plugin-react-compiler/src/__tests__/fixtures/compiler`) is parsed,
//! analysed, and run through [`oxc_react_compiler::compile`]; the compiled output
//! plus diagnostics are snapshotted with `insta` into `tests/snapshots/`.
//!
//! Per-fixture options come from the first-line `// @directive` pragmas, mirroring
//! the upstream `snap` runner: the base config is `compilationMode: all` /
//! `panicThreshold: all_errors`, then each recognised directive overrides a
//! `PluginOptions` or `EnvironmentConfig` field. Unmodelled directives are ignored,
//! as upstream ignores unknown keys.
//!
//! The snapshots are oxc's *own* golden output, so any change in compiler behaviour
//! surfaces as a diff. Regenerate with `cargo insta accept` after reviewing.

use oxc_allocator::Allocator;
use oxc_codegen::Codegen;
use oxc_parser::Source;
use oxc_react_compiler::{CompileResult, CompilerOutputMode, PluginOptions, compile, lint};
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;
use react_compiler_test_support::snapshot::{for_each_fixture, render, snapshot_name};

#[test]
fn snapshots() {
    for_each_fixture(|path, source, ty, options| {
        let snapshot = run_fixture(source, ty, options);
        insta::with_settings!({ prepend_module_to_snapshot => false, snapshot_suffix => "", omit_expression => true }, {
            insta::assert_snapshot!(snapshot_name(path), snapshot);
        });
    });
}

fn run_fixture(source: &str, source_type: SourceType, options: PluginOptions) -> String {
    let lint_mode = CompilerOutputMode::from_opts(&options) == CompilerOutputMode::Lint;

    let allocator = Allocator::default();
    let parsed = Source::from_str(source, source_type, &allocator).parse();
    let mut program = parsed.program;

    // `compile` and `lint` both borrow a `Semantic` built from the pristine program;
    // scope the borrow so it ends before the output rewrites the program. `compile`
    // runs first on the untouched allocator so its output stays byte-identical to a
    // compile-only run; `lint` then re-runs the same pipeline read-only so we can
    // cross-check its diagnostics against `compile`'s below.
    let (output, diagnostics, fatal, lint_result) = {
        let semantic = SemanticBuilder::new().with_build_nodes(true).build(&program).semantic;
        let (output, diagnostics, fatal) =
            match compile(&program, &semantic, &allocator, options.clone()) {
                CompileResult::Success { output, diagnostics } => (output, diagnostics, false),
                CompileResult::Fatal { diagnostics } => (None, diagnostics, true),
            };
        let lint_result = lint(&program, &semantic, &allocator, options);
        (output, diagnostics, fatal, lint_result)
    };
    let changed = output.is_some();
    if let Some(output) = output {
        output.transform(&mut program);
    }

    render(
        &parsed.diagnostics,
        &diagnostics,
        fatal,
        &lint_result,
        changed,
        lint_mode,
        &Codegen::new().build(&program).code,
    )
}
