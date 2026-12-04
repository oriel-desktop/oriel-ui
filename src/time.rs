//! What time it is on this thread, for everything that goes by time:
//! timers, animations, long presses, double clicks, the fading of bars.
//!
//! It is the machine's, unless a `Session` holds a time of the thread's
//! own (`Own`): one that stands still until it is moved on, so that what a
//! view does over a second can be gone through at once and comes out the
//! same however fast the machine is. Whatever asks the time asks here, so
//! that a press stamped with one time is never measured against another.

use std::cell::Cell;
use std::time::{Duration, Instant};

thread_local! {
    /// How many hold a time of the thread's own, and what it is.
    static OWN: Cell<(u32, Instant)> = Cell::new((0, Instant::now()));
}

/// The time now: the thread's own while it has one, else the machine's.
pub(crate) fn now() -> Instant {
    match OWN.get() {
        (0, _) => Instant::now(),
        (_, at) => at,
    }
}

/// Keeps the thread on a time of its own, which begins at the machine's
/// and moves only when moved. The thread goes by the machine's again when
/// the last of these is dropped; while there are several they share one.
pub(crate) struct Own(());

impl Own {
    pub fn new() -> Self {
        let (held, at) = OWN.get();
        let at = if held == 0 { Instant::now() } else { at };
        OWN.set((held + 1, at));
        Self(())
    }

    /// Moves the thread's time on by `by`.
    pub fn advance(&self, by: Duration) {
        let (held, at) = OWN.get();
        OWN.set((held, at + by));
    }
}

impl Drop for Own {
    fn drop(&mut self) {
        let (held, at) = OWN.get();
        OWN.set((held - 1, at));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_of_its_own_stands_still_until_moved() {
        let own = Own::new();
        let t0 = now();
        std::thread::sleep(Duration::from_millis(2));
        assert_eq!(now(), t0);
        own.advance(Duration::from_secs(3));
        assert_eq!(now(), t0 + Duration::from_secs(3));
        // A second holder shares it, and it lasts as long as either.
        let other = Own::new();
        drop(own);
        assert_eq!(now(), t0 + Duration::from_secs(3));
        drop(other);
        assert!(now() < t0 + Duration::from_secs(3), "the machine's again");
    }
}
