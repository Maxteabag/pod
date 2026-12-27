//! What a Second Thought, or the deep research after it, found and could not say yet: it was
//! quiet hours, or the day's taps were spent. Quiet hours and the budget hold back what is said,
//! never what is thought. A finding waits here, in one private file of the Host's data folder,
//! until it may be said; then its model judges it once more ([`super::release`]).
//!
//! The finding is kept, not the conversation it is about: that is read again from the chat.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};

use serde::{Deserialize, Serialize};

use super::{Track, ledger};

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
    /// The deep research after a correction found it, not the check that corrected.
    pub deep_research: bool,
}

impl Held {
    pub(super) fn track(&self) -> Track {
        if self.deep_research {
            Track::DeepResearch
        } else {
            Track::SecondThought
        }
    }

    /// What the row it is said in is told apart by from the agent's others: a turn of another
    /// conversation may have one under the same number.
    pub(super) fn row_name(&self, same_chat: bool) -> String {
        if same_chat {
            self.turn.to_string()
        } else {
            format!("{}-{}", self.turn, self.conversation_id)
        }
    }

    fn is(&self, agent_id: &str, conversation_id: &str, turn: u64) -> bool {
        self.agent_id == agent_id && self.conversation_id == conversation_id && self.turn == turn
    }

    fn same(&self, other: &Self) -> bool {
        self.deep_research == other.deep_research
            && self.is(&other.agent_id, &other.conversation_id, other.turn)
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

/// Wakes who waits for a finding to be kept, where none is.
static KEPT: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// Returns once a finding waits in `dir`: at once where one does.
pub(crate) async fn any(dir: &Path) {
    loop {
        let kept = KEPT.notified();
        tokio::pin!(kept);
        // Listened for before the look, so that one kept in between is heard.
        kept.as_mut().enable();
        if !all(dir).is_empty() {
            return;
        }
        kept.await;
    }
}

/// Keeps a finding, in place of what was kept of the same turn.
pub(crate) fn keep(dir: &Path, finding: Held) {
    change(dir, |held| {
        match held.iter_mut().find(|known| known.same(&finding)) {
            Some(known) => *known = finding,
            None => held.push(finding),
        }
    });
    KEPT.notify_waiters();
}

/// Lets a finding go: it was said, or is not to be said any more.
pub(crate) fn let_go(dir: &Path, finding: &Held) {
    change(dir, |held| held.retain(|known| !known.same(finding)));
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn who_waits_for_a_finding_sleeps_until_one_is_kept() {
        let dir = std::env::temp_dir().join(format!("clarp-held-any-{}", crate::ids::hex(6)));
        std::fs::create_dir_all(&dir).unwrap();
        let there = |within| tokio::time::timeout(Duration::from_millis(within), any(&dir));
        assert!(there(50).await.is_err());
        let finding = Held {
            agent_id: "a".into(),
            turn: 1,
            ..Held::default()
        };
        let keeps = async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            keep(&dir, finding.clone());
        };
        let (found, ()) = tokio::join!(there(5_000), keeps);
        found.unwrap();
        // One that waits already is not waited for.
        there(5_000).await.unwrap();
        let_go(&dir, &finding);
        assert!(there(50).await.is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
