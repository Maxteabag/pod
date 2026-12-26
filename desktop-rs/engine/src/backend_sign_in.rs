//! Signing one of the computer's AI tools in from a chat (`backend_auth`:
//! `POST /backend-auth/login`, `/backend-auth/login-code`, `GET
//! /backend-auth`). The computer runs the tool's own sign-in and says which
//! page to open; some tools show a code to type there, others give a code to
//! bring back. One sign-in per tool runs at a time, read again every other
//! second until it ends.

use std::collections::HashMap;
use std::time::Duration;

use clarp_core::json::{self, Object};
use clarp_core::{failure_text, tr};
use serde_json::{Value, json};

use crate::{Change, Engine, Message};

// i18n-screen: chat

/// Where a tool's sign-in stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInState {
    /// Asked for; the page to open is not known yet.
    Starting,
    /// The person signs in at `url`, typing `code` there when it is not empty.
    Browser { url: String, code: String },
    /// The page at `url` gives a code that has to be brought back here.
    NeedsCode { url: String },
    /// The code went to the computer.
    Checking,
    Done,
    /// It ended without a sign-in, for this reason.
    Failed(String),
}

impl SignInState {
    pub fn running(&self) -> bool {
        !matches!(self, Self::Done | Self::Failed(_))
    }

    /// The page to sign in at, once the computer has said it.
    pub fn url(&self) -> Option<&str> {
        match self {
            Self::Browser { url, .. } | Self::NeedsCode { url } => Some(url),
            _ => None,
        }
    }
}

struct Attempt {
    /// The chat whose card asked.
    session: String,
    state: SignInState,
    reads: u32,
    /// The start or a read is on its way: its answer asks for the next read.
    asked: bool,
}

#[derive(Default)]
pub(crate) struct SignIns {
    attempts: HashMap<String, Attempt>,
}

const START: &str = "backend-sign-in:start:";
const CODE: &str = "backend-sign-in:code:";
const READ: &str = "backend-sign-in:read:";
const EVERY: Duration = Duration::from_secs(2);
/// The computer ends a sign-in itself after ten minutes; past that nothing
/// more can come.
const MOST_READS: u32 = 330;

fn failed() -> String {
    // i18n: chat, failed-turn card, note: signing the AI tool in did not work
    tr!("Sign-in did not finish. Try again.")
}

/// What the computer's task says, or `None` while it has nothing to show yet.
fn state_of(task: &Object) -> Option<SignInState> {
    let url = json::string(task, "verification_url");
    match json::string(task, "status").as_str() {
        "complete" => Some(SignInState::Done),
        "failed" | "idle" => Some(SignInState::Failed(failed())),
        _ if json::boolean(task, "code_submitted") => Some(SignInState::Checking),
        _ if url.is_empty() => None,
        _ if json::boolean(task, "awaiting_code") => Some(SignInState::NeedsCode { url }),
        _ => Some(SignInState::Browser { url, code: json::string(task, "user_code") }),
    }
}

impl Engine {
    /// Starts signing `backend` in for the card in `session`. Nothing while
    /// one runs.
    pub fn start_backend_sign_in(&mut self, session: &str, backend: &str) {
        on_peer!(self.peer_mut(session), |engine, local| engine.start_backend_sign_in(local, backend));
        if backend.is_empty() || self.sign_ins.attempts.get(backend).is_some_and(|a| a.state.running()) {
            return;
        }
        let attempt = Attempt { session: session.to_owned(), state: SignInState::Starting, reads: 0, asked: true };
        self.sign_ins.attempts.insert(backend.to_owned(), attempt);
        self.api.post_json(&format!("{START}{backend}"), "/backend-auth/login", json!({"backend": backend}), None);
        self.changes.push(Change::Conversation(session.to_owned()));
    }

    /// Brings back the code the sign-in page gave.
    pub fn send_backend_sign_in_code(&mut self, session: &str, backend: &str, code: &str) {
        on_peer!(self.peer_mut(session), |engine, local| engine.send_backend_sign_in_code(local, backend, code));
        let waits = self.sign_ins.attempts.get(backend).is_some_and(|a| matches!(a.state, SignInState::NeedsCode { .. }));
        if !waits || code.trim().is_empty() {
            return;
        }
        self.set_sign_in(backend, SignInState::Checking);
        self.api.post_json(&format!("{CODE}{backend}"), "/backend-auth/login-code", json!({"backend": backend, "code": code.trim()}), None);
    }

    /// Where `backend`'s sign-in on the computer of `session` stands; `None`
    /// before one was asked for.
    pub fn backend_sign_in(&self, session: &str, backend: &str) -> Option<SignInState> {
        on_peer!(self.peer_ref(session), |engine, local| engine.backend_sign_in(local, backend));
        self.sign_ins.attempts.get(backend).map(|a| a.state.clone())
    }

    fn set_sign_in(&mut self, backend: &str, state: SignInState) {
        let Some(attempt) = self.sign_ins.attempts.get_mut(backend) else { return };
        if attempt.state != state {
            attempt.state = state;
            let session = attempt.session.clone();
            self.changes.push(Change::Conversation(session));
        }
    }

    pub(crate) fn sign_in_read_due(&mut self, backend: &str) {
        let Some(attempt) = self.sign_ins.attempts.get_mut(backend).filter(|a| a.state.running()) else { return };
        if attempt.asked {
            return;
        }
        attempt.reads += 1;
        attempt.asked = true;
        if attempt.reads > MOST_READS {
            self.set_sign_in(backend, SignInState::Failed(failed()));
            return;
        }
        self.api.get(&format!("{READ}{backend}"), "/backend-auth", &[("harnesses", "all")]);
    }

    /// An answer (or a failure) of the chain of reads.
    fn sign_in_answered(&mut self, backend: &str) {
        if let Some(attempt) = self.sign_ins.attempts.get_mut(backend) {
            attempt.asked = false;
        }
    }

    /// The connection was replaced: the computer still runs the sign-in, so
    /// a read that was lost is asked again, and it says what became of a code.
    pub(crate) fn settle_sign_ins(&mut self) {
        let mut lost = Vec::new();
        for (backend, attempt) in &mut self.sign_ins.attempts {
            if attempt.state == SignInState::Checking {
                attempt.state = SignInState::Starting;
                self.changes.push(Change::Conversation(attempt.session.clone()));
            }
            if std::mem::take(&mut attempt.asked) && attempt.state.running() {
                lost.push(backend.clone());
            }
        }
        for backend in lost {
            self.after(EVERY, Message::SignInReadDue(backend));
        }
    }

    pub(crate) fn sign_in_json(&mut self, tag: &str, object: &Object) -> bool {
        let (backend, task) = if let Some(backend) = tag.strip_prefix(READ) {
            let task = object.get("tasks").and_then(|tasks| tasks.get(backend)).and_then(Value::as_object);
            (backend, task.cloned())
        } else if let Some(backend) = tag.strip_prefix(START).or_else(|| tag.strip_prefix(CODE)) {
            (backend, Some(object.clone()))
        } else {
            return false;
        };
        if let Some(state) = task.as_ref().and_then(state_of) {
            // The code just sent is still being read: the prompt is not new.
            let sent = matches!(state, SignInState::NeedsCode { .. })
                && self.sign_ins.attempts.get(backend).is_some_and(|a| a.state == SignInState::Checking);
            if !sent {
                self.set_sign_in(backend, state);
            }
        }
        // A code's answer starts no second round of reads.
        if !tag.starts_with(CODE) {
            self.sign_in_answered(backend);
            self.after(EVERY, Message::SignInReadDue(backend.to_owned()));
        }
        true
    }

    pub(crate) fn sign_in_failure(&mut self, tag: &str, message: &str, status: u16) -> bool {
        if let Some(backend) = tag.strip_prefix(READ) {
            // A missed read is not a failed sign-in.
            self.sign_in_answered(backend);
            self.after(EVERY, Message::SignInReadDue(backend.to_owned()));
            return true;
        }
        let Some(backend) = tag.strip_prefix(START).or_else(|| tag.strip_prefix(CODE)) else { return false };
        eprintln!("Sign-in of {backend} refused ({status}): {message}");
        self.set_sign_in(backend, SignInState::Failed(failure_text::plain(message, status)));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(value: Value) -> Option<SignInState> {
        state_of(value.as_object().unwrap())
    }

    #[test]
    fn a_task_says_what_the_person_does_next() {
        let url = "https://auth.example/device";
        assert_eq!(task(json!({"status": "running", "verification_url": ""})), None);
        assert_eq!(
            task(json!({"status": "running", "verification_url": url, "user_code": "ABCD-1"})),
            Some(SignInState::Browser { url: url.into(), code: "ABCD-1".into() })
        );
        assert_eq!(
            task(json!({"status": "running", "verification_url": url, "awaiting_code": true})),
            Some(SignInState::NeedsCode { url: url.into() })
        );
        assert_eq!(task(json!({"status": "running", "verification_url": url, "code_submitted": true})), Some(SignInState::Checking));
        assert_eq!(task(json!({"status": "complete"})), Some(SignInState::Done));
        assert!(matches!(task(json!({"status": "failed", "error": "exit 1"})), Some(SignInState::Failed(why)) if !why.contains("exit")));
    }
}
