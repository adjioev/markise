//! Work counters of the editing planners on this thread (diagnostics and tests, issue #302):
//! how many content bytes they inline-parsed, how many per-line edits they built and how many
//! content lines leaf views copied. A keystroke in a huge paragraph must stay bounded in all
//! three; a test that reads them fails on whole-paragraph work, without timing.

use std::cell::Cell;

thread_local! {
    static INLINE_BYTES: Cell<u64> = const { Cell::new(0) };
    static EDIT_ITEMS: Cell<u64> = const { Cell::new(0) };
    static LEAF_LINES: Cell<u64> = const { Cell::new(0) };
}

/// The counters so far on this thread.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Work {
    /// Content bytes handed to the inline parser for leaves and cells.
    pub inline_bytes: u64,
    /// Edits collected into patch sets by the planners.
    pub edit_items: u64,
    /// Content lines copied into leaf views.
    pub leaf_lines: u64,
}

impl Work {
    /// The work done since `earlier` (a value read before).
    pub fn since(self, earlier: Work) -> Work {
        Work {
            inline_bytes: self.inline_bytes - earlier.inline_bytes,
            edit_items: self.edit_items - earlier.edit_items,
            leaf_lines: self.leaf_lines - earlier.leaf_lines,
        }
    }
}

/// Reads the counters of this thread.
pub fn work() -> Work {
    Work {
        inline_bytes: INLINE_BYTES.with(Cell::get),
        edit_items: EDIT_ITEMS.with(Cell::get),
        leaf_lines: LEAF_LINES.with(Cell::get),
    }
}

fn add(c: &'static std::thread::LocalKey<Cell<u64>>, n: usize) {
    c.with(|v| v.set(v.get() + n as u64));
}

pub(crate) fn inline_parsed(bytes: usize) {
    add(&INLINE_BYTES, bytes);
}

pub(crate) fn edits_built(items: usize) {
    add(&EDIT_ITEMS, items);
}

pub(crate) fn leaf_copied(lines: usize) {
    add(&LEAF_LINES, lines);
}
