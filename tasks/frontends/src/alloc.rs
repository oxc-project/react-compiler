//! Single-threaded allocation check, separate from timing.
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

static ALLOCS: AtomicUsize = AtomicUsize::new(0);

struct Count;

#[global_allocator]
static ALLOCATOR: Count = Count;

// SAFETY: All requests are forwarded unchanged to System. The default
// realloc and alloc_zeroed implementations also route through alloc.
unsafe impl GlobalAlloc for Count {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Relaxed);
        // SAFETY: The caller provided a valid layout.
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: ptr came from System with the same layout.
        unsafe { System.dealloc(ptr, layout) }
    }
}

pub fn count(run: impl FnOnce()) -> usize {
    let start = ALLOCS.load(Relaxed);
    run();
    ALLOCS.load(Relaxed) - start
}
