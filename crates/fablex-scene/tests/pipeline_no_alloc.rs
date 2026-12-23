//! Proves that `PipelineRegistry::evaluate` performs zero heap allocations when tracing is
//! disabled and at most `STACK_CONTRIBUTION_CAP` (32) contributions participate.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use fablex_bridge_api::{HookContext, HookPoint, Op};
use fablex_scene::{PipelineCallback, PipelineRegistry, STACK_CONTRIBUTION_CAP};

struct CountingAlloc;

static COUNTING: AtomicBool = AtomicBool::new(false);
static ALLOCS: AtomicUsize = AtomicUsize::new(0);

#[allow(unsafe_code)]
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNTING.load(Ordering::Relaxed) {
            ALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

#[test]
fn evaluate_with_32_contributions_does_zero_heap_allocations() {
    let reg = PipelineRegistry::new();
    for i in 0..16 {
        reg.register_constant(format!("add_{i:02}"), "economy.price", Op::Add(1.0))
            .unwrap();
    }
    for i in 0..16 {
        reg.register(
            format!("mul_{i:02}"),
            "economy.price",
            PipelineCallback::Multiply(Arc::new(|_, _| Some(1.0))),
        )
        .unwrap();
    }
    assert_eq!(reg.count_for("economy.price"), STACK_CONTRIBUTION_CAP);

    let ctx = HookContext::new(HookPoint::PriceCalc);
    // Warm thread-locals once before counting.
    let warmup = reg.evaluate("economy.price", 100.0, &ctx);
    assert_eq!(warmup.value, 116.0);

    ALLOCS.store(0, Ordering::SeqCst);
    COUNTING.store(true, Ordering::SeqCst);
    let out = reg.evaluate("economy.price", 100.0, &ctx);
    COUNTING.store(false, Ordering::SeqCst);

    let allocs = ALLOCS.load(Ordering::SeqCst);
    assert_eq!(out.value, 116.0);
    assert_eq!(
        allocs, 0,
        "expected 0 heap allocations for {STACK_CONTRIBUTION_CAP} contributions, got {allocs}"
    );
}
