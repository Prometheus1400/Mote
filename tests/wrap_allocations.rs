//! An open paragraph is wrapped again for each delta of a reply, so wrapping
//! must not allocate for each character. When it did, one long paragraph cost
//! milliseconds a delta and hundreds of megabytes of the allocator's memory.
//!
//! The allocator of this suite counts for one thread at a time, so other tests
//! running beside this one don't change the count.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use mote::clients::tui::{Span, StyledLine, Token, wrap_styled_line};

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

struct Counting;

fn count() {
    // A thread that is ending has no counter left, and nothing reads one.
    let _ = ALLOCATIONS.try_with(|count| count.set(count.get() + 1));
}

// SAFETY: every call goes on to the system's allocator unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller upholds `alloc`'s contract for `layout`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count();
        // SAFETY: the caller upholds `alloc_zeroed`'s contract.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count();
        // SAFETY: `pointer` came from `System` with `layout`, as the caller upholds.
        unsafe { System.realloc(pointer, layout, size) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        // SAFETY: `pointer` came from `System` with `layout`, as the caller upholds.
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

#[test]
fn wrapping_a_long_line_does_not_allocate_for_each_character() {
    let text = "plain words ".repeat(1_000);
    let line = StyledLine::new(vec![Span::new(text.clone(), Token::new("text.primary"))]);

    let before = ALLOCATIONS.get();
    let rows = wrap_styled_line(&line, 80);
    let allocations = ALLOCATIONS.get() - before;

    let wrapped: String = rows.iter().map(StyledLine::plain_text).collect();
    assert_eq!(wrapped, text);
    assert!(
        allocations < text.len() / 2,
        "{allocations} allocations for {} characters",
        text.len()
    );
}
