//! Run the compiler allocation budgets with a pre-resolved SWC program.
//! Parsing, the resolver and the final printer stay outside the counters.
#[path = "../../../crates/oxc_react_compiler/tests/common/allocations.rs"]
mod allocations;
mod common;
#[path = "../../../crates/oxc_react_compiler/tests/common/perf_lowering_env.rs"]
mod perf_lowering_env;
#[path = "../../../crates/oxc_react_compiler/tests/common/perf_scopes_deps_promote.rs"]
mod perf_scopes_deps_promote;
#[path = "../../../crates/oxc_react_compiler/tests/common/perf_ssa_rename.rs"]
mod perf_ssa_rename;
#[path = "../../../crates/oxc_react_compiler/tests/common/perf_types_validators.rs"]
mod perf_types_validators;

use oxc_span::SourceType;
use swc_react_compiler::options::PluginOptions;

fn compile_measured(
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
        assert!(
            report.compiled > 0 && !report.fatal && report.diagnostics.is_empty(),
            "unexpected result: {:?}",
            report.diagnostics
        );
        metrics
    })
}
