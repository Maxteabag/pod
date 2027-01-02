//! Somebody looks at the time again in a moment, and never two at once.

/// A look goes with the organization that it was begun in, so another one is
/// begun when that may be gone. Only the newest counts.
#[derive(Default)]
pub(super) struct Ticks {
    newest: u64,
    waits: bool,
}

impl Ticks {
    /// The number of the next one. None while one is on its way.
    pub fn begin(&mut self) -> Option<u64> {
        if std::mem::replace(&mut self.waits, true) {
            return None;
        }
        self.newest += 1;
        Some(self.newest)
    }

    /// Whether this is the one that is waited for. It is not any more.
    pub fn ends(&mut self, number: u64) -> bool {
        self.newest == number && std::mem::take(&mut self.waits)
    }

    /// The one on its way may never come.
    pub fn forget(&mut self) {
        self.waits = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_is_one_at_a_time() {
        let mut ticks = Ticks::default();
        let first = ticks.begin().unwrap();
        assert!(ticks.begin().is_none(), "one is on its way");
        ticks.forget();
        let second = ticks.begin().unwrap();
        assert!(!ticks.ends(first), "it came after all, and another one is waited for");
        assert!(ticks.begin().is_none(), "so it begins none");
        assert!(ticks.ends(second));
        assert!(!ticks.ends(second), "once");
        assert!(ticks.begin().is_some());
    }
}
