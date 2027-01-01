//! What the user is told of a turn that ended on a failure.

use super::*;

/// What the user is shown of a turn that ended on a failure: in the agent's state, and as a
/// row under the message that caused it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Told {
    /// The sentence: what explains the tool's words when something does, else the kind's own.
    pub message: String,
    /// What the tool said, cut to 200 characters.
    pub error: String,
    /// The provider's own words out of it, cut to 500.
    pub provider_message: String,
    /// The sentence, and that the message is kept.
    pub summary: String,
    /// The row in the conversation: the sentence, and below it the provider's words when the
    /// sentence does not hold them already.
    pub row: String,
}

impl Told {
    /// Keep the Host's diagnosis and instructions, without the provider's
    /// diagnostic text. Classify first, since two failures of the same kind
    /// can need different actions (first sign-in versus an expired sign-in).
    pub fn without_provider(mut self) -> Self {
        self.error.clear();
        self.provider_message.clear();
        self.row = format!("{}.", self.message.trim_end_matches('.'));
        self
    }
}

/// What only some callers know of a failure.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Known {
    /// Whether the provider confirmed that the quota is spent. `Some(false)`: it was asked
    /// and did not.
    pub quota_confirmed: Option<bool>,
    /// The account was switched already, and the switch waits for the tool's other agents.
    pub switch_pending: bool,
    /// When the account that ran out has usage again, where the tool said so.
    pub resets: Option<Resets>,
}

/// When an account that ran out has usage again, and when that was said: what the time is
/// told against. A time on the day it was said is told as a time of day, and one on another
/// day with its day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Resets {
    pub at_ms: i64,
    pub said_at_ms: i64,
}

/// The text, and after it when the account has usage again, in the Host's own time: "Usage
/// limit reached · resets 18:27". The text alone where no reset is known.
pub fn with_reset(text: &str, resets: Option<Resets>) -> String {
    // The zone is looked up only for a reset: this is asked for every agent's state.
    match resets.and_then(|resets| reset_time_in(resets, &jiff::tz::TimeZone::system())) {
        Some(time) => format!("{text} · resets {time}"),
        None => text.to_string(),
    }
}

/// The time an account has usage again, in this zone: "18:27" on the day it was said,
/// "Wed 18:27" within the week after, "30 Nov 18:27" beyond, and "2 Jan 2027 18:27" in
/// another year. `None` for a time that is no time.
pub fn reset_time_in(resets: Resets, zone: &jiff::tz::TimeZone) -> Option<String> {
    let zoned = |ms: i64| {
        jiff::Timestamp::from_millisecond(ms)
            .ok()
            .map(|at| at.to_zoned(zone.clone()))
    };
    let (at, said) = (zoned(resets.at_ms)?, zoned(resets.said_at_ms)?);
    let clock = at.strftime("%H:%M").to_string();
    let ahead = said.date().until(at.date()).ok()?.get_days();
    Some(match ahead {
        0 => clock,
        1..=6 => format!("{} {clock}", at.strftime("%a")),
        _ if at.year() == said.year() => format!("{} {} {clock}", at.day(), at.strftime("%b")),
        _ => format!("{} {} {} {clock}", at.day(), at.strftime("%b"), at.year()),
    })
}

/// The sentence of a kind of failure whose words explain nothing by themselves.
pub(super) fn sentence(kind: &str, model: &str) -> String {
    match kind {
        CONNECTION => "Connection lost — retries exhausted".to_string(),
        TRANSIENT => "API unavailable (overloaded / rate limited)".to_string(),
        INTERRUPTED => "Turn interrupted".to_string(),
        crate::agent_moves::MOVED => "The agent moved to another Host".to_string(),
        USAGE_LIMIT => "Usage limit reached".to_string(),
        INVALID_REQUEST => "The provider rejected the conversation's history. Start a fresh \
             session and try again"
            .to_string(),
        REFUSED => "The model refused to answer (a safety filter blocked it)".to_string(),
        SESSION_LOCKED => {
            "The tool's session is busy in another process. Try again in a moment".to_string()
        }
        AUTH => "Sign-in expired — could not refresh the account".to_string(),
        RUNNER_EXIT => "Agent process exited unexpectedly".to_string(),
        TIMEOUT => "Turn timed out — backend stopped responding".to_string(),
        NOT_STARTED => "The turn could not be started".to_string(),
        FOLDER_MISSING => "The turn could not start: the agent's folder no longer exists. \
             Recreate it, or make a new agent in another folder"
            .to_string(),
        TOOL_MISSING => "The turn could not start: the agent's CLI is not installed on this \
             computer"
            .to_string(),
        PROVIDER_MISMATCH => "This agent's turn was stopped: it ran, or would have run, on \
             another model provider than the one it is bound to. Check its Codex home and provider"
            .to_string(),
        PROMPT_TOO_LONG => "This conversation is too long for the model. Compact it or start \
             a new one"
            .to_string(),
        ACCOUNT_PLAN => format!(
            "This account's plan does not include {}. Switch to an account that has it or \
             choose another model",
            if model.is_empty() {
                "this model"
            } else {
                model
            }
        ),
        _ => "Turn failed".to_string(),
    }
}

/// What the user is told of a turn of this model that ended on a failure of this kind, with
/// these words of the tool's. The Python Host's wording (`turn_retry._mark_interrupted` and
/// `_record_failure_row`), held to it by `tests/failure_vectors.rs`.
pub fn told(kind: &str, said: &str, model: &str, known: Known) -> Told {
    // A missing folder is said in the Host's own sentence, which names the folder: there are
    // no words of a tool's to add.
    if let Some(dir) = missing_folder(said) {
        let message = folder_missing_sentence(dir);
        return Told {
            summary: format!("{message}. Your message is saved."),
            error: said.chars().take(200).collect(),
            provider_message: String::new(),
            row: format!("{message}."),
            message,
        };
    }
    // So is a CLI that is not installed: the Host's sentence says what to install and how to
    // sign in; nothing was started that could have said more.
    if let Some(sentence) = missing_tool(said) {
        let message = sentence.trim_end_matches('.').to_string();
        return Told {
            summary: format!("{message}. Your message is saved."),
            error: said.chars().take(200).collect(),
            provider_message: String::new(),
            row: format!("{message}."),
            message,
        };
    }
    // So is a turn ended from outside: the Host's sentence names the signal, and the tool's
    // words, written as it was ended, say nothing of it.
    if let Some(sentence) = outside_sentence(said) {
        let message = sentence.to_string();
        return Told {
            summary: format!("{message}. Your message is saved."),
            error: said.chars().take(200).collect(),
            provider_message: String::new(),
            row: format!("{message}."),
            message,
        };
    }
    let explained = explain(said);
    let mut message = if !explained.is_empty() {
        explained.to_string()
    } else if kind == AUTH && never_signed_in(said) {
        NOT_SIGNED_IN.to_string()
    } else {
        sentence(kind, model)
    };
    if kind == USAGE_LIMIT && known.quota_confirmed == Some(false) {
        message = QUOTA_UNCONFIRMED_MESSAGE.to_string();
    } else if kind == USAGE_LIMIT && explained.is_empty() {
        message = with_reset(&message, known.resets);
    }
    if known.switch_pending {
        message.push_str(
            " — the account switch waits until no Codex agent is busy; send again once they finish",
        );
    }
    let provider = provider_message(said);
    let mut row = format!("{message}.");
    if !provider.is_empty() && !message.contains(provider.as_str()) {
        row.push_str("\n\n");
        row.extend(provider.chars().take(1000));
    }
    Told {
        summary: format!("{message}. Your message is saved."),
        error: strip_ansi(said).chars().take(200).collect(),
        provider_message: provider.chars().take(500).collect(),
        message,
        row,
    }
}
