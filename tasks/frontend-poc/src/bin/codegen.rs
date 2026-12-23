//! Compare native output through one printer, in the test harness only.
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

fn check_runtime(code: &str) {
    // Exercise the actual SWC printer output with one cache per component instance.
    let runtime = "data:text/javascript,let cache;export function c(n){return cache ??= Array(n).fill(Symbol.for('react.memo_cache_sentinel'))}";
    let (prefix, suffix) = code.split_once("react/compiler-runtime").unwrap();
    let checks = include_str!("../../codegen/runtime.mjs");
    let status = std::process::Command::new("node")
        .args(["--input-type=module", "--eval", &format!("{prefix}{runtime}{suffix}\n{checks}")])
        .status()
        .unwrap();
    assert!(status.success());
}

fn main() {
    let mut paths = fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("codegen/fixtures"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "jsx"))
        .collect::<Vec<_>>();
    let corpus =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/oxc_react_compiler/fixtures");
    for file in [
        "allow-passing-refs-as-props.js",
        "arrow-function-with-implicit-return.js",
        "builtin-jsx-tag-lowered-between-mutations.js",
        "component.js",
        "early-return.js",
        "early-return-within-reactive-scope.js",
        "early-return-nested-early-return-within-reactive-scope.js",
        "early-return-no-declarations-reassignments-dependencies.js",
        "jsx-empty-expression.js",
        "jsx-fragment.js",
        "jsx-html-entity.js",
        "jsx-member-expression.js",
    ] {
        paths.push(corpus.join(file));
    }
    paths.sort();
    assert!(!paths.is_empty());
    let mut passed = 0;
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
            let mut program =
                js::Program::Module(module).apply(resolver(Mark::new(), Mark::new(), false));
            let report = swc_react_compiler::compile_components(
                &mut program,
                file.start_pos,
                &source,
                |start| name != "selected" || start > 0,
            )
            .unwrap();
            if report.compiled > 0 {
                program = program.apply(resolver(Mark::new(), Mark::new(), false));
            }
            (report, swc_ecma_codegen::to_code(&program.apply(fixer(None))))
        });
        let skip = matches!(name, "opt-out" | "file-opt-out" | "unsupported" | "async");
        if name == "runtime" {
            check_runtime(&code);
        }
        if name == "unsupported" {
            assert!(!report.diagnostics.is_empty());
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
        if expected == actual && (report.compiled == 0) == skip {
            passed += 1;
        } else {
            eprintln!(
                "{name} compiled={} slots={} {:?}\nOXC\n{expected}\nSWC\n{actual}",
                report.compiled, report.memo_slots, report.diagnostics
            );
        }
    }
    println!("{passed}/{} output fixtures matched", paths.len());
    assert_eq!(passed, paths.len());
}
