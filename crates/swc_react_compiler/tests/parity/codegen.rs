//! Compare native output through one printer, in the test harness only.
use super::bindings::check_bindings;
use oxc_allocator::Allocator;
use oxc_codegen::Codegen;
use oxc_parser::Source;
use oxc_react_compiler::{CompilationMode, CompileResult, PluginOptions, compile};
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;
use std::{fs, path::Path};
use swc_common::{FileName, GLOBALS, Globals, Mark, SourceMap};
use swc_ecma_ast as js;
use swc_ecma_parser::{EsSyntax, Syntax, parse_file_as_module};
use swc_ecma_transforms_base::{fixer::fixer, resolver};

fn oxc(source: &str, transform: bool, mode: CompilationMode) -> String {
    let alloc = Allocator::default();
    let parsed = Source::from_str(source, SourceType::jsx(), &alloc).parse();
    assert!(parsed.diagnostics.is_empty(), "{source}\n{:?}", parsed.diagnostics);
    let mut program = parsed.program;
    program.comments.clear();
    let result = SemanticBuilder::new().with_build_nodes(true).build(&program);
    assert!(result.diagnostics.is_empty(), "{source}\n{:?}", result.diagnostics);
    if transform {
        let output = compile(
            &program,
            &result.semantic,
            &alloc,
            PluginOptions { compilation_mode: mode, ..PluginOptions::default() },
        );
        drop(result);
        match output {
            CompileResult::Success { output: Some(out), .. } => out.transform(&mut program),
            _ => panic!("OXC failed to compile {source}"),
        }
    }
    Codegen::new().build(&program).code
}

fn check_runtime(code: &str, checks: &str) {
    // Exercise the actual SWC printer output with one cache per component instance.
    let runtime = "data:text/javascript,let cache;export function c(n){return cache ??= Array(n).fill(Symbol.for('react.memo_cache_sentinel'))}";
    let (prefix, suffix) = code.split_once("react/compiler-runtime").unwrap();
    let status = std::process::Command::new("node")
        .args(["--input-type=module", "--eval", &format!("{prefix}{runtime}{suffix}\n{checks}")])
        .status()
        .unwrap();
    assert!(status.success());
}

/// Exercise binding preservation independently of component inference and
/// fixture pragmas. Only valid JS/JSX modules with actual rewrites contribute.
fn corpus_bindings(dir: &Path) {
    let paths = super::module_files(dir, false);
    let mut rejected = Vec::new();
    let mut modules = 0;
    let mut roots = 0;
    for path in &paths {
        let source = fs::read_to_string(path).unwrap();
        GLOBALS.set(&Globals::new(), || {
            let map = SourceMap::default();
            let file = map.new_source_file(FileName::Real(path.clone()).into(), source.clone());
            let syntax = Syntax::Es(EsSyntax { jsx: true, ..Default::default() });
            let mut errors = vec![];
            let Some(module) =
                parse_file_as_module(&file, syntax, Default::default(), None, &mut errors)
                    .ok()
                    .filter(|_| errors.is_empty())
            else {
                rejected.push(super::snapshot::fixture_name(path));
                return;
            };
            let unresolved = Mark::new();
            let top = Mark::new();
            let mut program = js::Program::Module(module).apply(resolver(unresolved, top, false));
            // Explicit component selection has different root discovery and
            // async handling. Check both on the pristine resolver output.
            let mut selected = program.clone();
            let selected_report =
                crate::compile::compile_components(&mut selected, &file, unresolved, top, |_| true)
                    .unwrap();
            if selected_report.compiled > 0 {
                check_bindings(&path.display().to_string(), &selected, unresolved, top, false);
            }
            let report = crate::compile(
                &mut program,
                &file,
                unresolved,
                top,
                PluginOptions { compilation_mode: CompilationMode::All, ..Default::default() },
                None,
            )
            .unwrap();
            if report.compiled > 0 {
                modules += 1;
                roots += report.compiled;
                check_bindings(&path.display().to_string(), &program, unresolved, top, false);
            }
        });
    }
    rejected.sort_unstable();
    assert_eq!(rejected, super::parser::JS_MODULE_ERRORS);
    assert!(modules >= 1389 && roots >= 1705, "SWC binding coverage dropped");
}

#[test]
fn resolved_bindings() {
    super::snapshot::on_large_stack(|| corpus_bindings(super::snapshot::root()));
}

#[test]
fn native_codegen() {
    let mut paths =
        fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/codegen/fixtures"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|ext| ext == "jsx"))
            .collect::<Vec<_>>();
    paths.push(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/codegen/methods.jsx"));
    paths.sort();
    assert!(!paths.is_empty());
    let map = SourceMap::default();
    for path in &paths {
        let source = fs::read_to_string(path).unwrap();
        let name = path.file_stem().unwrap().to_str().unwrap();
        let file = map.new_source_file(FileName::Real(path.clone()).into(), source.clone());
        let (report, code) = GLOBALS.set(&Globals::new(), || {
            let mut errors = vec![];
            let syntax = Syntax::Es(EsSyntax { jsx: true, ..Default::default() });
            let module =
                parse_file_as_module(&file, syntax, Default::default(), None, &mut errors).unwrap();
            assert!(errors.is_empty());
            let unresolved = Mark::new();
            let top_level = Mark::new();
            let mut program =
                js::Program::Module(module).apply(resolver(unresolved, top_level, false));
            // A fresh resolution of the entire module would preserve equivalence
            // classes but invalidate downstream references to the skipped root.
            let first_item = |program: &js::Program| {
                let js::Program::Module(module) = program else { unreachable!() };
                module.body.iter().find(|i| i.is_stmt()).unwrap().clone()
            };
            let unchanged = (name == "selected").then(|| first_item(&program));
            let report = if name == "selected" {
                crate::compile::compile_components(
                    &mut program,
                    &file,
                    unresolved,
                    top_level,
                    |start| start > 0,
                )
            } else {
                crate::compile(
                    &mut program,
                    &file,
                    unresolved,
                    top_level,
                    PluginOptions { compilation_mode: CompilationMode::All, ..Default::default() },
                    None,
                )
            }
            .unwrap();
            if let Some(original) = unchanged {
                assert_eq!(first_item(&program), original);
            }
            check_bindings(name, &program, unresolved, top_level, false);
            (report, swc_ecma_codegen::to_code(&program.apply(fixer(None))))
        });
        let skip = matches!(name, "opt-out" | "file-opt-out");
        if name == "runtime" {
            check_runtime(&code, include_str!("../codegen/runtime.mjs"));
        } else if name == "methods" {
            check_runtime(&code, include_str!("../codegen/methods.mjs"));
        }
        if name == "mixed" {
            assert_eq!((report.compiled, report.skipped), (1, 1));
        }
        if name == "selected" {
            assert_eq!(report.compiled, 1);
        }
        if name == "multiple" {
            assert_eq!(report.compiled, 2);
        }
        if !skip {
            assert!(report.diagnostics.is_empty(), "{name}: {:?}", report.diagnostics);
        }
        let mode = if name == "selected" { CompilationMode::Infer } else { CompilationMode::All };
        let expected = oxc(&source, !skip, mode);
        let actual = oxc(&code, false, mode);
        assert_eq!(report.compiled == 0, skip, "{name}");
        assert_eq!(expected, actual, "{name}");
    }
}
