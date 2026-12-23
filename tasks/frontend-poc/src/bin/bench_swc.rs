//! End-to-end SWC measurement. Use compare.py --swc with two release builds.
use std::{
    fmt::Write as _,
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, BufRead, Write},
    path::Path,
    time::Instant,
};

use swc_common::{FileName, GLOBALS, Globals, Mark, SourceMap};
use swc_ecma_ast::Program;
use swc_ecma_parser::{EsSyntax, Syntax, parse_file_as_module};
use swc_ecma_transforms_base::{fixer::fixer, resolver};

struct Input {
    source: String,
    select_from: u32,
}

fn components(template: &str, name: &str, skip: usize) -> Input {
    let (prefix, suffix) = template.split_once(name).unwrap();
    let mut source = String::from("import {View, Child, pickItem} from './ui';\n");
    let mut select_from = 0;
    for i in 0..200 {
        if i == skip {
            select_from = source.len() as u32;
        }
        writeln!(source, "{prefix}{name}{i}{suffix}").unwrap();
    }
    Input { source, select_from }
}

fn fixtures() -> Vec<Input> {
    let mut paths = fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("codegen/fixtures"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "jsx"))
        .collect::<Vec<_>>();
    paths.sort();
    paths
        .into_iter()
        .map(|path| Input {
            source: fs::read_to_string(&path).unwrap(),
            select_from: u32::from(path.file_stem().unwrap() == "selected"),
        })
        .collect()
}

// Establish the input set once, without using the compiler to filter it.
// Reparse every module inside the timed region on every iteration.
fn corpus() -> Vec<Input> {
    let dir =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/oxc_react_compiler/fixtures");
    let syntax = Syntax::Es(EsSyntax { jsx: true, ..Default::default() });
    frontend_poc::corpus::javascript_files(&dir)
        .into_iter()
        .filter_map(|path| {
            let source = fs::read_to_string(path).unwrap();
            let map = SourceMap::default();
            let file = map.new_source_file(FileName::Anon.into(), source.clone());
            let mut errors = Vec::new();
            parse_file_as_module(&file, syntax, Default::default(), None, &mut errors).ok()?;
            errors.is_empty().then_some(Input { source, select_from: 0 })
        })
        .collect()
}

fn measure(batch: &[Input]) -> [u128; 7] {
    let mut total = 0;
    let mut pass = 0;
    let mut compiled = 0;
    let mut slots = 0;
    let mut diagnostics = 0;
    let mut hash = DefaultHasher::new();
    for input in batch {
        let start = Instant::now();
        let (elapsed, report, code) = GLOBALS.set(&Globals::new(), || {
            let map = SourceMap::default();
            let file = map.new_source_file(FileName::Anon.into(), input.source.clone());
            let mut errors = Vec::new();
            let syntax = Syntax::Es(EsSyntax { jsx: true, ..Default::default() });
            let module =
                parse_file_as_module(&file, syntax, Default::default(), None, &mut errors).unwrap();
            assert!(errors.is_empty());
            let unresolved = Mark::new();
            let top_level = Mark::new();
            let mut program = Program::Module(module).apply(resolver(unresolved, top_level, false));
            let compile_start = Instant::now();
            let report = swc_react_compiler::compile_components(
                &mut program,
                file.start_pos,
                &input.source,
                unresolved,
                top_level,
                |start| start >= input.select_from,
            )
            .unwrap();
            let elapsed = compile_start.elapsed().as_nanos();
            let code = swc_ecma_codegen::to_code(&program.apply(fixer(None)));
            (elapsed, report, code)
        });
        total += start.elapsed().as_nanos();
        pass += elapsed;
        compiled += report.compiled;
        slots += report.memo_slots;
        diagnostics += report.diagnostics.len();
        code.hash(&mut hash);
    }
    assert!(compiled > 0);
    [
        total,
        pass,
        batch.len() as u128,
        compiled as u128,
        u128::from(slots),
        diagnostics as u128,
        u128::from(hash.finish()),
    ]
}

fn main() {
    let jsx = include_str!("../../codegen/fixtures/props.jsx");
    let batches = [
        fixtures(),
        vec![components(jsx, "Card", 0)],
        vec![components(include_str!("../../codegen/fixtures/callback.jsx"), "List", 0)],
        vec![components(include_str!("../../codegen/fixtures/control-flow.jsx"), "Summary", 0)],
        vec![components(include_str!("../../codegen/fixtures/data.jsx"), "Data", 0)],
        vec![components(jsx, "Card", 180)],
        corpus(),
    ];
    let sample = || {
        let result = batches.each_ref().map(|b| measure(b));
        for row in &result[1..5] {
            assert_eq!(row[3], 200);
        }
        assert_eq!(result[5][3], 20);
        println!("{result:?}");
        io::stdout().flush().unwrap();
    };
    if std::env::args().any(|arg| arg == "--server") {
        for line in io::stdin().lock().lines() {
            line.unwrap();
            sample();
        }
    } else {
        sample();
    }
}
