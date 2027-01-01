//! What a check found and could not say yet, because it was quiet hours, the agent was answering
//! a newer message, or the user is in a call and it waits for its moment there ([`super::call`]). They hold back what is said, never what is thought. A finding waits here, in one
//! private file of the Host's data folder, until it may be said; then its model judges it once more
//! ([`super::release`]).
//!
//! The finding is kept, not the conversation it is about: that is read again from the chat.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};

use serde::{Deserialize, Serialize};

use super::call::{Bound, Try};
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
    #[serde(skip_serializing_if = "String::is_empty")]
    pub fallback: String,
    /// What only the agent is told with it.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub for_agent: String,
    /// The model's own line on why it matters.
    pub note: String,
    /// Its model is not asked again before this.
    pub not_before_ms: i64,
    /// The deep research after a correction found it, not the check that corrected.
    pub deep_research: bool,
    /// Set where a sweep of Lingering found it, which is about no one turn.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sweep: Option<Sweep>,
    /// Set once an answer of the agent's held it back.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub awaits: Option<Awaits>,
    /// Set while it is bound to a call the user is in with the agent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bound: Option<Bound>,
    /// The times it was said aloud and not heard to its end. Its row stands in the chat then.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tries: Vec<Try>,
    /// The other findings its message takes care of too, where its model made one of several.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub with: Vec<Held>,
}

/// What tells a sweep's finding from its others, and how far it had read the chat.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Sweep {
    pub name: String,
    pub revision: u64,
}

/// The answers a finding waited for.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Awaits {
    /// The turn that had ended last when this was looked at.
    pub last_turn: Option<u64>,
    /// How many ended since the finding began to wait.
    pub ended: u32,
}

/// How many answers a finding waits for where the user is in no call. In a chat where each answer is followed by the next
/// message at once there is never a pause: after these it is weighed against the chat as it is,
/// and said though the agent is at work again.
const ANSWERS_WAITED_FOR: u32 = 2;

impl Held {
    /// Whether it still waits while the agent answers the user.
    pub(super) fn waits_for_the_answer(&self) -> bool {
        let ended = self.awaits.as_ref().map_or(0, |awaits| awaits.ended);
        ended < ANSWERS_WAITED_FOR
    }

    /// The same as the chat is looked at again, where `last_turn` ended last.
    pub(super) fn looked_at(&self, answering: bool, last_turn: Option<u64>) -> Self {
        let awaits = match &self.awaits {
            Some(awaits) if awaits.last_turn != last_turn => Some(Awaits {
                last_turn,
                ended: awaits.ended.saturating_add(1),
            }),
            None if answering => Some(Awaits {
                last_turn,
                ended: 0,
            }),
            same => same.clone(),
        };
        Self {
            awaits,
            ..self.clone()
        }
    }

    pub(super) fn track(&self) -> Track {
        if self.sweep.is_some() {
            Track::Lingering
        } else if self.deep_research {
            Track::DeepResearch
        } else {
            Track::SecondThought
        }
    }

    /// What the row it is said in is told apart by from the agent's others: a turn of another
    /// conversation may have one under the same number.
    pub(super) fn row_name(&self, same_chat: bool) -> String {
        if let Some(sweep) = &self.sweep {
            sweep.name.clone()
        } else if same_chat {
            self.turn.to_string()
        } else {
            format!("{}-{}", self.turn, self.conversation_id)
        }
    }

    fn is(&self, agent_id: &str, conversation_id: &str, turn: u64) -> bool {
        self.agent_id == agent_id && self.conversation_id == conversation_id && self.turn == turn
    }

    fn same(&self, other: &Self) -> bool {
        let name = |held: &Self| held.sweep.as_ref().map(|sweep| sweep.name.clone());
        self.deep_research == other.deep_research
            && name(self) == name(other)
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

/// Returns when a finding is kept.
pub(crate) async fn another() {
    KEPT.notified().await;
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
