//! The audit trail of proactive thinking (feature `proactive_audit_log`, contract 309): why each
//! Second Thought, the deep research after one that corrected, and each Lingering sweep spoke or
//! stayed silent, in the model's own line, for the owner's Diagnostics.
//!
//! Off until the owner turns it on, and while it is off nothing is written. It is one private
//! file of the Host's data folder that holds the last [`MOST_ENTRIES`] checks: the model's note
//! and the start of a message it spoke, held or had dropped, and what it looked at on the way
//! ([`super::steps`]), all cut short and with what is plainly a secret taken out, and never the
//! conversation that was read, what a tool gave back, or what was told the agent alone.

use std::path::Path;
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use clarp_kernel::python;
use serde::{Deserialize, Serialize};

use super::steps::{Step, Steps};
use super::{Settings, Track, ledger};
use crate::edge::App;
use crate::fleet::AgentRecord;

/// The trail's file in the Host's data folder, one entry a line, oldest first.
pub(crate) const AUDIT_FILE: &str = "proactive-audit.jsonl";
/// The most entries kept: the oldest go first.
pub(crate) const MOST_ENTRIES: usize = 300;
/// The most characters kept of the model's note, and of its message.
pub(crate) const MOST_NOTE: usize = 2_000;
pub(crate) const MOST_PREVIEW: usize = 160;

/// One check: a Second Thought of one turn; the deep research after it; or a Lingering sweep that
/// asked its model, once for each chat it wanted to tap, or once without a chat where it wanted
/// none.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Entry {
    pub id: String,
    pub timestamp_ms: i64,
    pub track: String,
    /// The chat it is about; empty for a Lingering sweep that tapped none.
    pub session: String,
    pub agent_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<u64>,
    /// `spoke`, `edited_unseen` (a reply was corrected in place), `silent`, or `held`, `passed on`,
    /// `skipped`, `dropped` or `error`, a colon and why. What was to be said aloud in a call is
    /// `spoke` once it was heard, and `held` until then.
    pub outcome: String,
    /// The model's own line on why; empty where no model answered.
    pub private_note: String,
    /// The start of what it said, or would have said where it was held or dropped; else empty.
    pub message_preview: String,
    /// Where the chat went on, or a call was up, before it could be said, what the model made of
    /// it then: `unchanged`, `recalibrated` (worded anew) or `dropped`. Empty where it was not asked.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub freshness: String,
    pub provider: String,
    pub model: String,
    /// Absent on older entries. An empty string leaves the choice to the provider.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub fallback: String,
    pub duration_ms: u64,
    /// What it looked at and thought on the way, in order; empty where no model ran for it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<Step>,
    /// How many more steps there were than are kept.
    #[serde(skip_serializing_if = "none")]
    pub steps_left_out: usize,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // As serde calls it.
fn none(count: &usize) -> bool {
    *count == 0
}

/// How a check ended.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Verdict {
    pub outcome: &'static str,
    pub note: String,
    /// What was delivered, held or dropped; empty where it had nothing to say.
    pub message: String,
    /// What became of it when it was held against the chat once more.
    pub freshness: &'static str,
    /// The user has it in the chat, or the agent has it to say.
    pub reached: bool,
    /// What its model looked at on the way.
    pub steps: Steps,
}

impl From<&'static str> for Verdict {
    fn from(outcome: &'static str) -> Self {
        Self {
            outcome,
            ..Self::default()
        }
    }
}

impl Entry {
    /// The entry of a check of `track` that began at `began` and ends now.
    pub(super) fn of(
        app: &App,
        settings: &Settings,
        track: Track,
        about: Option<&AgentRecord>,
        began: Instant,
        verdict: &Verdict,
    ) -> Self {
        Self {
            id: crate::ids::hex(8),
            timestamp_ms: app.clock.now_ms(),
            track: track.word().to_owned(),
            session: about.map(|agent| agent.session.clone()).unwrap_or_default(),
            agent_name: about.map(|agent| agent.persona.clone()).unwrap_or_default(),
            turn_id: None,
            outcome: verdict.outcome.to_owned(),
            private_note: kept(&verdict.note, MOST_NOTE),
            message_preview: kept(&verdict.message, MOST_PREVIEW),
            freshness: verdict.freshness.to_owned(),
            provider: settings.provider.clone(),
            model: settings.model.clone(),
            effort: Some(settings.effort.clone()),
            fallback: kept(&settings.selection.fallback, MOST_NOTE),
            duration_ms: u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX),
            steps: verdict.steps.kept.clone(),
            steps_left_out: verdict.steps.left_out,
        }
    }
}

/// Words as the trail keeps them. Secrets go before the cut, so that no cut leaves half of one
/// that is no longer recognised. What is cut ends after a whole word, where there is one, and in `…`.
pub(super) fn kept(text: &str, most: usize) -> String {
    let text = crate::redaction::without_secrets(text.trim());
    if python::first(&text, most).len() == text.len() {
        return text;
    }
    let head = python::first(&text, most.saturating_sub(1));
    let whole = text[head.len()..].starts_with(char::is_whitespace);
    // One long word, such as an address, is worth more cut than left out.
    let word = head
        .rfind(char::is_whitespace)
        .filter(|at| !whole && *at > head.len() / 2);
    format!("{}…", head[..word.unwrap_or(head.len())].trim_end())
}

static FILE: Mutex<()> = Mutex::new(());

/// Keeps `entry` if the owner has the trail on now, whatever it was when the check began.
pub(super) fn record(app: &App, entry: &Entry) {
    if !entry.fallback.is_empty() {
        eprintln!(
            "clarp-host: {} for {} ({}): {}",
            entry.track, entry.session, entry.outcome, entry.fallback
        );
    }
    let on = Settings::of(&app.fleet.directory()).audit_log;
    if let Err(why) = keep(&app.config.data_dir, on, entry) {
        eprintln!("clarp-host: a proactive audit entry was not written: {why}");
    }
}

/// Adds `entry` to the trail in `dir`, without the oldest beyond [`MOST_ENTRIES`]; nothing at
/// all while the trail is off.
pub(crate) fn keep(dir: &Path, on: bool, entry: &Entry) -> std::io::Result<()> {
    if !on {
        return Ok(());
    }
    let _one = FILE.lock().unwrap_or_else(PoisonError::into_inner);
    let mut all = read(dir)?;
    all.push(entry.clone());
    let mut lines = Vec::new();
    for entry in all.iter().skip(all.len().saturating_sub(MOST_ENTRIES)) {
        serde_json::to_writer(&mut lines, entry)?;
        lines.push(b'\n');
    }
    ledger::write_with_mode(&dir.join(AUDIT_FILE), &lines, 0o600)
}

/// The entries kept in `dir`, oldest first; a line that is no entry is passed over.
fn read(dir: &Path) -> std::io::Result<Vec<Entry>> {
    let bytes = match std::fs::read(dir.join(AUDIT_FILE)) {
        Ok(bytes) => bytes,
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(why) => return Err(why),
    };
    Ok(bytes
        .split(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice(line).ok())
        .collect())
}

/// The newest `most` entries kept in `dir`, newest first.
pub(crate) fn newest(dir: &Path, most: usize) -> std::io::Result<Vec<Entry>> {
    let _one = FILE.lock().unwrap_or_else(PoisonError::into_inner);
    let mut all = read(dir)?;
    all.reverse();
    all.truncate(most);
    Ok(all)
}

/// Removes every entry kept in `dir`.
pub(crate) fn clear(dir: &Path) -> std::io::Result<()> {
    let _one = FILE.lock().unwrap_or_else(PoisonError::into_inner);
    match std::fs::remove_file(dir.join(AUDIT_FILE)) {
        Err(why) if why.kind() != std::io::ErrorKind::NotFound => Err(why),
        _ => Ok(()),
    }
}
