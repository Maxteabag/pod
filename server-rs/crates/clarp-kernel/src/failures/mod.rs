//! How a turn ended, beyond "clean", read off the tool's own words.
//!
//! What the Host does next depends on it. A dropped connection is worth trying again in
//! silence. A usage limit, a sign-in that ran out, a plan that lacks the model: another
//! account may serve the turn, so it waits for one. A stop was meant. Everything else the
//! user is told. A tool says these things in its own words, and they change with every
//! release of every tool, so the reading is a list of wordings, kept in one place.
//!
//! These are the Python Host's readings (`server/lib/error_classify.py`), wording for
//! wording, and they are held to it by every text its own tests use
//! (`tests/failure_vectors.rs`).

use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

pub const CLEAN: &str = "clean";
/// The link between the tool and its provider broke in the middle. Worth a few tries.
pub const CONNECTION: &str = "connection";
/// The provider answered, with back-pressure or an error of its own.
pub const TRANSIENT: &str = "transient";
/// The turn was ended on purpose. Never tried again.
pub const INTERRUPTED: &str = "interrupted";
/// The account is out of usage, quota or credits.
pub const USAGE_LIMIT: &str = "usage_limit";
/// The sign-in ran out or could not be renewed.
pub const AUTH: &str = "auth";
/// The account's plan does not include the model.
pub const ACCOUNT_PLAN: &str = "account_plan";
/// The conversation no longer fits the model: asked again, it fits no better, and no other
/// account has a longer one. A kind of this Host's own: the Python Host reads it as the tool's
/// exit.
pub const PROMPT_TOO_LONG: &str = "prompt_too_long";
/// The tool's process ended badly, without a word that says why.
pub const RUNNER_EXIT: &str = "runner_exit";
pub const TIMEOUT: &str = "timeout";
/// The Host ended the turn before a process ran for it. Never read off a text: the Host
/// names it itself.
pub const NOT_STARTED: &str = "not_started";
pub const UNKNOWN: &str = "unknown";
pub const MUSE_SESSION_LOCKED: &str = "muse_session_locked";
/// The provider turned the request down as malformed: a tool or call id it does not take, an
/// empty tool result, a payload it calls invalid, a plain 400. Asked again in the same session
/// it fails the same way, since the session's history is what it rejects. A kind of this
/// Host's own.
pub const INVALID_REQUEST: &str = "invalid_request";
/// The model refused: a safety filter blocked its answer. A kind of this Host's own.
pub const REFUSED: &str = "refused";
/// The tool's session is held by another process (a Codex thread with another active
/// writer). Worth a try again in a moment. A kind of this Host's own.
pub const SESSION_LOCKED: &str = "session_locked";
/// The tool would have run, or ran, on another model provider than the one its agent is
/// bound to (an agent with a provider of its own, `codex_provider`). Never tried again: the
/// agent's configuration has to be put right first. The Host names it itself, by the words
/// [`provider_mismatch`] begins with; a tool's own words never read as it.
pub const PROVIDER_MISMATCH: &str = "provider_mismatch";

/// Something outside the Host ended the turn's process with a signal (an operator's `kill`, a
/// service manager): not the tool's failure, nor a stop the Host was asked for. Never tried
/// again, and not counted as the tool's failure. The Host names it itself, by the words
/// [`ended_from_outside`] begins with (issue 829).
pub const ENDED_FROM_OUTSIDE: &str = "ended_from_outside";

/// What the words of a turn ended from outside begin with.
const ENDED_FROM_OUTSIDE_MARK: &str = "ended_from_outside:";

/// The words a turn ends with whose process a signal from outside the Host ended: the mark
/// of the kind, then the sentence with the signal.
pub fn ended_from_outside(signal: &str) -> String {
    format!(
        "{ENDED_FROM_OUTSIDE_MARK} The turn's process was ended from outside ({})",
        signal.trim()
    )
}

/// Whether a failure of this kind says nothing more than that the process went: what a tool
/// writes as a signal ends it (an error with no words, a bad exit, an interruption, a pipe or
/// stream that closed under it, a wait that ran out). Only such a failure is told as ended
/// from outside when a signal from outside came first: a kill is not a network to try again.
/// One that is about the account (a usage limit, a sign-in) keeps its kind, so the account
/// switch still happens.
pub fn yields_to_outside(kind: &str) -> bool {
    matches!(
        kind,
        UNKNOWN | RUNNER_EXIT | INTERRUPTED | CLEAN | CONNECTION | TIMEOUT
    )
}

/// The sentence of a turn ended from outside, without its mark. `None` for any other words.
pub fn outside_sentence(said: &str) -> Option<&str> {
    said.trim()
        .strip_prefix(ENDED_FROM_OUTSIDE_MARK)
        .map(str::trim)
}

/// The agent's working folder is not there, or is no folder (a worktree removed after its
/// branch landed): nothing can be started in it. Never tried again: no try brings the folder
/// back. The Host names it itself, by the words [`clarp_spool::folder_gone`] makes; a tool's
/// own words never read as it.
pub const FOLDER_MISSING: &str = "folder_missing";

/// What follows the mark in words of a missing folder: the folder, said as no folder where it
/// is one. `None` for any other words.
pub fn missing_folder(said: &str) -> Option<&str> {
    said.trim()
        .strip_prefix(clarp_spool::FOLDER_MISSING_MARK)
        .map(str::trim)
}

/// The agent's CLI is not on this computer, or is a version the Host cannot run (OpenCode
/// 2.x): nothing can be started. Never tried again: no try installs it. The Host names it
/// itself, before it starts anything, by the words [`tool_missing`] makes; a tool's own words
/// never read as it. The CLI is looked for again at the next turn, so one installed meanwhile
/// runs without a restart.
pub const TOOL_MISSING: &str = "tool_missing";

/// What the words of a turn whose CLI is missing begin with.
const TOOL_MISSING_MARK: &str = "tool_missing:";

/// The words a turn ends with whose backend's CLI is not on this computer (`unsupported`:
/// the version found, where it is one the Host cannot run): the mark, the backend, then the
/// sentence the user reads.
pub fn tool_missing(backend: &str, unsupported: Option<&str>) -> String {
    let said = crate::tool_setup::missing_said(backend, unsupported);
    format!("{TOOL_MISSING_MARK} {backend} {}", said.en)
}

/// What follows the mark and the backend in words of a missing CLI: the sentence. `None` for
/// any other words.
pub fn missing_tool(said: &str) -> Option<&str> {
    let rest = said.trim().strip_prefix(TOOL_MISSING_MARK)?.trim_start();
    Some(
        rest.split_once(' ')
            .map_or(rest, |(_, sentence)| sentence)
            .trim(),
    )
}

/// What the user is told of a turn that could not start because its agent's folder is gone:
/// which folder, and what to do. `missing`: what [`missing_folder`] found.
pub fn folder_missing_sentence(missing: &str) -> String {
    match missing.strip_prefix(clarp_spool::NOT_A_FOLDER) {
        Some(dir) => format!(
            "This agent's folder {} is not a folder. Recreate it as a folder, or make a new \
             agent in another folder",
            dir.trim()
        ),
        None => format!(
            "This agent's folder {missing} no longer exists. Recreate it, or make a new agent \
             in another folder"
        ),
    }
}

/// Whether a turn that failed of this kind never had its tool started.
pub fn never_started(kind: &str) -> bool {
    kind == NOT_STARTED || kind == FOLDER_MISSING || kind == TOOL_MISSING
}

/// What the words of a provider mismatch begin with, so that wherever they are read they are
/// read as that kind.
const PROVIDER_MISMATCH_MARK: &str = "provider_mismatch:";

/// The words a turn ends with whose tool was refused, or stopped, for running on another
/// provider than its agent's: the mark of the kind, then why in plain words.
pub fn provider_mismatch(why: &str) -> String {
    format!("{PROVIDER_MISMATCH_MARK} {}", why.trim())
}

/// The kinds the user is told of, once the Host has stopped trying.
pub const NOTIFY: [&str; 18] = [
    INVALID_REQUEST,
    REFUSED,
    SESSION_LOCKED,
    CONNECTION,
    TRANSIENT,
    INTERRUPTED,
    USAGE_LIMIT,
    AUTH,
    ACCOUNT_PLAN,
    PROMPT_TOO_LONG,
    RUNNER_EXIT,
    TIMEOUT,
    NOT_STARTED,
    MUSE_SESSION_LOCKED,
    PROVIDER_MISMATCH,
    FOLDER_MISSING,
    ENDED_FROM_OUTSIDE,
    TOOL_MISSING,
];

/// The kinds this Host reads that the Python Host does not (`docs/differences.md`).
pub const OWN_KINDS: [&str; 8] = [
    INVALID_REQUEST,
    REFUSED,
    SESSION_LOCKED,
    PROMPT_TOO_LONG,
    PROVIDER_MISMATCH,
    FOLDER_MISSING,
    ENDED_FROM_OUTSIDE,
    TOOL_MISSING,
];

/// The words a turn ends with whose tool said the conversation is too long for its model:
/// the tool's own, after the Host's where they do not say it themselves, so that they are
/// read as that kind whatever the tool's wording.
pub fn prompt_too_long(said: &str) -> String {
    let said = said.trim();
    if PROMPT_TOO_LONG_RE.is_match(said) {
        said.to_string()
    } else if said.is_empty() {
        PROMPT_TOO_LONG_SAID.to_string()
    } else {
        format!("{PROMPT_TOO_LONG_SAID}: {said}")
    }
}

/// How the Host says it, where the tool's words do not.
const PROMPT_TOO_LONG_SAID: &str = "Prompt is too long";

/// What a turn shows while it waits for the machine's network to come back.
pub const NETWORK_WAIT: &str = "Waiting for the network";

/// How the Host says, before the tool's own words, that a turn ended because the machine had
/// no network for as long as a turn waits for it (`recovery::NETWORK_WAIT_MOST_MS`).
const NETWORK_GONE_SAID: &str = "No network for 15 minutes";

/// The words a turn ends with that waited for the network in vain: the Host's, then the
/// tool's, so that both the sentence and what the tool said are kept.
pub fn network_gone(said: &str) -> String {
    let said = said.trim();
    if said.starts_with(NETWORK_GONE_SAID) {
        said.to_string()
    } else if said.is_empty() {
        NETWORK_GONE_SAID.to_string()
    } else {
        format!("{NETWORK_GONE_SAID}: {said}")
    }
}

/// What a Codex turn says when its failure reads like a usage limit and the provider did
/// not confirm that the quota is spent.
pub const QUOTA_UNCONFIRMED_MESSAGE: &str = "Codex could not complete this request. Try again";

/// What a tool said, without what it says a failure is not: a denial is no reading of it.
fn affirmed(message: &str) -> std::borrow::Cow<'_, str> {
    DENIED_USAGE_LIMIT_RE.replace_all(message, " ")
}

/// Whether a failure's words say that its provider turned the request away for a moment:
/// overloaded, holding requests back, or answering with a status of its own that passes.
/// Only such a transient failure is worth waiting for and trying again.
pub fn provider_busy(message: &str) -> bool {
    PROVIDER_BUSY_RE.is_match(message)
}

/// The kind of a failure, from what a tool said of it.
pub fn classify_error(message: &str) -> &'static str {
    let text = message.trim();
    if text.is_empty() {
        return UNKNOWN;
    }
    if text.starts_with("muse_session_locked:") {
        return MUSE_SESSION_LOCKED;
    }
    if text.starts_with(PROVIDER_MISMATCH_MARK) {
        return PROVIDER_MISMATCH;
    }
    if text.starts_with(clarp_spool::FOLDER_MISSING_MARK) {
        return FOLDER_MISSING;
    }
    if text.starts_with(TOOL_MISSING_MARK) {
        return TOOL_MISSING;
    }
    if text.starts_with(ENDED_FROM_OUTSIDE_MARK) {
        return ENDED_FROM_OUTSIDE;
    }
    let text = affirmed(text);
    // The order is the reading. A watchdog's kill is a signal too, and is a timeout, not a
    // stop. A turn that was stopped often also prints a broken pipe as it goes, and must
    // not be tried again. A prompt that is too long counts its tokens, and a count can read
    // as a server's error (`1,529,000`); the tool exits badly on it as well. A usage limit
    // that advertises a plan is a usage limit.
    // A refusal is the model's answer, which a bad exit after it does not change. A malformed
    // request names its status (400) and its indexes, which read as nothing else once the
    // account's kinds are ruled out; a session another process holds says so before its exit.
    let order: [(&LazyLock<Regex>, &str); 12] = [
        (&TIMEOUT_RE, TIMEOUT),
        (&INTERRUPTED_RE, INTERRUPTED),
        (&PROMPT_TOO_LONG_RE, PROMPT_TOO_LONG),
        (&REFUSED_RE, REFUSED),
        (&USAGE_LIMIT_RE, USAGE_LIMIT),
        (&ACCOUNT_PLAN_RE, ACCOUNT_PLAN),
        (&AUTH_RE, AUTH),
        (&SESSION_LOCKED_RE, SESSION_LOCKED),
        (&INVALID_REQUEST_RE, INVALID_REQUEST),
        (&CONNECTION_RE, CONNECTION),
        (&TRANSIENT_RE, TRANSIENT),
        (&RUNNER_EXIT_RE, RUNNER_EXIT),
    ];
    order
        .iter()
        .find(|(wording, _)| wording.is_match(&text))
        .map_or(UNKNOWN, |(_, kind)| *kind)
}

/// Whether a failure is a usage window that clears at its reset: something to wait for.
/// True only for a text that reads as a spent window and as nothing else of the kind: one
/// that also names credits, billing or payment is not known to clear by waiting. A text
/// of the kind that states its own reset is a window, unless it names something no reset
/// clears.
pub fn usage_limit_resets(message: &str) -> bool {
    let message = affirmed(message);
    let message = message.as_ref();
    if STATES_ITS_RESET_RE.is_match(message) && USAGE_LIMIT_RE.is_match(message) {
        return !NO_RESET_CLEARS_RE.is_match(message);
    }
    USAGE_WINDOW_RE.is_match(message) && !USAGE_OTHER_RE.is_match(message)
}

/// A plain reason for a refusal whose own words do not tell the user what to do. Empty
/// when the words of its kind will do.
pub fn explain(message: &str) -> &'static str {
    if OPENCODE_FREE_RE.is_match(message) {
        "This free OpenCode model only runs in OpenCode's own apps. Choose another model for this agent"
    } else if message.trim_start().starts_with(NETWORK_GONE_SAID) {
        "This computer had no network for 15 minutes, so the turn stopped. Send it again once \
         it is online"
    } else if PROVIDER_DOWN_RE.is_match(message) {
        "This model's provider is unavailable right now. Try again later or choose another model"
    } else {
        ""
    }
}

/// What a turn whose tool says it was never signed in is told: not that a sign-in expired.
pub const NOT_SIGNED_IN: &str =
    "Not signed in yet — sign in to this tool on this computer, then try again";

/// Whether a tool's words of a failed sign-in say that it was never signed in at all (Claude
/// Code's "Not logged in · Please run /login"), rather than that a sign-in ran out.
pub fn never_signed_in(said: &str) -> bool {
    let lower = strip_ansi(said).to_lowercase();
    ["not logged in", "please run /login", "not signed in"]
        .iter()
        .any(|words| lower.contains(words))
}

// The control sequences a terminal reads (colours, bold, cursor moves, titles), which a tool
// prints for its terminal and a chat shows as garbage.
static ANSI_RE: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::expect_used)]
    Regex::new(r"\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[@-Z\\-_]")
        .expect("a pattern of this module compiles")
});

/// Words a tool printed for a terminal, without the terminal's control sequences.
pub fn strip_ansi(said: &str) -> std::borrow::Cow<'_, str> {
    if said.contains('\x1b') {
        ANSI_RE.replace_all(said, "")
    } else {
        std::borrow::Cow::Borrowed(said)
    }
}

/// A failure as a person should read it: a provider's JSON body, which a tool appends to
/// its own words, gives way to the message inside it. Anything else comes back as it was,
/// without what is around it.
pub fn provider_message(message: &str) -> String {
    let stripped = strip_ansi(message);
    let text = stripped.trim();
    let Some(start) = text.find('{') else {
        return text.to_string();
    };
    let Some(last) = PROVIDER_MESSAGE_RE
        .captures_iter(&text[start..])
        .last()
        .and_then(|found| found.get(1))
    else {
        return text.to_string();
    };
    let Ok(inner) = serde_json::from_str::<String>(&format!("\"{}\"", last.as_str())) else {
        return text.to_string();
    };
    let prefix = text[..start].trim();
    if prefix.is_empty() {
        inner
    } else {
        format!("{prefix} {inner}").trim().to_string()
    }
}

/// What a turn shows while it waits for an account. An empty model: no account has usage.
/// A model, or none named: the active account does not serve it right now, while the rest
/// of the pool works.
pub fn account_wait_message(backend: &str, model: Option<&str>) -> String {
    match model {
        Some("") => format!("Waiting for a {backend} account with available usage"),
        model => format!(
            "Waiting for a {backend} account that serves {}; the active one does not right now",
            model.unwrap_or("this model")
        ),
    }
}

/// Whether a failure's text is, whole, a turn's wait for an account.
pub fn is_account_wait_message(text: &str) -> bool {
    ACCOUNT_WAIT_RE.is_match(text)
}

mod cli;
mod sentences;
mod wordings;
pub use cli::*;
pub use sentences::*;
use wordings::*;

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
