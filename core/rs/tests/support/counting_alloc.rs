//! A counting global allocator for the allocation tests of ontos-core and ontos-codec, shared
//! through `#[path]` (Bitspark/ontos#45). Its counters are per thread, so tests running in
//! parallel do not see each other's allocations. Including it installs it as the test binary's
//! `#[global_allocator]`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

/// What one thread asked of the allocator: calls, and the bytes requested by `alloc` (a
/// `realloc` is counted as a call only; a test that allows one says why).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub allocs: usize,
    pub alloc_bytes: usize,
    pub reallocs: usize,
    pub deallocs: usize,
}

thread_local! {
    static COUNTS: Cell<Counts> = const {
        Cell::new(Counts { allocs: 0, alloc_bytes: 0, reallocs: 0, deallocs: 0 })
    };
}

fn record(change: impl FnOnce(&mut Counts)) {
    // `try_with`: an allocator must not panic, even while the thread is being torn down.
    let _ = COUNTS.try_with(|cell| {
        let mut counts = cell.get();
        change(&mut counts);
        cell.set(counts);
    });
}

struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record(|c| {
            c.allocs += 1;
            c.alloc_bytes += layout.size();
        });
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record(|c| {
            c.allocs += 1;
            c.alloc_bytes += layout.size();
        });
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record(|c| c.reallocs += 1);
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        record(|c| c.deallocs += 1);
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// Runs `f` and returns what it allocated on this thread.
pub fn measure<R>(f: impl FnOnce() -> R) -> (R, Counts) {
    COUNTS.with(|cell| cell.set(Counts::default()));
    let result = f();
    (result, COUNTS.with(Cell::get))
}
