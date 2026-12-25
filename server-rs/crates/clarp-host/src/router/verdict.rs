//! What a model answered about a spoken message, and what is done where none did.

use super::*;

/// Three-way stateless frontier routing verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Verdict {
    Route {
        target_session: String,
        reason: String,
    },
    Clarify {
        clarify_question: String,
        reason: String,
    },
    Ignore {
        reason: String,
    },
}

/// Parses the frontier model's JSON response (supporting strict `{action, target_session, reason,
/// clarify_question}` as well as legacy `{kind, target_session, reason, spoken_text}` test mocks).
pub(crate) fn parse_verdict(raw: &str) -> Result<Verdict, String> {
    let obj = rules::extract_json(raw)?;
    let str_field = |key: &str| {
        obj.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let action = str_field("action")
        .or_else(|| str_field("kind"))
        .or_else(|| str_field("decision_kind"))
        .ok_or_else(|| "missing action field".to_string())?
        .to_ascii_lowercase();
    let reason = str_field("reason").unwrap_or_default();
    let target = str_field("target_session");
    let question = str_field("clarify_question").or_else(|| str_field("spoken_text"));

    match action.as_str() {
        "route" | "agent_message" => match target {
            Some(target_session) => Ok(Verdict::Route {
                target_session,
                reason,
            }),
            None => Ok(Verdict::Clarify {
                clarify_question: question
                    .unwrap_or_else(|| "Which agent should handle this?".to_string()),
                reason: if reason.is_empty() {
                    "No target_session returned.".to_string()
                } else {
                    reason
                },
            }),
        },
        "clarify" | "ambiguous" => Ok(Verdict::Clarify {
            clarify_question: question
                .unwrap_or_else(|| "Which agent should handle this?".to_string()),
            reason,
        }),
        "ignore" | "ignored" => Ok(Verdict::Ignore { reason }),
        other => Err(format!("unsupported delegator action: {other}")),
    }
}

pub(super) fn invalid(why: &str) -> String {
    format!("invalid delegator response: {why}")
}

/// What is done where no model placed the message: its user is asked.
pub(super) fn unanswered(why: &str) -> Verdict {
    Verdict::Clarify {
        clarify_question: "Which agent should handle this?".to_string(),
        reason: why.to_string(),
    }
}

/// What came of asking, and the tool and model the decision names.
pub(super) struct Told {
    pub(super) verdict: Verdict,
    pub(super) backend: String,
    pub(super) model: String,
    /// Why no model placed the message, in the words of the last one asked; else empty.
    pub(super) error: String,
}

impl Told {
    pub(super) fn placed(verdict: Verdict, runtime: FrontierRuntime) -> Self {
        Self {
            verdict,
            model: runtime.label(),
            backend: runtime.backend,
            error: String::new(),
        }
    }

    pub(super) fn unplaced(error: String, backend: &str, model: &str) -> Self {
        Self {
            verdict: unanswered(&format!("delegator unavailable: {error}")),
            backend: backend.to_string(),
            model: if model.is_empty() { backend } else { model }.to_string(),
            error,
        }
    }
}
