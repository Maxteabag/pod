//! One question to a copy of the agent's own session, which leaves nothing behind.
//!
//! The front desk decides what a message of the user's means for the work that
//! runs. It asks the agent itself: its session is copied, on its own
//! model, effort and provider, so that all the agent knows is known and the provider's cache of
//! it is read. Such a copy may only read, keeps no session of its own, and is no turn of the
//! agent's: nothing of it is in the log but what the Host then says or does.

use std::path::PathBuf;

use clarp_backend::{Interpreter, Launch, TurnSpec};
use serde_json::json;

use super::{Actor, FORK_ENV};
use crate::attempt_of;

/// The attempt a question is asked as: never one of a turn's.
const READING_ATTEMPT: u32 = 1_002;

/// All a copy that is only asked may use of Claude Code's tools. A hook refuses the others, for
/// the reason [`super::EDIT_TOOLS`] gives: a list of tools would cost the provider's cache.
const ONLY_THESE: &str = "^(?!(Read|Glob|Grep)$)";

/// How the question is asked, for whoever runs it.
pub struct Reading {
    pub launch: Launch,
    pub interpreter: Box<dyn Interpreter>,
    pub cwd: PathBuf,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// It is a copy of the agent's session. `false`: it knows only what the question says.
    pub of_session: bool,
}

fn reading_guard() -> serde_json::Value {
    json!({"hooks": {"PreToolUse": [{
        "matcher": ONLY_THESE,
        "hooks": [{
            "type": "command",
            "command": "echo 'Commands and changes do not work here. Open files with Read, and leave the rest to your main session.' >&2; exit 2",
            "timeout": 3,
        }],
    }]}})
}

impl Actor {
    /// Whether a question can be asked of a copy of the agent's session as it stands.
    pub fn session_to_read(&self) -> bool {
        self.backend.supports_conversation_fork()
            && self.backend.native_session_fork()
            && self.recorder.agent().backend_session().is_some()
    }

    /// How `prompt` is asked of the agent's tool: of a copy of its session, where that is asked
    /// for (`of_session`) and there is one, else of a new session that knows only the prompt.
    /// `None` for a tool that cannot be held to reading.
    pub fn reading(&self, prompt: String, of_session: bool) -> Option<Reading> {
        if !self.backend.supports_conversation_fork() {
            return None;
        }
        let resumed = (of_session && self.session_to_read())
            .then(|| self.recorder.agent().backend_session().map(str::to_owned))
            .flatten();
        let of_session = resumed.is_some();
        let told = self.profile.told.as_ref();
        let preferences = self.own_preferences();
        let turn = self.live_turn().map_or(0, |turn| turn.0);
        let mut launch = self.backend.launch(&TurnSpec {
            agent_id: self.profile.agent_id.clone(),
            session: self.profile.session.clone(),
            turn,
            attempt: READING_ATTEMPT,
            trace_id: None,
            takeover: None,
            cwd: self.profile.cwd.clone(),
            prompt,
            backend_session: resumed,
            new_session: None,
            model: preferences.model.clone(),
            effort: preferences.effort.clone(),
            identity: told.and_then(|told| told.identity.clone()),
            told: told.map(|told| clarp_kernel::told::Turn {
                persona: told.persona.clone(),
                include_guidance: false,
                // The session knows whose it is.
                include_whose: !of_session,
                who: told.identity.clone().filter(|_| !of_session),
                ..clarp_kernel::told::Turn::default()
            }),
        });
        // Where the tool names a copy itself, this is left unread.
        let name = clarp_kernel::takeover::prompt_uuid(&format!(
            "reading:{}:{}:{turn}",
            self.profile.agent_id, self.profile.conversation_id
        ))
        .unwrap_or_default();
        self.backend.apply_conversation_fork(
            &mut launch,
            of_session,
            &name,
            &reading_guard().to_string(),
        );
        self.backend.keep_no_session(&mut launch);
        let mut env = self.profile.tool_env.clone();
        env.append(&mut launch.env);
        env.push((FORK_ENV.to_owned(), "1".to_owned()));
        launch.env = env;
        Some(Reading {
            launch,
            interpreter: self
                .backend
                .interpreter(turn, &attempt_of("reading", READING_ATTEMPT)),
            cwd: self.profile.cwd.clone(),
            model: preferences.model,
            effort: preferences.effort,
            of_session,
        })
    }
}
