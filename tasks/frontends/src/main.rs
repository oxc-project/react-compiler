mod alloc;
use compiler_frontends::{corpus, lower, oxc, swc};

use std::hint::black_box;
use std::time::Instant;

use oxc_allocator::Allocator;
use oxc_parser::Source;
use oxc_span::SourceType;
use swc_common::{FileName, SourceMap};
use swc_ecma_parser::{Syntax, parse_file_as_expr};

use lower::{Ir, Lower};

#[inline(never)]
fn lower_all<'a, E: Lower<'a>>(roots: &[E], ir: &mut Ir<'a>) {
    ir.0.clear();
    for &root in roots {
        ir.finish(root);
    }
}

fn measure<'a, E: Lower<'a>>(roots: &[E], ir: &mut Ir<'a>, iterations: usize) -> f64 {
    let start = Instant::now();
    for _ in 0..iterations {
        lower_all(black_box(roots), ir);
        black_box(ir.0.as_slice());
    }
    start.elapsed().as_secs_f64() * 1e9 / (iterations * roots.len()) as f64
}

fn run(name: &str, sources: &[&str], dump: bool) {
    assert!(!sources.is_empty());
    let arena = Allocator::default();
    let native: Vec<_> = sources
        .iter()
        .map(|src| Source::from_str(src, SourceType::mjs(), &arena).parse_expression().unwrap())
        .collect();
    let map = SourceMap::default();
    let swc: Vec<_> = sources
        .iter()
        .map(|src| {
            let file = map.new_source_file(FileName::Anon.into(), src.to_string());
            let mut errors = vec![];
            let expr =
                parse_file_as_expr(&file, Syntax::default(), Default::default(), None, &mut errors)
                    .unwrap();
            assert!(errors.is_empty(), "{errors:?}");
            expr
        })
        .collect();
    let direct: Vec<_> = native.iter().map(oxc::Direct).collect();
    let views: Vec<_> = native.iter().collect();
    let swc_views: Vec<_> = swc.iter().map(Box::as_ref).collect();

    let swc_direct: Vec<_> = swc_views.iter().copied().map(swc::Direct).collect();
    let mut ir = Ir::default();
    let mut expected = Ir::default();
    for (i, src) in sources.iter().enumerate() {
        lower_all(&direct[i..=i], &mut expected);
        lower_all(&views[i..=i], &mut ir);
        assert_eq!(ir.0, expected.0, "OXC: {src}");
        lower_all(&swc_direct[i..=i], &mut ir);
        assert_eq!(ir.0, expected.0, "SWC direct: {src}");
        lower_all(&swc_views[i..=i], &mut ir);
        assert_eq!(ir.0, expected.0, "SWC: {src}");
        if dump {
            println!("{src}\n{:?}", ir.0);
        }
    }

    compare(name, "OXC", &direct, &views, &mut ir);
    compare(name, "SWC", &swc_direct, &swc_views, &mut ir);
}

fn compare<'a, D: Lower<'a>, V: Lower<'a>>(
    group: &str,
    parser: &str,
    direct: &[D],
    views: &[V],
    ir: &mut Ir<'a>,
) {
    // Reuse one output buffer at the same address for both implementations.
    lower_all(direct, ir);
    let counts = [alloc::count(|| lower_all(direct, ir)), alloc::count(|| lower_all(views, ir))];
    assert_eq!(counts, [0; 2], "extra allocations for {group} {parser}");
    let iterations = (150_000 / direct.len()).max(1);
    let mut native = [0.; 21];
    let mut shared = [0.; 21];
    let mut ratios = [0.; 21];
    for (round, ratio) in ratios.iter_mut().enumerate() {
        // Alternate which path runs first within each pair.
        if round % 2 == 0 {
            native[round] = measure(direct, ir, iterations);
            shared[round] = measure(views, ir, iterations);
        } else {
            shared[round] = measure(views, ir, iterations);
            native[round] = measure(direct, ir, iterations);
        }
        *ratio = shared[round] / native[round];
    }
    native.sort_by(f64::total_cmp);
    shared.sort_by(f64::total_cmp);
    ratios.sort_by(f64::total_cmp);
    println!(
        "{group:11} {parser} {:4} {:8.2} {:8.2}    {:.3} [{:.3}, {:.3}]    {counts:?}",
        direct.len(),
        native[10],
        shared[10],
        ratios[10],
        ratios[5],
        ratios[15]
    );
}

// All paths share the IR builder. Check guard destinations and method
// receivers independently of the differential comparisons.
fn check_chains() {
    for fixture in include_str!("../expected.txt").trim().split("\n\n") {
        let (src, expected) = fixture.split_once('\n').unwrap();
        let arena = Allocator::default();
        let expr = Source::from_str(src, SourceType::mjs(), &arena).parse_expression().unwrap();
        let mut ir = Ir::default();
        ir.finish(&expr);
        assert_eq!(format!("{:?}", ir.0), expected, "{src}");
    }
}

fn main() {
    check_chains();
    println!("Median ns/expression, paired view/direct ratio [p25, p75], allocations per batch");
    println!("group       AST    n   direct     view    ratio                  allocations");
    let dump = std::env::args().any(|s| s == "--dump");
    for group in include_str!("../expressions.txt").trim().split("\n\n") {
        let mut lines = group.lines();
        let name = lines.next().unwrap().strip_prefix("# ").unwrap();
        run(name, &lines.collect::<Vec<_>>(), dump);
    }
    let corpus = corpus::read();
    run("fixtures", &corpus.iter().map(String::as_str).collect::<Vec<_>>(), false);
}
