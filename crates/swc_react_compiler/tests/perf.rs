//! Run the compiler allocation budgets with a pre-resolved SWC program.
//! Parsing, the resolver and the final printer stay outside the counters.
mod common;
use oxc_span::SourceType;
use react_compiler_test_support::allocations::{self, CountingAlloc};
use swc_react_compiler::options::PluginOptions;

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

react_compiler_test_support::allocation_tests!(compile_measured);

fn compile_measured<const REWRITE: bool>(
    source: &str,
    ty: SourceType,
    options: PluginOptions,
) -> allocations::AllocMetrics {
    common::resolved(source, ty, |mut program, file, unresolved, top, comments| {
        let (result, metrics) = allocations::count(|| {
            swc_react_compiler::compile(
                &mut program,
                file,
                unresolved,
                top,
                options,
                Some(comments),
            )
        });
        let report = result.unwrap();
        assert_eq!(report.compiled > 0, REWRITE, "{:?}", report.diagnostics);
        assert!(
            !report.fatal && report.diagnostics.is_empty(),
            "unexpected result: {:?}",
            report.diagnostics
        );
        metrics
    })
}
