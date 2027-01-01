//! A request from one agent to another that comes back.
//!
//! A message between agents is one-way: what the other agent answers in its own chat stays
//! there. A request is a message that asks for more. The agent that is asked is told how to
//! answer (`clarp-admin reply`), the answer reaches the one who asked, and the asker's goal
//! can wait for it with a deadline, so that it is woken with the result, or without one
//! when none comes.
//!
//! It is built from what is already there: a request is an ordinary message under a stable
//! id (`u-peer-req-<id>`), which says who asked whom; the wait is a goal's dependency
//! (`peer:<id>`); an answer is a message under a stable id, or the dependency's result.
//! Nothing here is stored beside that.
//!
//! The words are the Python Host's (`server/lib/peer_requests.py`): agents read them and act
//! on them.

use sha2::{Digest, Sha256};

/// What a reply can be: the result, or word that the request is still open.
pub const KINDS: [&str; 3] = ["result", "blocked", "progress"];
/// How many `progress` replies one request may bring: they inform, they do not flood. A
/// `blocked` reply is never counted or held back: the one who asked has to act on it.
pub const MAX_UPDATES: usize = 5;
pub const MAX_DEADLINE_S: i64 = 30 * 86_400;
pub const DEFAULT_DEADLINE_S: i64 = 6 * 3_600;
/// The largest answer a goal keeps as the evidence of its dependency, in bytes. An answer is
/// kept whole or refused with this said, never cut: every read of the goal carries it.
pub const MAX_EVIDENCE_BYTES: usize = 1024 * 1024;
/// What a goal is told of a request the Host refused to deliver.
pub const NOT_DELIVERED: &str = "was not delivered";

/// An agent as a request names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Who<'a> {
    pub persona: &'a str,
    pub session: &'a str,
}

/// Whether a text is the id of a request: `r` and twelve hex digits.
pub fn is_request_id(given: &str) -> bool {
    given.len() == 13
        && given.starts_with('r')
        && given[1..]
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
}

/// A new request's id, from twelve hex digits.
pub fn request_id(hex: &str) -> String {
    format!("r{hex}")
}

/// The id a request's message is sent under: what says who asked whom.
pub fn request_client_id(request_id: &str) -> String {
    format!("peer-req-{request_id}")
}

/// The name of the dependency a goal waits on for a request's result.
pub fn dependency_key(request_id: &str) -> String {
    format!("peer:{request_id}")
}

/// The reason a failed queued message was never delivered. A Host notice of a
/// refused launch or a failed held send can prove this even after a launch was attempted.
pub fn unrun_reason<'a>(status: &str, started: bool, notice: Option<&'a str>) -> Option<&'a str> {
    if status != "failed" {
        return None;
    }
    if let Some(notice) = notice.filter(|notice| !notice.is_empty()) {
        let detail = notice
            .split_once("\n\n")
            .map_or(notice, |(_, detail)| detail);
        return Some(detail.trim()).filter(|detail| !detail.is_empty());
    }
    (!started).then_some(NEVER_RAN)
}

/// Why a message never ran, where no more is known of it or may be said.
pub const NEVER_RAN: &str = "its queued message ended failed and was never run";

/// What kind of reason this is, for who may not read the agent the message was for: neither its
/// folder nor what its tool said.
pub fn unrun_kind(why: &str) -> &'static str {
    match crate::turn_error::code_of("", why) {
        "folder_missing" => "its folder no longer exists",
        "tool_missing" => "its tool is not installed, or not in a version that can be run",
        "provider_mismatch" => "its tool would have run on another model provider than its own",
        _ => "its tool could not be started",
    }
}

/// What the agent that sent a message is told where it never ran: to whom it went, why (where
/// that may be said), and which one it was: `sent`, when and under which trace id, and its own
/// words, where they were kept.
pub fn unrun_text(
    recipient: &Who<'_>,
    sent: (&str, Option<&str>),
    text: Option<&str>,
    why: Option<&str>,
) -> String {
    let Who { persona, session } = recipient;
    let why = why.map_or_else(String::new, |why| format!("\n\nWhy: {why}"));
    let (at, trace) = sent;
    let trace = trace.map_or_else(String::new, |trace| format!(", trace_id {trace}"));
    let began = text.map_or_else(String::new, |text| {
        let text = crate::python::first(text.trim(), 600);
        format!(" It began: \u{ab}{text}\u{bb}")
    });
    format!(
        "Your message to {persona} ({session}) was never run: {persona} has read nothing of it, \
         and no answer will come.{why}\n\nThe message was sent at {at}{trace}.{began}"
    )
}

/// The request a message was sent for, by its id.
pub fn request_of(message_id: &str) -> Option<&str> {
    message_id
        .strip_prefix("u-peer-req-")
        .filter(|id| is_request_id(id))
}

/// What the agent that is asked is told: the request, and how to answer it.
pub fn request_text(request_id: &str, requester: &Who<'_>, text: &str) -> String {
    let Who { persona, session } = requester;
    format!(
        "[Request {request_id} from {persona} ({session}). Your answers in your own chat do not \
         reach {persona}. When you have the result, or are blocked (for example waiting for an \
         approval), say so with: pod-admin reply --request {request_id} --from <your session> \
         --kind result|blocked|progress --text '...'. No acknowledgement is needed.]\n\n{text}"
    )
}

/// What the agent that asked is told of a reply.
pub fn reply_text(request_id: &str, replier: &Who<'_>, kind: &str, text: &str) -> String {
    let Who { persona, session } = replier;
    let note = if kind == "result" {
        ""
    } else {
        " The request is still open; its result will follow. No reply is needed."
    };
    format!("[Reply to request {request_id} from {persona} ({session}): {kind}.{note}]\n\n{text}")
}

/// What a goal keeps of an answer: all of it, or why it is too large to be kept.
pub fn evidence(said: &str) -> Result<&str, String> {
    if said.len() > MAX_EVIDENCE_BYTES {
        return Err(format!(
            "the reply is {} bytes and a goal keeps at most {MAX_EVIDENCE_BYTES}; write it to a \
             file and reply with its path and the conclusion",
            said.len()
        ));
    }
    Ok(said)
}

/// The id a reply is sent under when it goes as a message: the same reply sent again is the
/// same message. A result has one id for the request, unless another result came first
/// under it: a later, different result is a message of its own.
pub fn reply_client_id(
    request_id: &str,
    kind: &str,
    text: &str,
    another_came_first: bool,
) -> String {
    let digest: String = Sha256::digest(format!("{kind}\0{text}").as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>()
        .chars()
        .take(12)
        .collect();
    match (kind, another_came_first) {
        ("result", false) => format!("peer-res-{request_id}"),
        ("result", true) => format!("peer-res-{request_id}-{digest}"),
        _ => format!("peer-{kind}-{request_id}-{digest}"),
    }
}

/// Whether a message's id is that of a `progress` reply to this request: what the limit on
/// updates counts.
pub fn is_progress_on(message_id: &str, request_id: &str) -> bool {
    message_id
        .strip_prefix("u-peer-progress-")
        .and_then(|rest| rest.strip_prefix(request_id))
        .is_some_and(|tail| tail.starts_with('-'))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn the_messages_of_a_request_are_told_apart_by_their_ids() {
        let id = "r0123456789ab";
        assert!(is_progress_on(
            "u-peer-progress-r0123456789ab-0a1b2c3d4e5f",
            id
        ));
        for other in [
            "u-peer-res-r0123456789ab-0a1b2c3d4e5f",
            "u-peer-res-r0123456789ab",
            "u-peer-blocked-r0123456789ab-0a1b2c3d4e5f",
            "u-peer-req-r0123456789ab",
            "u-something-else",
        ] {
            assert!(!is_progress_on(other, id), "{other}");
        }
        assert!(!is_progress_on(
            "u-peer-progress-rffffffffffff-0a1b2c3d4e5f",
            id
        ));
    }

    #[test]
    fn a_goal_keeps_an_answer_whole_or_refuses_it_and_never_cuts_it() {
        let long = format!("{}The caveat is last.", "é".repeat(20_000));
        assert_eq!(evidence(&long), Ok(long.as_str()));
        let huge = "x".repeat(MAX_EVIDENCE_BYTES + 1);
        assert!(evidence(&huge).unwrap_err().contains("write it to a file"));
    }
}
