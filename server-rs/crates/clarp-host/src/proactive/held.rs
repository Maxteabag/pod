//! What a Second Thought found and could not say yet: it was quiet hours, or the day's taps were
//! spent. Quiet hours and the budget hold back what is said, never what is thought. A finding
//! waits here, in one private file of the Host's data folder, until it may be said; then its model
//! judges it once more ([`super::second_thought`]).
//!
//! The finding is kept, not the conversation it is about: that is read again from the chat.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};

use serde::{Deserialize, Serialize};

use super::ledger;

/// The file in the Host's data folder, the oldest finding first.
pub(crate) const HELD_FILE: &str = "proactive-held.json";

/// One finding that waits.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Held {
    pub agent_id: String,
    /// The conversation it was found in, and the turn it is about: the turns of another
    /// conversation of the agent's have the same numbers.
    pub conversation_id: String,
    pub turn: u64,
    pub ended_at_ms: i64,
    pub found_at_ms: i64,
    /// What held it back, as the model is told it.
    pub because: String,
    pub message: String,
    /// The model's own line on why it matters.
    pub note: String,
    /// Its model is not asked again before this.
    pub not_before_ms: i64,
}

impl Held {
    fn is(&self, agent_id: &str, conversation_id: &str, turn: u64) -> bool {
        self.agent_id == agent_id && self.conversation_id == conversation_id && self.turn == turn
    }

    fn same(&self, other: &Self) -> bool {
        self.is(&other.agent_id, &other.conversation_id, other.turn)
    }
}

fn books() -> &'static Mutex<HashMap<PathBuf, Vec<Held>>> {
    static BOOKS: OnceLock<Mutex<HashMap<PathBuf, Vec<Held>>>> = OnceLock::new();
    BOOKS.get_or_init(Mutex::default)
}

pub(crate) fn read_file(path: &Path) -> Vec<Held> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(why) => {
            if why.kind() != std::io::ErrorKind::NotFound {
                eprintln!("clarp-host: the held second thoughts were not read: {why}");
            }
            return Vec::new();
        }
    };
    serde_json::from_slice(&bytes).unwrap_or_else(|why| {
        eprintln!("clarp-host: the held second thoughts were not readable: {why}");
        Vec::new()
    })
}

/// Changes the findings kept in `dir` under one lock, and writes them where they changed.
fn change(dir: &Path, change: impl FnOnce(&mut Vec<Held>)) {
    let path = dir.join(HELD_FILE);
    let mut books = books().lock().unwrap_or_else(PoisonError::into_inner);
    let held = books
        .entry(path.clone())
        .or_insert_with(|| read_file(&path));
    let before = held.clone();
    change(held);
    if *held == before {
        return;
    }
    let bytes = serde_json::to_vec(held).unwrap_or_default();
    if let Err(why) = ledger::write_with_mode(&path, &bytes, 0o600) {
        eprintln!("clarp-host: the held second thoughts were not written: {why}");
    }
}

/// The findings that wait, the oldest first.
pub(crate) fn all(dir: &Path) -> Vec<Held> {
    let mut found = Vec::new();
    change(dir, |held| found.clone_from(held));
    found
}

/// Keeps a finding, in place of what was kept of the same turn.
pub(crate) fn keep(dir: &Path, finding: Held) {
    change(dir, |held| {
        match held.iter_mut().find(|known| known.same(&finding)) {
            Some(known) => *known = finding,
            None => held.push(finding),
        }
    });
}

/// Lets a finding go: it was said, or is not to be said any more.
pub(crate) fn let_go(dir: &Path, finding: &Held) {
    change(dir, |held| held.retain(|known| !known.same(finding)));
}
