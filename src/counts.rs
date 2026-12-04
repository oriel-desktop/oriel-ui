//! How much work the library did, counted for tests that say what a change
//! costs: that hovering is only painted, that a row of a list changing makes
//! only that row again, that typing a letter shapes one line. Timing would
//! say the same less surely, and differently on each machine.
//!
//! The counts are the thread's own, as the runtime and the tree are, and
//! kept only when the library is built for its tests; elsewhere counting
//! is nothing.

/// What was done since the counts were last taken.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Counts {
    /// Frames laid out and placed, not only painted.
    pub layouts: usize,
    /// Times Taffy asked a text or an image how big it is, which it does
    /// only for what it lays out again rather than keeps, but several
    /// times for each (as big as it would be, as small as it can be, in
    /// the room it has).
    pub measured: usize,
    /// Paragraphs shaped.
    pub shaped: usize,
    /// Glyphs rasterized into an atlas.
    pub rasterized: usize,
    /// Nodes of the tree made.
    pub nodes: usize,
    /// Signals, memos and effects made.
    pub reactive: usize,
}

#[cfg(test)]
thread_local! {
    static COUNTS: std::cell::Cell<Counts> = Default::default();
}

/// Counts something done.
#[inline(always)]
pub(crate) fn add(f: impl FnOnce(&mut Counts)) {
    #[cfg(test)]
    COUNTS.with(|c| {
        let mut n = c.get();
        f(&mut n);
        c.set(n);
    });
    #[cfg(not(test))]
    let _ = f;
}

/// What was done since the last time they were taken, which starts them
/// again from nothing.
#[cfg(test)]
pub(crate) fn take() -> Counts {
    COUNTS.with(|c| c.take())
}
