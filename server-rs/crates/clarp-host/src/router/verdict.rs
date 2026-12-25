//! What a model answered about a spoken message, and what is done where none did.

use super::*;

/// One part of a spoken message the model gave to one agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Dispatch {
    pub(crate) target_session: String,
    /// What that agent is sent, in the model's words. Empty where the model gave no text of
    /// its own: the agent is sent the whole message then.
    pub(crate) text: String,
    pub(crate) reason: String,
}

/// Three-way stateless frontier routing verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// The message goes to one agent, or, where the model found intents for several agents in
    /// it, a part of it to each of them. Never empty.
    Route {
        dispatches: Vec<Dispatch>,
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

fn text_of(obj: &Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter()
        .filter_map(|key| obj.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .find(|s| !s.is_empty())
        .map(str::to_string)
}

/// The parts the model gave to agents: its `dispatches`, or the one `target_session` of the
/// answer as it was before a message could go to several agents.
fn dispatches_of(obj: &Map<String, Value>) -> Vec<Dispatch> {
    if let Some(listed) = obj.get("dispatches").and_then(Value::as_array) {
        let listed = listed
            .iter()
            .filter_map(Value::as_object)
            .filter_map(|part| {
                Some(Dispatch {
                    target_session: text_of(part, &["session", "target_session", "target"])?,
                    text: text_of(part, &["text", "message"]).unwrap_or_default(),
                    reason: text_of(part, &["reason"]).unwrap_or_default(),
                })
            });
        let listed: Vec<Dispatch> = listed.collect();
        if !listed.is_empty() {
            return listed;
        }
    }
    let one = text_of(obj, &["target_session"]).map(|target_session| Dispatch {
        target_session,
        text: String::new(),
        reason: text_of(obj, &["reason"]).unwrap_or_default(),
    });
    one.into_iter().collect()
}

/// Parts given to the same agent are sent to it as one message, in the order the model gave
/// them; each agent keeps the place of its first part.
pub(crate) fn coalesce(dispatches: Vec<Dispatch>) -> Vec<Dispatch> {
    let mut out: Vec<Dispatch> = Vec::with_capacity(dispatches.len());
    for part in dispatches {
        let Some(same) = out
            .iter_mut()
            .find(|kept| kept.target_session == part.target_session)
        else {
            out.push(part);
            continue;
        };
        // A part without words of its own stands for the whole message, which holds the rest.
        if same.text.is_empty() || part.text.is_empty() {
            same.text.clear();
        } else if !same.text.contains(&part.text) {
            same.text = format!("{}\n\n{}", same.text, part.text);
        }
        if !part.reason.is_empty() && !same.reason.contains(&part.reason) {
            same.reason = if same.reason.is_empty() {
                part.reason
            } else {
                format!("{}; {}", same.reason, part.reason)
            };
        }
    }
    out
}

/// Parses the frontier model's JSON response: `{action, dispatches, reason, clarify_question}`,
/// the single-target `{action, target_session, reason, clarify_question}` it answered before,
/// and legacy `{kind, target_session, reason, spoken_text}` test mocks.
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
    let question = str_field("clarify_question").or_else(|| str_field("spoken_text"));

    match action.as_str() {
        "route" | "agent_message" => match dispatches_of(&obj) {
            dispatches if !dispatches.is_empty() => {
                let reason = if reason.is_empty() {
                    dispatches[0].reason.clone()
                } else {
                    reason
                };
                Ok(Verdict::Route { dispatches, reason })
            }
            _ => Ok(Verdict::Clarify {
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
