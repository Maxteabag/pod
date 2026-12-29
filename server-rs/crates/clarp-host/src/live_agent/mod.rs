//! What is shared by the models that follow the user's words while they speak.
//!
//! The words come faster than a model reads them, so only the newest wait to be read
//! ([`Stream`]). Every time a model was asked is kept for the user to see ([`inspector`]), and
//! so is what it looked up and found ([`brief`]). Where the words come from and are kept, which
//! model reads them and what it may do belong to the feature that listens: a recording's is
//! `features::recordings::live_agent`.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "a recording's model looks nothing up; a call's will"
    )
)]
pub(crate) mod brief;
pub(crate) mod inspector;

use inspector::Segment;
use serde_json::{Value, json};

/// The newest words, waiting to be read. Nothing here judges them: newer ones take the place of
/// those nobody took.
#[derive(Default)]
pub(crate) struct Stream<T> {
    /// The number of the last words that came. The first are number 1.
    pub revision: u64,
    /// Those of them that had not settled, which stay until the next come.
    pub unsettled: String,
    /// What came with them, until it is taken.
    waiting: Option<T>,
}

impl<T> Stream<T> {
    /// Takes in words. `false` where as new or newer ones came before: then nothing changes.
    pub fn offer(&mut self, revision: u64, unsettled: &str, value: T) -> bool {
        if revision <= self.revision {
            return false;
        }
        self.revision = revision;
        unsettled.clone_into(&mut self.unsettled);
        self.waiting = Some(value);
        true
    }

    /// The newest words and their number, where nobody took them since they came.
    pub fn take(&mut self) -> Option<(u64, T)> {
        self.waiting.take().map(|value| (self.revision, value))
    }
}

/// The settled words as a model is shown them.
pub(crate) fn told(segments: &[Segment]) -> Vec<Value> {
    segments
        .iter()
        .map(|segment| {
            json!({
                "segment": segment.seq, "at": at(segment.start_ms),
                "speaker": segment.speaker, "text": segment.text,
            })
        })
        .collect()
}

/// Minutes and seconds since the words began.
pub(crate) fn at(ms: Option<u64>) -> Option<String> {
    ms.map(|ms| format!("{}:{:02}", ms / 60_000, ms / 1000 % 60))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
