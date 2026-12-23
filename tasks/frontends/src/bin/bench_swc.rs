//! End-to-end SWC measurement. Use compare.py --swc with two release builds.
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, BufRead, Write},
    time::Instant,
};

use swc_common::{FileName, GLOBALS, Globals, Mark, SourceMap};
use swc_ecma_ast::Program;
use swc_ecma_parser::{EsSyntax, Syntax, parse_file_as_module};
use swc_ecma_transforms_base::{fixer::fixer, resolver};

mod bench_inputs;
use bench_inputs::Input;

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
            assert!(errors.is_empty(), "{}", input.name);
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
    let batches = bench_inputs::batches("Card");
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
