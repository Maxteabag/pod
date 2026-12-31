//! One request at a time for one thing, whatever asks for it meanwhile.

use std::sync::atomic::{AtomicU64, Ordering};

/// One request at a time, and one more when it was asked for meanwhile.
#[derive(Default)]
pub(super) struct Once {
    running: bool,
    again: bool,
}

impl Once {
    pub fn begin(&mut self) -> bool {
        self.again = self.running;
        !std::mem::replace(&mut self.running, true)
    }

    pub fn end(&mut self) -> bool {
        self.running = false;
        std::mem::take(&mut self.again)
    }
}

/// `Once`, for what a person may lose the right to read. An answer that was
/// on its way at that moment is not taken any more.
#[derive(Default)]
pub(super) struct Reading {
    once: Once,
    turn: u64,
}

impl Reading {
    /// The number the answer has to come with, if one is to be asked for. No
    /// two have the same, so what an earlier visit asked for is never taken
    /// for what this one waits for.
    pub fn begin(&mut self) -> Option<u64> {
        static TURNS: AtomicU64 = AtomicU64::new(1);
        if !self.once.begin() {
            return None;
        }
        self.turn = TURNS.fetch_add(1, Ordering::Relaxed);
        Some(self.turn)
    }

    pub fn waits_for(&self, turn: u64) -> bool {
        self.once.running && self.turn == turn
    }

    pub fn is_running(&self) -> bool {
        self.once.running
    }

    /// Whether it is to be read again.
    pub fn end(&mut self) -> bool {
        self.once.end()
    }

    /// The answer that is under way is let go. Whether there was one.
    pub fn drop_answer(&mut self) -> bool {
        self.once.again = false;
        std::mem::take(&mut self.once.running)
    }
}
