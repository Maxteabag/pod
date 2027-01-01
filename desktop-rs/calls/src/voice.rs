//! Whether the other person's microphone is on.
//!
//! A phone opens none for somebody who goes in muted, or who does not let the
//! app use it. Then there is no microphone of theirs in the call at all, and
//! whoever hears nothing wants to know why.

use std::time::{Duration, Instant};

/// Whoever comes in brings their microphone a moment later. This is longer
/// than that takes, and the phones wait as long.
const COMES: Duration = Duration::from_secs(5);

/// Since when somebody has been in the call without a microphone.
#[derive(Default)]
pub(crate) struct Voice(Option<Instant>);

impl Voice {
    /// `muted` is what is known of their microphone: nothing where there is
    /// none.
    pub fn is_off(&mut self, muted: Option<bool>, now: Instant) -> bool {
        let Some(muted) = muted else { return now.duration_since(*self.0.get_or_insert(now)) >= COMES };
        self.0 = None;
        muted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What it says each second.
    fn said(microphone: &[Option<bool>]) -> Vec<bool> {
        let (mut voice, began) = (Voice::default(), Instant::now());
        microphone.iter().zip(0..).map(|(muted, second)| voice.is_off(*muted, began + Duration::from_secs(second))).collect()
    }

    #[test]
    fn whoever_brings_no_microphone_is_muted() {
        assert_eq!(said(&[None; 8]), [false, false, false, false, false, true, true, true]);
    }

    #[test]
    fn a_microphone_says_itself_whether_it_is_on() {
        assert_eq!(said(&[None, None, Some(false), Some(true), Some(true), Some(false)]), [false, false, false, true, true, false]);
    }

    /// It can come at any time, and one that goes away is waited for again.
    #[test]
    fn a_microphone_that_comes_late_is_on_at_once() {
        let mut seconds = vec![None; 7];
        seconds.extend([Some(false), None, None, None, None, None, None]);
        let on = [false, false, false, false, false];
        assert_eq!(said(&seconds), [&on[..], &[true, true, false], &on[..], &[true]].concat());
    }
}
