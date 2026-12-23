//! Compare native compilation with a SWC -> text -> OXC -> text -> SWC bridge.
//! Run with bench_frontends.py for balanced, paired release measurements.
mod bench_inputs;

use bench_inputs::Input;
use oxc_allocator::Allocator;
use oxc_codegen::Codegen;
use oxc_parser::Source;
use oxc_react_compiler::{
    CompilationMode, CompileResult, FunctionCompilationOutcomeKind, PluginOptions, compile,
    compile_with_outcomes,
};
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    time::{Duration, Instant},
};
use swc_common::{FileName, GLOBALS, Globals, Mark, SourceFile, SourceMap};
use swc_ecma_ast::Program;
use swc_ecma_codegen::to_code;
use swc_ecma_parser::{EsSyntax, Syntax, parse_file_as_module};
use swc_ecma_transforms_base::{fixer::fixer, resolver};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Path {
    Oxc,
    Swc,
    Bridge,
    Deferred,
}

const PATHS: [Path; 4] = [Path::Oxc, Path::Swc, Path::Bridge, Path::Deferred];

type Result<T> = std::result::Result<T, &'static str>;

#[derive(Debug, Default, PartialEq, Eq)]
struct Counts {
    roots: usize,
    slots: u32,
    messages: Vec<String>,
}

struct Output {
    code: String,
    pass: Duration,
}

fn oxc(source: &str, mode: CompilationMode, audit: Option<&mut Counts>) -> Result<Output> {
    let alloc = Allocator::default();
    let parsed = Source::from_str(source, SourceType::jsx(), &alloc).parse();
    if !parsed.diagnostics.is_empty() {
        return Err("OXC parse");
    }
    let mut program = parsed.program;
    // Neither SWC parse collects comments. Ignore pragmas on all three routes.
    program.comments.clear();
    let result = SemanticBuilder::new().with_build_nodes(true).build(&program);
    if !result.diagnostics.is_empty() {
        return Err("OXC semantics");
    }
    let start = Instant::now();
    let options = PluginOptions { compilation_mode: mode, ..PluginOptions::default() };
    let result_code = if let Some(counts) = audit {
        // Collect outcomes only in the untimed comparison.
        let mut outcomes = Vec::new();
        let result =
            compile_with_outcomes(&program, &result.semantic, &alloc, options, &mut outcomes);
        for outcome in outcomes {
            if outcome.kind == FunctionCompilationOutcomeKind::Compiled {
                counts.roots += 1;
                counts.slots += outcome.memo_slots.unwrap();
            }
        }
        if let CompileResult::Success { diagnostics, .. } = &result {
            counts.messages = diagnostics.iter().map(|d| d.message.to_string()).collect();
        }
        result
    } else {
        compile(&program, &result.semantic, &alloc, options)
    };
    drop(result);
    match result_code {
        CompileResult::Success { output: Some(out), .. } => out.transform(&mut program),
        CompileResult::Success { output: None, .. } => {}
        CompileResult::Fatal { .. } => return Err("OXC fatal"),
    }
    let pass = start.elapsed();
    Ok(Output { code: Codegen::new().build(&program).code, pass })
}

fn parse(file: &SourceFile) -> Result<Program> {
    let syntax = Syntax::Es(EsSyntax { jsx: true, ..Default::default() });
    let mut errors = Vec::new();
    let module = parse_file_as_module(file, syntax, Default::default(), None, &mut errors)
        .map_err(|_| "SWC parse")?;
    if !errors.is_empty() {
        return Err("SWC parse");
    }
    Ok(Program::Module(module))
}

fn run(
    input: &Input,
    mode: CompilationMode,
    path: Path,
    audit: Option<&mut Counts>,
) -> Result<Output> {
    if path == Path::Oxc {
        return oxc(&input.source, mode, audit);
    }
    GLOBALS.set(&Globals::new(), || {
        let map = SourceMap::default();
        let file = map.new_source_file(FileName::Anon.into(), input.source.clone());
        let mut program = parse(&file)?;
        let unresolved = Mark::new();
        let top = Mark::new();
        if path != Path::Deferred {
            program = program.apply(resolver(unresolved, top, false));
        }
        let start = Instant::now();
        if path == Path::Swc {
            let report = swc_react_compiler::compile(
                &mut program,
                &file,
                unresolved,
                top,
                PluginOptions { compilation_mode: mode, ..Default::default() },
                None,
            )
            .map_err(|_| "SWC compilation")?;
            if let Some(counts) = audit {
                counts.roots = report.compiled;
                counts.slots = report.memo_slots;
                counts.messages =
                    report.diagnostics.iter().map(|d| d.message.to_string()).collect();
            }
        } else {
            // A pristine parser tree can be printed without running the fixer.
            let source = to_code(&program);
            drop(program);
            let output = oxc(&source, mode, audit)?;
            let file = map.new_source_file(FileName::Anon.into(), output.code);
            program = parse(&file)?.apply(resolver(unresolved, top, false));
        }
        let pass = start.elapsed();
        Ok(Output { code: to_code(&program.apply(fixer(None))), pass })
    })
}

// Normalize only in preflight. Different printers choose different whitespace,
// quotes and parentheses. Reject invalid output and differences after reprinting.
fn normalized(code: &str) -> Result<String> {
    let alloc = Allocator::default();
    let parsed = Source::from_str(code, SourceType::jsx(), &alloc).parse();
    if !parsed.diagnostics.is_empty()
        || !SemanticBuilder::new().build(&parsed.program).diagnostics.is_empty()
    {
        return Err("invalid output");
    }
    Ok(Codegen::new().build(&parsed.program).code)
}

fn hash(code: &str) -> u64 {
    let mut h = DefaultHasher::new();
    code.hash(&mut h);
    h.finish()
}

struct Case {
    mode: CompilationMode,
    input: Input,
    hashes: [u64; 4],
}

fn verify(input: &Input, mode: CompilationMode) -> Result<([u64; 4], Counts)> {
    let mut parenthesized = false;
    let mut hashes = [0; 4];
    let mut expected: Option<(Counts, String)> = None;
    for path in PATHS {
        let mut counts = Counts::default();
        let output = run(input, mode, path, Some(&mut counts))?;
        hashes[path as usize] = hash(&output.code);
        let code = normalized(&output.code)?;
        if let Some((ref prev, ref text)) = expected {
            if counts.roots != prev.roots {
                return Err("compiled roots");
            }
            if counts.slots != prev.slots {
                return Err("memo slots");
            }
            if counts.messages.len() != prev.messages.len() {
                return Err("diagnostic counts");
            }
            if counts.messages != prev.messages {
                eprintln!("{} {path:?}: {:?} vs {:?}", input.name, prev.messages, counts.messages);
                return Err("diagnostic messages");
            }
            if code != *text {
                if compiler_frontends::output::same_default_arrow(&code, text, SourceType::jsx()) {
                    parenthesized = true;
                    continue;
                }
                if mode == CompilationMode::Infer
                    && GLOBALS.set(&Globals::new(), || {
                        let syntax = Syntax::Es(EsSyntax { jsx: true, ..Default::default() });
                        let reference = compiler_frontends::output::fixed_reference(text, syntax);
                        normalized(&reference).is_ok_and(|fixed| code == fixed)
                    })
                {
                    if path == Path::Swc {
                        eprintln!("Matches after applying SWC fixer to reference: {}", input.name);
                    }
                    continue;
                }
                return Err(if path == Path::Swc { "native output" } else { "bridge output" });
            }
        } else {
            expected = Some((counts, code));
        }
    }
    if parenthesized {
        eprintln!("Default export parentheses only: {}", input.name);
    }
    Ok((hashes, expected.unwrap().0))
}

#[derive(Default)]
struct Batch {
    cases: Vec<Case>,
    roots: usize,
    slots: u32,
    fingerprint: DefaultHasher,
}

impl Batch {
    fn push(&mut self, case: Case, counts: Counts) {
        case.input.source.hash(&mut self.fingerprint);
        case.hashes.hash(&mut self.fingerprint);
        self.cases.push(case);
        self.roots += counts.roots;
        self.slots += counts.slots;
    }

    fn measure(&self, path: Path) -> [u128; 2] {
        let mut total = Duration::ZERO;
        let mut pass = Duration::ZERO;
        for case in &self.cases {
            let start = Instant::now();
            let output = run(&case.input, case.mode, path, None).unwrap();
            total += start.elapsed();
            pass += output.pass;
            assert_eq!(hash(&output.code), case.hashes[path as usize], "{path:?}");
        }
        [total.as_nanos(), pass.as_nanos()]
    }
}

const NAMES: [&str; 8] =
    ["fixtures", "JSX", "callbacks", "flow", "data", "sparse", "rewritten", "unchanged"];

fn batches(infer: bool) -> [Batch; 8] {
    let mut results = std::array::from_fn(|_| Batch::default());
    let mut excluded = std::collections::BTreeMap::new();
    // Use lowercase names for the first 180 functions in the sparse batch
    // so both frontends infer exactly the final 20 components.
    for (idx, inputs) in bench_inputs::batches("card").into_iter().enumerate() {
        let group = if idx == 6 { "corpus" } else { NAMES[idx] };
        for input in inputs {
            let mode = if (infer && idx == 6) || input.select_from != 0 {
                CompilationMode::Infer
            } else {
                CompilationMode::All
            };
            match verify(&input, mode) {
                Ok((hashes, counts)) => {
                    let index = if idx == 6 && counts.roots == 0 { 7 } else { idx };
                    results[index].push(Case { input, mode, hashes }, counts);
                }
                Err(reason) if (1..=5).contains(&idx) => panic!("{}: {reason}", NAMES[idx]),
                Err(reason) => {
                    eprintln!("{}: {reason}", input.name);
                    *excluded.entry((group, reason)).or_insert(0) += 1;
                }
            }
        }
    }
    for (name, batch) in NAMES.into_iter().zip(&results) {
        eprintln!(
            "{name}: {} modules, {} roots, {} slots, {:016x}",
            batch.cases.len(),
            batch.roots,
            batch.slots,
            batch.fingerprint.finish()
        );
    }
    eprintln!("Excluded: {excluded:?}");
    for batch in &results[1..5] {
        assert_eq!(batch.roots, 200);
    }
    assert_eq!(results[5].roots, 20);
    assert!(excluded.is_empty(), "frontend parity regression");
    assert!(results[0].cases.len() >= 34);
    assert!(results[6].cases.len() + results[7].cases.len() >= 1852);
    assert!(!results[7].cases.is_empty());
    results
}

fn main() {
    let batches = batches(std::env::args().skip(2).any(|s| s == "--infer"));
    let samples = std::env::args().nth(1).map(|s| s.parse::<usize>().unwrap()).unwrap_or(1);
    // Balance position and the preceding route across each four-sample cycle.
    let orders = [[0, 1, 3, 2], [1, 2, 0, 3], [2, 3, 1, 0], [3, 0, 2, 1]];
    for i in 0..samples {
        for (name, batch) in NAMES.into_iter().zip(&batches) {
            let mut times = [[0; 2]; 4];
            for index in orders[i % 4] {
                times[index] = batch.measure(PATHS[index]);
            }
            println!("{name} {times:?}");
        }
    }
}
