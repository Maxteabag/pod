//! What the user is shown of a model that follows their words: the words, and each time it was
//! asked about them, with what it made of them and why.
use serde::{Deserialize, Serialize};
use std::time::Instant;

/// How many characters of the newest words stand with a check, for the user to see which it was.
pub(crate) const EXCERPT: usize = 120;

/// A piece of the transcript that no longer changes by itself. One sent again under its number
/// takes the place of the one before.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Segment {
    pub seq: u32,
    pub text: String,
    /// Where in what is heard it begins and ends.
    #[serde(default)]
    pub start_ms: Option<u64>,
    #[serde(default)]
    pub end_ms: Option<u64>,
    /// Who the speech engine heard, where it tells speakers apart.
    #[serde(default)]
    pub speaker: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Stage {
    /// The fast model, which hears every word.
    Listener,
    /// The careful one, which acts.
    Handler,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Outcome {
    /// The listener let the words be.
    Quiet,
    /// The listener woke the other.
    Woke,
    Acted,
    /// The handler did nothing, for now or at all: its reason says which.
    Waited,
    /// The Live Agent was switched off while the handler read, and nothing it wanted was done.
    Skipped,
    /// The model gave no answer.
    Error,
}

/// One time a model was asked about the words, and what it made of them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Check {
    pub id: String,
    /// When its answer came, `latency_ms` after it was asked.
    pub at_ms: i64,
    pub latency_ms: u64,
    pub stage: Stage,
    pub outcome: Outcome,
    /// The model's own words, or the Host's where it was skipped or gave no answer.
    pub reason: String,
    /// The last segment it was shown.
    pub segment: Option<u32>,
    /// The end of the words it was shown, unsettled ones too.
    pub excerpt: Option<String>,
    pub action_ids: Vec<String>,
}

impl Check {
    /// What a model that was asked at `began` made of the words it was shown.
    pub fn new(
        now_ms: i64,
        stage: Stage,
        began: Instant,
        (segments, unsettled): (&[Segment], &str),
        outcome: Outcome,
        reason: &str,
    ) -> Self {
        Self {
            id: format!("chk_{}", crate::ids::hex(16)),
            at_ms: now_ms,
            latency_ms: u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX),
            stage,
            outcome,
            reason: one_line(reason),
            segment: segments.last().map(|segment| segment.seq),
            excerpt: excerpt(segments, unsettled),
            action_ids: Vec::new(),
        }
    }
}

/// The end of what was said, from a whole word on.
pub(crate) fn excerpt(segments: &[Segment], unsettled: &str) -> Option<String> {
    let settled = segments.last().map_or("", |segment| segment.text.as_str());
    let words = one_line(&format!("{settled} {unsettled}"));
    let from = words.char_indices().rev().nth(EXCERPT).map(|(at, _)| at);
    match from {
        Some(at) => {
            let end = &words[at..];
            let end = end.split_once(' ').map_or(end, |(_, whole)| whole);
            Some(format!("…{end}"))
        }
        None => Some(words).filter(|words| !words.is_empty()),
    }
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
