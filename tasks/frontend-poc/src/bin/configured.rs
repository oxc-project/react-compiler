//! Compare configured native compilation, including suppression comments.
#[path = "../../../../crates/oxc_react_compiler/tests/common/mod.rs"]
mod common;
use cow_utils::CowUtils;
use frontend_poc::{bindings::check_bindings, corpus::module_files, output::same_default_arrow};
use oxc_allocator::Allocator;
use oxc_codegen::Codegen;
use oxc_parser::Source;
use oxc_react_compiler::{CompileResult, FunctionCompilationOutcomeKind, compile_with_outcomes};
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;
use std::{fs, path::Path};
use swc_common::{FileName, GLOBALS, Globals, Mark, SourceMap, comments::SingleThreadedComments};
use swc_ecma_ast::Program;
use swc_ecma_parser::{EsSyntax, Syntax, TsSyntax, parse_file_as_module, parse_file_as_script};
use swc_ecma_transforms_base::{fixer::fixer, resolver};
use swc_react_compiler::options::{CompilationMode, PluginOptions};

#[derive(Default, Debug, PartialEq)]
struct Stats {
    roots: usize,
    slots: u32,
    fatal: bool,
    messages: Vec<String>,
    outcomes: Vec<oxc_react_compiler::FunctionCompilationOutcome>,
    lint: (bool, Vec<String>),
}

fn lint_stats(lint: oxc_react_compiler::LintResult) -> (bool, Vec<String>) {
    (
        lint.fatal,
        lint.diagnostics.iter().map(|d| format!("{:?} {:?}", d.category, d.diagnostic)).collect(),
    )
}

fn normalize(code: &str, ty: SourceType) -> String {
    let alloc = Allocator::default();
    let mut parsed = Source::from_str(code, ty, &alloc).parse();
    assert!(parsed.diagnostics.is_empty(), "{code}\n{:?}", parsed.diagnostics);
    parsed.program.comments.clear();
    let sem = SemanticBuilder::new().build(&parsed.program);
    assert!(sem.diagnostics.is_empty(), "{code}\n{:?}", sem.diagnostics);
    Codegen::new().build(&parsed.program).code
}

fn oxc(source: &str, ty: SourceType, options: PluginOptions) -> (Stats, String) {
    let alloc = Allocator::default();
    let parsed = Source::from_str(source, ty, &alloc).parse();
    assert!(parsed.diagnostics.is_empty(), "{source}\n{:?}", parsed.diagnostics);
    let mut program = parsed.program;
    let sem = SemanticBuilder::new().with_build_nodes(true).build(&program);
    assert!(sem.diagnostics.is_empty(), "{source}\n{:?}", sem.diagnostics);
    let mut outcomes = Vec::new();
    let result =
        compile_with_outcomes(&program, &sem.semantic, &alloc, options.clone(), &mut outcomes);
    let lint = lint_stats(oxc_react_compiler::lint(&program, &sem.semantic, &alloc, options));
    drop(sem);
    let mut stats = Stats::default();
    let diagnostics = match result {
        CompileResult::Success { output, diagnostics } => {
            if let Some(out) = output {
                out.transform(&mut program);
            }
            for outcome in &outcomes {
                if outcome.kind == FunctionCompilationOutcomeKind::Compiled {
                    stats.roots += 1;
                    stats.slots += outcome.memo_slots.unwrap();
                }
            }
            diagnostics
        }
        CompileResult::Fatal { diagnostics } => {
            stats.fatal = true;
            diagnostics
        }
    };
    stats.outcomes = outcomes;
    stats.lint = lint;
    stats.messages = diagnostics.iter().map(|d| format!("{d:?}")).collect();
    program.comments.clear();
    (stats, normalize(&Codegen::new().build(&program).code, ty))
}

fn compare(map: &SourceMap, path: &Path, options: PluginOptions) -> Option<Stats> {
    let ty = match path.extension()?.to_str()? {
        "tsx" => SourceType::tsx(),
        "ts" | "mts" | "cts" => SourceType::ts(),
        _ => SourceType::jsx(),
    }
    .with_module(true);
    let source = fs::read_to_string(path).unwrap();
    compare_source(map, path, &source, ty, options)
}

fn compare_source(
    map: &SourceMap,
    path: &Path,
    source: &str,
    ty: SourceType,
    options: PluginOptions,
) -> Option<Stats> {
    let name = path.display();
    let ts = ty.is_typescript();
    let syntax = if ts {
        Syntax::Typescript(TsSyntax { tsx: ty.is_jsx(), ..Default::default() })
    } else {
        Syntax::Es(EsSyntax { jsx: true, ..Default::default() })
    };
    let filename = if options.environment.enable_emit_instrument_forget.is_some() {
        FileName::Anon
    } else {
        FileName::Real(path.into())
    };
    let (actual, output) = swc(map, filename, source, syntax, ty.is_script(), options.clone())?;
    let (expected, text) = oxc(source, ty, options);
    let code = normalize(&output, ty);
    assert_eq!(actual, expected, "{name}");
    if code != text && !same_default_arrow(&code, &text, ty) {
        let fixed = frontend_poc::output::fixed_reference(&text, syntax);
        assert_eq!(code, normalize(&fixed, ty), "{name}");
    }
    Some(actual)
}

fn swc(
    map: &SourceMap,
    filename: FileName,
    source: &str,
    syntax: Syntax,
    script: bool,
    options: PluginOptions,
) -> Option<(Stats, String)> {
    let ts = matches!(syntax, Syntax::Typescript(_));
    let name = filename.to_string();
    let file = map.new_source_file(filename.into(), source.to_owned());
    let comments = SingleThreadedComments::default();
    let mut errors = Vec::new();
    let program = if script {
        parse_file_as_script(&file, syntax, Default::default(), Some(&comments), &mut errors)
            .map(Program::Script)
    } else {
        parse_file_as_module(&file, syntax, Default::default(), Some(&comments), &mut errors)
            .map(Program::Module)
    }
    .ok()?;
    if !errors.is_empty() {
        return None;
    }
    let unresolved = Mark::new();
    let top = Mark::new();
    let mut program = program.apply(resolver(unresolved, top, ts));
    let lint = lint_stats(
        swc_react_compiler::lint(
            &program,
            &file,
            unresolved,
            top,
            options.clone(),
            Some(&comments),
        )
        .unwrap(),
    );
    let mut outcomes = Vec::new();
    let report = swc_react_compiler::compile_with_outcomes(
        &mut program,
        &file,
        unresolved,
        top,
        options,
        Some(&comments),
        &mut outcomes,
    )
    .unwrap();
    let actual = Stats {
        outcomes,
        lint,
        roots: report.compiled,
        slots: report.memo_slots,
        fatal: report.fatal,
        messages: report.diagnostics.iter().map(|d| format!("{d:?}")).collect(),
    };
    if report.compiled > 0 {
        check_bindings(&name, &program, unresolved, top, ts);
    }
    let output = swc_ecma_codegen::to_code_with_comments(
        Some(&comments),
        &program.apply(fixer(Some(&comments))),
    );
    Some((actual, output))
}

fn runtime_cases(map: &SourceMap) {
    let source = include_str!("../../codegen/features.js");
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("codegen/features.js");
    use swc_react_compiler::options::CompilerOutputMode;
    for mode in [CompilerOutputMode::Client, CompilerOutputMode::Lint, CompilerOutputMode::Ssr] {
        let (_, mut options) = common::parse_pragma(source);
        options.output_mode = Some(mode);
        compare(map, &path, options).unwrap();
    }
    let emit = |text: &str| {
        let (_, options) = common::parse_pragma(text);
        let (stats, code) = swc(
            map,
            FileName::Custom("features.js".into()),
            text,
            Syntax::Es(Default::default()),
            false,
            options,
        )
        .unwrap();
        assert_eq!(stats.roots, 2, "{stats:?} {code}");
        code
    };
    let status = std::process::Command::new("node")
        .args([
            "--input-type=module",
            "--eval",
            include_str!("../../codegen/features.mjs"),
            source,
            &emit(source),
            &emit(&format!("{source}// 🎨 refresh")),
        ])
        .status()
        .unwrap();
    assert!(status.success());
}

fn fixtures(map: &SourceMap, dir: &Path) {
    let mut count = 0;
    // The snapshot suite uses TSX even for .js. Check each parser's result
    // on the Flow fixtures too, so new failures and stale exceptions both fail.
    let mut rejected = std::collections::BTreeMap::from([
        ("error.todo-hir_fn_type_mismatch.js", false),
        ("error.todo-hir_fn_type_mismatch_1.js", false),
        ("error.todo-hir_fn_type_mismatch_2.js", false),
        ("error.todo-hir_jsxtext_nbsp.js", false),
        ("error.todo-hir_loc_diff_1.js", false),
        ("error.todo-hir_silent_rust_fail.js", true),
        ("error.todo-pattern2_type_to_object.js", false),
        ("error.todo-pattern3_type_to_poly.js", false),
        ("error.todo-round2_float_precision.js", false),
        ("error.todo-round2_fn_type_component_to_other.js", false),
        ("error.todo-round2_id_numbering.js", false),
        ("error.todo-round2_identifier_diff.js", true),
        ("error.todo-round2_severity_diff.js", false),
    ]);
    let mut shared_errors = 0;
    let mut swc_errors = 0;
    for path in [false, true].into_iter().flat_map(|ts| module_files(dir, ts)) {
        let source = fs::read_to_string(&path).unwrap();
        let source = source.cow_replace("\r\n", "\n");
        let source = source.cow_replace('\r', "\n");
        let (ty, options) = common::parse_pragma(&source);
        GLOBALS.set(&Globals::new(), || {
            if compare_source(map, &path, &source, ty, options).is_some() {
                count += 1;
            } else {
                let alloc = Allocator::default();
                let parsed = Source::from_str(&source, ty, &alloc).parse();
                let name = path.strip_prefix(dir).unwrap().to_str().unwrap();
                let oxc_accepted = parsed.diagnostics.is_empty();
                assert_eq!(
                    rejected.remove(name),
                    Some(oxc_accepted),
                    "unexpected parse result for {name}"
                );
                if oxc_accepted {
                    swc_errors += 1;
                } else {
                    shared_errors += 1;
                }
            }
        });
    }
    assert!(rejected.is_empty(), "stale parser exceptions {rejected:?}");
    println!(
        "{count} configured fixtures matched, {shared_errors} rejected by both parsers, {swc_errors} rejected by SWC alone"
    );
}

fn main() {
    let dir =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/oxc_react_compiler/fixtures");
    let map = SourceMap::default();
    fixtures(&map, &dir);
    GLOBALS.set(&Globals::new(), || {
        feature_cases(&map, &dir);
        runtime_cases(&map);
        options_cases(&map);
        comments_and_maps();
    });
    for (ts, mode, features) in [
        (true, CompilationMode::All, false),
        (true, CompilationMode::Infer, false),
        (false, CompilationMode::Infer, false),
        (true, CompilationMode::Infer, true),
        (false, CompilationMode::Infer, true),
    ] {
        // Exercise gates and guarded scopes on the full corpus, including
        // outlined helpers, hoisted locals and preserved TypeScript syntax.
        let mut options = if features {
            common::parse_pragma(include_str!("../../codegen/features.js")).1
        } else {
            PluginOptions::default()
        };
        options.compilation_mode = mode;
        let mut count = 0;
        let mut roots = 0;
        let mut slots = 0;
        for path in module_files(&dir, ts) {
            let options = options.clone();
            if let Some(stats) = GLOBALS.set(&Globals::new(), || compare(&map, &path, options)) {
                roots += stats.roots;
                slots += stats.slots;
                count += 1;
            }
        }
        assert!(count >= if ts { 312 } else { 1852 });
        assert!(roots > 0 && slots > 0);
        println!(
            "{mode:?}, TypeScript={ts}, runtime features={features}: {count} modules, {roots} compiled roots, {slots} slots"
        );
    }
}

fn options_cases(map: &SourceMap) {
    use swc_react_compiler::options::{CompilerOutputMode, CompilerTarget, PanicThreshold};
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("codegen");
    let custom = PluginOptions {
        environment: swc_react_compiler::EnvironmentConfig {
            validate_exhaustive_memoization_dependencies: false,
            ..Default::default()
        },
        eslint_suppression_rules: Some(vec!["my/check".into()]),
        ..Default::default()
    };
    let inputs = [
        PluginOptions::default(),
        PluginOptions { compilation_mode: CompilationMode::Annotation, ..Default::default() },
        PluginOptions { compilation_mode: CompilationMode::Syntax, ..Default::default() },
        PluginOptions {
            custom_opt_out_directives: Some(vec!["pause".into()]),
            ..Default::default()
        },
        PluginOptions { ignore_use_no_forget: true, ..Default::default() },
        PluginOptions { no_emit: true, ..Default::default() },
        PluginOptions { output_mode: Some(CompilerOutputMode::Ssr), ..Default::default() },
        PluginOptions { target: CompilerTarget::Version("18".into()), ..Default::default() },
        PluginOptions {
            target: CompilerTarget::MetaInternal {
                kind: "donotuse_meta_internal".into(),
                runtime_module: "custom-runtime".into(),
            },
            ..Default::default()
        },
        custom.clone(),
        PluginOptions { panic_threshold: PanicThreshold::AllErrors, ..custom },
        PluginOptions {
            environment: swc_react_compiler::EnvironmentConfig {
                enable_function_outlining: false,
                ..Default::default()
            },
            ..Default::default()
        },
    ];
    for options in inputs {
        let fatal = options.panic_threshold == PanicThreshold::AllErrors;
        let stats = compare(map, &dir.join("configured.tsx"), options).unwrap();
        assert_eq!(stats.fatal, fatal);
    }
    let all = PluginOptions { compilation_mode: CompilationMode::All, ..Default::default() };
    let typed = compare(map, &dir.join("types.ts"), all).unwrap();
    assert_eq!(typed.roots, 6);
}

fn comments_and_maps() {
    use swc_common::{source_map::DefaultSourceMapGenConfig, sync::Lrc};
    use swc_ecma_codegen::{Emitter, text_writer::JsWriter};
    let source = include_str!("../../codegen/configured.tsx");
    let map = Lrc::new(SourceMap::default());
    map.new_source_file(FileName::Anon.into(), "/* earlier file */".to_string());
    let file =
        map.new_source_file(FileName::Custom("configured.tsx".into()).into(), source.to_owned());
    let comments = SingleThreadedComments::default();
    let syntax = Syntax::Typescript(TsSyntax { tsx: true, ..Default::default() });
    let mut errors = Vec::new();
    let module =
        parse_file_as_module(&file, syntax, Default::default(), Some(&comments), &mut errors)
            .unwrap();
    assert!(errors.is_empty());
    let unresolved = Mark::new();
    let top = Mark::new();
    let mut program = Program::Module(module).apply(resolver(unresolved, top, true));
    let options = PluginOptions {
        environment: swc_react_compiler::EnvironmentConfig {
            validate_exhaustive_memoization_dependencies: false,
            ..Default::default()
        },
        eslint_suppression_rules: Some(vec!["my/check".into()]),
        ..Default::default()
    };
    let lint = lint_stats(
        swc_react_compiler::lint(
            &program,
            &file,
            unresolved,
            top,
            options.clone(),
            Some(&comments),
        )
        .unwrap(),
    );
    let mut outcomes = Vec::new();
    let report = swc_react_compiler::compile_with_outcomes(
        &mut program,
        &file,
        unresolved,
        top,
        options,
        Some(&comments),
        &mut outcomes,
    )
    .unwrap();
    assert_eq!(lint.1.len(), 1);
    assert_eq!(report.compiled, 3);
    assert_eq!(report.diagnostics.len(), 1);
    let program = program.apply(fixer(Some(&comments)));
    let mut bytes = Vec::new();
    let mut positions = Vec::new();
    Emitter {
        cfg: Default::default(),
        cm: map.clone(),
        comments: Some(&comments),
        wr: JsWriter::new(map.clone(), "\n", &mut bytes, Some(&mut positions)),
    }
    .emit_program(&program)
    .unwrap();
    let code = String::from_utf8(bytes).unwrap();
    normalize(&code, SourceType::tsx());
    for text in [
        "file license 🎨",
        "derive the label",
        "retain this note",
        "render the label",
        "Leave this utility alone.",
        "eslint-disable-next-line my/check",
    ] {
        assert_eq!(code.matches(text).count(), 1, "missing or duplicated {text} in {code}");
    }
    let sourcemap = map.build_source_map(&positions, None, DefaultSourceMapGenConfig);
    let location = |src: &str, marker: &str| {
        let (line, text) = src.lines().enumerate().find(|(_, line)| line.contains(marker)).unwrap();
        (line as u32, text.split_once(marker).unwrap().0.encode_utf16().count() as u32)
    };
    for marker in ["format(", "h1>", "return value;"] {
        let (line, col) = location(&code, marker);
        let token = sourcemap.lookup_token(line, col).unwrap();
        assert_eq!(
            (token.get_src_line(), token.get_src_col()),
            location(source, marker),
            "{marker} in {code}"
        );
    }
}

fn feature_cases(map: &SourceMap, dir: &Path) {
    let mut cases = module_files(&dir.join("gating"), false);
    cases.extend(module_files(&dir.join("gating"), true));
    cases.push(dir.join("flag-enable-emit-hook-guards.ts"));
    cases.extend(
        [
            "codegen-instrument-forget-test.js",
            "conflict-codegen-instrument-forget.js",
            "fast-refresh-reloading.js",
            "fast-refresh-refresh-on-const-changes-dev.js",
            "fast-refresh-dont-refresh-const-changes-prod.js",
        ]
        .map(|n| dir.join(n)),
    );
    for path in &cases {
        let source = fs::read_to_string(path).unwrap();
        let (_, options) = common::parse_pragma(&source);
        compare(map, path, options).unwrap();
    }
    assert!(cases.len() >= 34);
    println!("{} gating, guard, instrumentation and refresh fixtures matched", cases.len());
}
