//! Deterministic allocation-count regression tests for multi-component lowering
//! and per-file `CompiledEnvironmentTemplate` reuse.

use super::{SERIAL_LOCK, measure_compile, ratio};
use oxc_span::SourceType;
use react_compiler_core::options::PluginOptions;
use std::fmt::Write as _;
use std::sync::PoisonError;

fn gen_multi_component(count: usize) -> String {
    let mut s = String::new();
    for i in 0..count {
        for k in 0..120 {
            let _ = writeln!(s, "const k_{i}_{k} = {k};");
        }
        let _ = writeln!(
            s,
            "export function Comp{i}(props: any) {{\n  return <div data-k={{k_{i}_0}}>{{props.v}}</div>;\n}}"
        );
    }
    s
}

pub fn perf_multi_component_linear_lowering_scaling(compile: super::Compile) {
    let _lock = SERIAL_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let st = SourceType::tsx().with_module(true);
    let m_small = measure_compile(compile, &gen_multi_component(10), st, PluginOptions::default());
    let m_large = measure_compile(compile, &gen_multi_component(40), st, PluginOptions::default());
    let ops_r = ratio(m_large.heap_ops, m_small.heap_ops);
    let bytes_r = ratio(m_large.heap_bytes, m_small.heap_bytes);
    assert!(
        ops_r < 6.0 && bytes_r < 6.0,
        "multi-component lowering scaling ratio ops={ops_r:.2}x bytes={bytes_r:.2}x >= 6.0x (M=10: {} ops/{} B, M=40: {} ops/{} B)",
        m_small.heap_ops,
        m_small.heap_bytes,
        m_large.heap_ops,
        m_large.heap_bytes,
    );
}
