//! Allocation bounds for the OXC compiler and lint entrypoints.

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    fmt::Write as _,
    sync::{
        Mutex, Once, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
};

use oxc_allocator::Allocator;
use oxc_parser::Source;
use oxc_react_compiler::{CompileResult, PluginOptions, compile, lint};
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;
use react_compiler_test_support::pipeline::oxlint_options;

static SYSTEM: System = System;
static SERIAL_LOCK: Mutex<()> = Mutex::new(());
static WARMUP_ONCE: Once = Once::new();
static ACTIVE_COUNTERS: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static THREAD_COUNTING: Cell<bool> = const { Cell::new(false) };
    static THREAD_ALLOC_OPS: Cell<usize> = const { Cell::new(0) };
}

struct CountingAlloc;

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

#[inline]
fn record_thread_alloc() {
    if ACTIVE_COUNTERS.load(Ordering::Relaxed) != 0 {
        let _ = THREAD_COUNTING.try_with(|active| {
            if active.get() {
                let _ = THREAD_ALLOC_OPS.try_with(|ops| ops.set(ops.get().saturating_add(1)));
            }
        });
    }
}

// SAFETY: Delegates directly to `std::alloc::System` with identical layouts;
// `const`-initialized TLS updates never allocate or unwind.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record_thread_alloc();
        // SAFETY: Caller upholds `GlobalAlloc::alloc` layout invariants.
        unsafe { SYSTEM.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: Caller upholds `GlobalAlloc::dealloc` invariants.
        unsafe { SYSTEM.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record_thread_alloc();
        // SAFETY: Caller upholds `GlobalAlloc::realloc` invariants.
        unsafe { SYSTEM.realloc(ptr, layout, new_size) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record_thread_alloc();
        // SAFETY: Caller upholds `GlobalAlloc::alloc_zeroed` layout invariants.
        unsafe { SYSTEM.alloc_zeroed(layout) }
    }
}

struct CountGuard;

impl CountGuard {
    fn start() -> Self {
        THREAD_ALLOC_OPS.with(|ops| ops.set(0));
        ACTIVE_COUNTERS.fetch_add(1, Ordering::SeqCst);
        THREAD_COUNTING.with(|active| active.set(true));
        Self
    }

    fn ops(&self) -> usize {
        THREAD_ALLOC_OPS.with(Cell::get)
    }
}

impl Drop for CountGuard {
    fn drop(&mut self) {
        THREAD_COUNTING.with(|active| active.set(false));
        ACTIVE_COUNTERS.fetch_sub(1, Ordering::SeqCst);
    }
}

fn warm_up_statics() {
    WARMUP_ONCE.call_once(|| {
        let allocator = Allocator::new_in_parent(&SYSTEM);
        let src = "export function Warmup(props: any) { return <div>{props.a}</div>; }";
        let parsed = Source::from_str(src, SourceType::tsx().with_module(true), &allocator).parse();
        let semantic =
            SemanticBuilder::new().with_build_nodes(true).build(&parsed.program).semantic;
        let _ = compile(&parsed.program, &semantic, &allocator, PluginOptions::default());
        let _ = lint(&parsed.program, &semantic, &allocator, oxlint_options());
    });
}

#[test]
fn feature_gated_pipeline_and_smallvec_visitors_bound_heap_allocations() {
    let _lock = SERIAL_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    warm_up_statics();

    // 25 simple pure components without hooks, loops, try, labels, or manual memo.
    // Measured on upstream/main (debug): lint = 7,777 ops, compile = 20,414 ops
    // (including 25 GlobalRegistry allow-list HashSet<String> copies and heap-allocated
    // HIR identifier visitor Vecs). With feature gating + SmallVec visitors + zero-alloc
    // validate_no_capitalized_calls: lint = 4,577 ops (-41%), compile = 14,264 ops (-30%).
    let mut src = String::new();
    for i in 0..25 {
        let _ = writeln!(
            src,
            "export function SimpleCard{i}(props: any) {{\n  const item = {{ id: {i}, label: props.label }};\n  return <div data-id={{item.id}}>{{item.label}}</div>;\n}}"
        );
    }

    let lint_allocator = Allocator::new_in_parent(&SYSTEM);
    let lint_parsed =
        Source::from_str(&src, SourceType::tsx().with_module(true), &lint_allocator).parse();
    assert!(lint_parsed.diagnostics.is_empty());
    let lint_semantic =
        SemanticBuilder::new().with_build_nodes(true).build(&lint_parsed.program).semantic;
    let opts = oxlint_options();

    let lint_ops = {
        let guard = CountGuard::start();
        let res = lint(&lint_parsed.program, &lint_semantic, &lint_allocator, opts);
        assert!(!res.fatal && res.diagnostics.is_empty());
        guard.ops()
    };

    assert!(
        lint_ops < 6_000,
        "expected feature-gated lint + SmallVec visitors to use < 6,000 heap ops on 25 simple components, got {lint_ops}"
    );

    let compile_allocator = Allocator::new_in_parent(&SYSTEM);
    let compile_parsed =
        Source::from_str(&src, SourceType::tsx().with_module(true), &compile_allocator).parse();
    assert!(compile_parsed.diagnostics.is_empty());
    let compile_semantic =
        SemanticBuilder::new().with_build_nodes(true).build(&compile_parsed.program).semantic;

    let compile_ops = {
        let guard = CountGuard::start();
        let res = compile(
            &compile_parsed.program,
            &compile_semantic,
            &compile_allocator,
            PluginOptions::default(),
        );
        assert!(matches!(res, CompileResult::Success { output: Some(_), .. }));
        guard.ops()
    };

    assert!(
        compile_ops < 16_500,
        "expected feature-gated compile + SmallVec visitors to use < 16,500 heap ops on 25 simple components, got {compile_ops}"
    );
}
