//! The same counting allocator and measured region for both compiler frontends.
use oxc_span::SourceType;
use react_compiler_core::options::PluginOptions;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, Once};

pub static SYSTEM: System = System;
static SERIAL_LOCK: Mutex<()> = Mutex::new(());
static WARMUP_ONCE: Once = Once::new();
static ACTIVE_COUNTERS: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static THREAD_COUNTING: Cell<bool> = const { Cell::new(false) };
    static THREAD_ALLOC_OPS: Cell<usize> = const { Cell::new(0) };
    static THREAD_ALLOC_BYTES: Cell<usize> = const { Cell::new(0) };
}

pub struct CountingAlloc;

#[inline]
fn record_thread_alloc(bytes: usize) {
    if ACTIVE_COUNTERS.load(Ordering::Relaxed) != 0 {
        let _ = THREAD_COUNTING.try_with(|active| {
            if active.get() {
                let _ = THREAD_ALLOC_OPS.try_with(|ops| ops.set(ops.get().saturating_add(1)));
                let _ = THREAD_ALLOC_BYTES
                    .try_with(|total| total.set(total.get().saturating_add(bytes)));
            }
        });
    }
}

// SAFETY: Every method delegates directly to `std::alloc::System` with identical
// arguments and preconditions; `const`-initialized TLS updates never allocate or unwind.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record_thread_alloc(layout.size());
        // SAFETY: Caller upholds `GlobalAlloc::alloc` layout invariants.
        unsafe { SYSTEM.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: Caller upholds `GlobalAlloc::dealloc` layout invariants.
        unsafe { SYSTEM.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record_thread_alloc(new_size);
        // SAFETY: Caller upholds `GlobalAlloc::realloc` layout invariants.
        unsafe { SYSTEM.realloc(ptr, layout, new_size) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record_thread_alloc(layout.size());
        // SAFETY: Caller upholds `GlobalAlloc::alloc_zeroed` layout invariants.
        unsafe { SYSTEM.alloc_zeroed(layout) }
    }
}

struct CountGuard;

impl CountGuard {
    fn start() -> Self {
        THREAD_ALLOC_OPS.with(|ops| ops.set(0));
        THREAD_ALLOC_BYTES.with(|bytes| bytes.set(0));
        ACTIVE_COUNTERS.fetch_add(1, Ordering::SeqCst);
        THREAD_COUNTING.with(|active| active.set(true));
        Self
    }

    fn snapshot(&self) -> (usize, usize) {
        (THREAD_ALLOC_OPS.with(Cell::get), THREAD_ALLOC_BYTES.with(Cell::get))
    }
}

impl Drop for CountGuard {
    fn drop(&mut self) {
        THREAD_COUNTING.with(|active| active.set(false));
        ACTIVE_COUNTERS.fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Debug, Clone, Copy)]
pub struct AllocMetrics {
    pub heap_ops: usize,
    pub heap_bytes: usize,
}

pub fn count<T>(compile: impl FnOnce() -> T) -> (T, AllocMetrics) {
    let guard = CountGuard::start();
    let result = compile();
    let (heap_ops, heap_bytes) = guard.snapshot();
    (result, AllocMetrics { heap_ops, heap_bytes })
}

pub type Compile = fn(&str, SourceType, PluginOptions) -> AllocMetrics;

fn measure_compile(
    compile: Compile,
    source: &str,
    ty: SourceType,
    options: PluginOptions,
) -> AllocMetrics {
    WARMUP_ONCE.call_once(|| {
        let warmup = "export function Warmup(props: any) { const x = { a: props.a }; return <div>{x.a}</div>; }";
        compile(warmup, SourceType::tsx(), PluginOptions::default());
    });
    compile(source, ty, options)
}

#[allow(clippy::cast_precision_loss)]
fn ratio(large: usize, small: usize) -> f64 {
    (large as f64) / (small.max(1) as f64)
}

mod aliasing_ranges;
pub use aliasing_ranges::perf_aliasing_ranges_chained_mutations_linear_scaling;
pub use aliasing_ranges::perf_loop_mutations_aliasing_effects_linear_scaling;
pub use aliasing_ranges::perf_sibling_async_closures_linear_scaling;

mod lowering_env;
pub use lowering_env::{
    perf_many_components, perf_multi_component_linear_lowering_scaling, perf_no_react,
};

mod scopes_deps_promote;
pub use scopes_deps_promote::perf_optional_member_chain_fixpoint_converges_fast;
pub use scopes_deps_promote::perf_single_rich_linear_scope_and_dep_scaling;

mod ssa_rename;
pub use ssa_rename::perf_enter_ssa_bounded_allocs_on_sequential_blocks;
pub use ssa_rename::perf_enter_ssa_cfg_many_sequential_blocks_fixture;
pub use ssa_rename::perf_rename_variables_linear_in_nested_closures;

mod types_validators;
pub use types_validators::perf_deep_ternary_linear_type_inference_scaling;

#[macro_export]
macro_rules! allocation_tests {
    ($adapter:ident) => {
        $crate::register_tests!(allocations, $adapter::<false>, perf_no_react);
        $crate::register_tests!(
            allocations,
            $adapter::<true>,
            perf_many_components,
            perf_loop_mutations_aliasing_effects_linear_scaling,
            perf_sibling_async_closures_linear_scaling,
            perf_aliasing_ranges_chained_mutations_linear_scaling,
            perf_multi_component_linear_lowering_scaling,
            perf_single_rich_linear_scope_and_dep_scaling,
            perf_optional_member_chain_fixpoint_converges_fast,
            perf_rename_variables_linear_in_nested_closures,
            perf_enter_ssa_bounded_allocs_on_sequential_blocks,
            perf_enter_ssa_cfg_many_sequential_blocks_fixture,
            perf_deep_ternary_linear_type_inference_scaling,
        );
    };
}
