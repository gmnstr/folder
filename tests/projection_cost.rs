//! What validating an accepted projection is allowed to cost.
//!
//! `State::check_accounting_state` runs on every `Kernel::projection` call, on
//! every acceptance and on every recovery. Its job is to prove that each covered
//! message is represented by the block its cover names, and — since a summary
//! stands at the earliest token of everything it represents — that no two blocks
//! claim one position.
//!
//! The natural spelling of the first rule asks, per covered message, "is this
//! message inside this block?", and answering that by walking the block's sources
//! makes validation quadratic in a block's width: a single fold over N messages
//! costs N walks of an N-element tree. A fold of a few thousand messages is an
//! ordinary shape, and the cost lands on recovery, where it is least affordable.
//!
//! The fix caches one source set per block and walks each block once. This binary
//! counts allocations rather than seconds, because a timing assertion on a shared
//! machine is a flake and the defect is structural: per-message walks allocate per
//! message, one per block allocates per block. The assertion is the growth ratio
//! between two widths rather than an absolute count, so it tracks the shape of the
//! cost and not the allocator's bookkeeping.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use folder_core::history::History;
use folder_core::kernel::{Disposition, FoldRange, Kernel, Op, ProposalDef};
use folder_core::ProposalId;

struct Counting;

// The counter is per thread on purpose: the test harness runs these tests in
// parallel, and a process-wide counter would charge one test for another's
// allocations. A `Cell` needs no destructor, so reading it inside the allocator
// cannot itself allocate.
thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

fn count_one() {
    let _ = ALLOCATIONS.try_with(|count| count.set(count.get() + 1));
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = System.alloc(layout);
        if !pointer.is_null() {
            count_one();
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        System.dealloc(pointer, layout);
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let moved = System.realloc(pointer, layout, new_size);
        if !moved.is_null() {
            count_one();
        }
        moved
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn allocations_in<T>(body: impl FnOnce() -> T) -> (T, usize) {
    ALLOCATIONS.with(|count| count.set(0));
    let value = body();
    (value, ALLOCATIONS.with(|count| count.get()))
}

/// A kernel holding one accepted block that folds — and covers — all `n` messages.
fn one_wide_block(n: usize) -> Kernel {
    wide_block(n).1
}

/// The same, with the history the kernel was built against.
fn wide_block(n: usize) -> (History, Kernel) {
    let mut h = History::new();
    for i in 0..n {
        h.append(format!("message {}", i + 1));
    }
    let mut k = Kernel::new(&h);
    let v = k.issue_view(&h).expect("view");
    let op = {
        let view = k.view(v).expect("issued view");
        Op::FoldRange {
            range: FoldRange {
                start: view.msg_ref_at(0).expect("start ref").into(),
                end: view.msg_ref_at(n - 1).expect("end ref").into(),
            },
            children: vec![],
            summary: "all".to_string(),
            tier: 1,
        }
    };
    let dispositions: Vec<Disposition> = h.items().iter().map(|m| Disposition::cover(m.id, 0)).collect();
    let def = ProposalDef { id: ProposalId(1), base_view: v, ops: vec![op], dispositions };
    let prepared = k.prepare(&h, def).expect("prepare");
    k.accept(&h, &prepared).expect("accept");
    (h, k)
}

/// Allocations spent validating the projection of one block covering `n` messages.
fn validation_allocations(n: usize) -> usize {
    let k = one_wide_block(n);
    let (projection, count) = allocations_in(|| k.projection());
    let projection = projection.expect("the accepted projection validates").expect("a projection exists");
    assert_eq!(projection.len(), n, "one entry per covered message");
    count
}

/// Allocations spent rendering the projection of one block covering `n` messages.
fn render_allocations(n: usize) -> usize {
    let (h, k) = wide_block(n);
    let (rendered, count) = allocations_in(|| k.render(&h));
    let rendered = rendered.expect("the accepted projection renders");
    assert_eq!(rendered.len(), 1, "one summary stands for the whole block");
    count
}

#[test]
fn rendering_a_wide_block_costs_work_proportional_to_its_width() {
    // Four times the width, at sizes where the fixed cost of one render is small
    // next to the per-message work. Answering `check_cover` from a fresh walk of
    // the block's sources makes four times the width cost about fifteen times the
    // work; one cached source set per block keeps the ratio under four.
    let narrow = render_allocations(256);
    let wide = render_allocations(1024);

    assert!(
        wide < 8 * narrow,
        "rendering 1024 covered messages allocated {wide} against {narrow} for 256 — \
         growth is per-message, not per-block"
    );
}

#[test]
fn rendering_a_wide_block_stays_within_a_small_multiple_of_its_width() {
    let width = 1024;
    let count = render_allocations(width);

    // The cached spelling allocates a handful of containers plus one source set
    // per block. A per-message walk at this width allocated 179,253 — over two
    // orders of magnitude past this bound.
    assert!(
        count < 32 * width,
        "rendering {width} covered messages allocated {count} — expected a small multiple of the width"
    );
}

#[test]
fn validating_a_wide_block_costs_work_proportional_to_its_width() {
    let narrow = validation_allocations(64);
    let wide = validation_allocations(256);

    // Four times the width. A per-message walk over an N-source block costs N walks
    // of N nodes, so this ratio would be about sixteen; one walk per block leaves
    // it near four. Six is the midpoint with room for container growth on either
    // side of the boundary, and it is not reachable by a per-message walk.
    assert!(
        wide < 6 * narrow,
        "validating 256 covered messages allocated {wide} against {narrow} for 64 — \
         growth is per-message, not per-block"
    );
}

#[test]
fn validating_a_wide_block_stays_within_a_small_multiple_of_its_width() {
    let width = 1024;
    let count = validation_allocations(width);

    // The per-block spelling needs a handful of containers per message: binding
    // positions, cover claims, position claims, the rendering set and the output.
    // A per-message walk needs one insertion per (message, source) pair, which at
    // this width is over a million — two orders of magnitude past this bound.
    assert!(
        count < 32 * width,
        "validating {width} covered messages allocated {count} — expected a small multiple of the width"
    );
}
