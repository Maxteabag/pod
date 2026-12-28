//! Copies of the agent's own session, which may only read ([`reading`]).
//!
//! Hosts up to contract 325 answered the user through a short-lived fork of the session, whose
//! turns are in the log. Which session such a row comes from is still told
//! ([`Actor::with_sessions`]), and what the last such fork left undone is taken up
//! ([`Actor::take_up_an_old_fork`]).

use std::collections::HashMap;

use clarp_kernel::conversation::{Entry, Message};
use clarp_kernel::journal::kind;
use clarp_ports::log::Seq;
use serde::Deserialize;
use serde_json::json;

use super::{Actor, ActorError, conversation};

pub mod reading;

/// What a tool that may only read is started with in its environment. The Host's own tools
/// refuse, when they see it, what it must not start: helpers, background jobs, new agents.
pub const FORK_ENV: &str = "CLARP_FORK";

/// The tools of Claude Code that change files, which a turn that may change nothing is refused
/// by a hook. A hook, and not a list of tools the tool is not given (`--disallowedTools`): that
/// list changes the request, and the whole conversation would be read again without the
/// provider's cache.
pub const EDIT_TOOLS: &str = "Edit|Write|MultiEdit|NotebookEdit|Bash";

/// The settings such a turn's tool is started with on top of the agent's own: a hook that refuses
/// every tool of [`EDIT_TOOLS`] (exit 2 tells Claude Code why, and the tool does not run). The
/// Host merges its own hooks into the same settings.
pub fn edit_guard() -> serde_json::Value {
    json!({"hooks": {"PreToolUse": [{
        "matcher": EDIT_TOOLS,
        "hooks": [{
            "type": "command",
            "command": "echo 'A conversation fork may not edit files. Say what is to change: the main session is told.' >&2; exit 2",
            "timeout": 3,
        }],
    }]}})
}

/// The key under which the session of a turn the fork answered is kept.
pub(crate) fn turn_key(turn: u64) -> String {
    format!("fork-turn-{turn}")
}

/// What is still read of the fork's record: the newest one is kept under [`kind::FORK_LANE`].
#[derive(Deserialize)]
struct OldFork {
    asked: Vec<OldAsked>,
    /// `open` or `{"offered": …}` until the agent's own session was told of the fork.
    state: serde_json::Value,
}

#[derive(Deserialize)]
struct OldAsked {
    turn: u64,
    message_seq: Seq,
    /// `running` while the fork's tool was on it.
    stage: String,
    /// The fork had the message: it no longer waited for the agent's own session.
    #[serde(default)]
    read: bool,
    #[serde(default)]
    replied: String,
}

impl Actor {
    /// Reads the record of an older Host's fork. What it answered and never told the agent's
    /// own session is told with that session's next turn, as anything said in its name is.
    /// Returns the messages it had read and not come to the end of: nobody follows that fork any
    /// more, so they are the agent's own.
    pub(super) fn take_up_an_old_fork(&mut self) -> Result<Vec<Message>, ActorError> {
        let Some(item) = self.recorder.log().find(kind::FORK_LANE)? else {
            return Ok(Vec::new());
        };
        self.had_fork = true;
        let unreadable = |error| ActorError::Corrupt(format!("log item {}: {error}", item.seq));
        let fork: OldFork = serde_json::from_slice(&item.body).map_err(unreadable)?;
        if fork.state != "open" && fork.state.get("offered").is_none() {
            return Ok(Vec::new());
        }
        let mut unanswered = Vec::new();
        for asked in fork.asked.into_iter().filter(|asked| asked.read) {
            if asked.stage == "running"
                && asked.message_seq > self.recorder.floor()
                && self.require_here().is_ok()
            {
                // Where it waited, as the record has it; its row of the chat came later.
                match self.message_at(asked.message_seq) {
                    Ok(message) => unanswered.push(message),
                    Err(why) => eprintln!(
                        "clarp-host: agent {}: what an older Host's fork had not answered is \
                         left out: {why}",
                        self.profile.session
                    ),
                }
            }
            self.untold_forks.insert(asked.turn, asked.replied);
        }
        Ok(unanswered)
    }

    /// The session each row of a page comes from: what a reply says of itself, the fork's for
    /// a turn the fork answered, and else the session the agent's turn ran in. One look by
    /// key for each turn of the page.
    pub(super) fn with_sessions(
        &self,
        mut page: conversation::Page,
    ) -> Result<conversation::Page, ActorError> {
        let mut sessions: HashMap<u64, Option<String>> = HashMap::new();
        for row in &mut page.entries {
            if let Entry::Reply(reply) = &row.entry
                && let Some(session) = &reply.backend_session
            {
                row.session = Some(session.clone());
                continue;
            }
            let Some(turn) = row.turn_number else {
                continue;
            };
            // A turn the fork answered has its key only where the agent ever had a fork: its
            // record is written before any such key and never taken away. An agent without
            // one is asked nothing.
            if let std::collections::hash_map::Entry::Vacant(slot) = sessions.entry(turn) {
                let session = if self.had_fork {
                    self.recorder.log().find(&turn_key(turn))?
                } else {
                    None
                };
                let session = match session {
                    Some(item) => serde_json::from_slice::<Option<String>>(&item.body)
                        .ok()
                        .flatten(),
                    None => self.recorder.turn_session(turn).map(str::to_owned),
                };
                slot.insert(session);
            }
            row.session.clone_from(&sessions[&turn]);
        }
        Ok(page)
    }
}
