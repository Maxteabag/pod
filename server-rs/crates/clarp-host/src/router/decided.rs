//! What is done with a spoken message once a model decided about it: it is sent to the agent it
//! is for, or a part of it to each agent the model found an intent for; its user is asked whom
//! it was for; or it is let be.

use super::verdict::{Dispatch, coalesce};
use super::*;

/// The model's dispatches as checked against the roster.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Placed {
    /// One for each agent that is sent something, the first-listed first. Each carries the
    /// words that agent is sent.
    pub(crate) sends: Vec<Dispatch>,
    /// Those whose agent is not on the roster, as the model gave them.
    pub(crate) unplaced: Vec<Dispatch>,
}

/// Keeps aside the dispatches to agents not on the roster and makes the parts for one agent
/// one message. A message the model gave to one agent alone is sent to it whole, word for
/// word, as it was before a message could go to several agents.
pub(crate) fn place(dispatches: Vec<Dispatch>, eligible: &[&str], whole: &str) -> Placed {
    let (valid, unplaced): (Vec<Dispatch>, Vec<Dispatch>) = dispatches
        .into_iter()
        .partition(|part| eligible.contains(&part.target_session.as_str()));
    let mut sends = coalesce(valid);
    let alone = sends.len() == 1 && unplaced.is_empty();
    for send in &mut sends {
        if alone || send.text.is_empty() {
            whole.clone_into(&mut send.text);
        }
    }
    Placed { sends, unplaced }
}

/// Why a message whose every agent the model named is not there was not sent.
pub(crate) fn unavailable(unplaced: &[Dispatch], reason: &str) -> String {
    let named: Vec<String> = unplaced
        .iter()
        .map(|part| format!("'{}'", part.target_session))
        .collect();
    let sessions = if named.len() == 1 {
        "session"
    } else {
        "sessions"
    };
    format!(
        "model selected unavailable {sessions} {}: {reason}",
        named.join(", ")
    )
}

fn receipt(part: &Dispatch) -> Value {
    json!({
        "target_session": part.target_session,
        "text": part.text,
        "reason": part.reason,
    })
}

/// The ids a part after the first is sent under: the message's own with its agent's session
/// after them, so that each agent's row has an id of its own, and the same message sent again
/// is not taken twice by an agent the model lists in another order the second time. The first
/// part keeps the message's ids, which its app watches for.
fn ids_of(
    request: &SendRequest,
    trace_id: &str,
    index: usize,
    session: &str,
) -> (String, Option<String>) {
    let client = request
        .client_msg_id
        .as_deref()
        .map(python::strip)
        .filter(|id| !id.is_empty());
    if index == 0 {
        return (trace_id.to_string(), client.map(str::to_string));
    }
    (
        format!("{trace_id}-{session}"),
        client.map(|id| format!("{id}-{session}")),
    )
}

/// One decision about one message, and what is kept of it.
pub(super) struct Decided<'a> {
    pub(super) app: &'a App,
    pub(super) request: &'a SendRequest,
    pub(super) text: &'a str,
    pub(super) trace_id: &'a str,
    pub(super) requested: &'a str,
    pub(super) made: &'a Made,
    pub(super) backend: &'a str,
    pub(super) model: &'a str,
    pub(super) latency_ms: i64,
    pub(super) voice_id: &'a str,
}

impl Decided<'_> {
    fn row(&self, kind: &str, fields: Value) -> Value {
        let mut row = json!({
            "trace_id": self.trace_id,
            "utterance": self.text,
            "requested_session": self.requested,
            "provider": self.backend,
            "model": self.model,
            "latency_ms": self.latency_ms,
            "decision_kind": kind,
        });
        if let (Some(row), Value::Object(fields)) = (row.as_object_mut(), fields) {
            row.extend(fields);
        }
        row
    }

    fn answer(&self, action: &str, decision_id: i64, decision: Value) -> SendResponse {
        SendResponse {
            ok: true,
            trace_id: self.trace_id.to_string(),
            orchestrator: Some(json!({
                "action": action,
                "decision_id": decision_id,
                "decision": decision,
            })),
            ..SendResponse::default()
        }
    }

    fn answered(&self, action: &str, decision_id: i64, decision: Value) -> Routed {
        let answer = self.answer(action, decision_id, decision);
        Routed::Answered(StatusCode::OK, Box::new(answer))
    }

    /// Sends each agent its part. The first-listed agent is sent its part last, so that the
    /// focus ends with it, and is the session the answer names; where its send was refused,
    /// the first agent whose send was taken is. Refused only where every send was.
    pub(super) async fn route(
        &self,
        placed: Placed,
        reason: String,
        recipient: Option<&mut String>,
    ) -> Result<Routed, ApiError> {
        let app = self.app;
        let mut base = self.request.clone();
        if let Some(call) = base.call_id.clone().filter(|c| !c.trim().is_empty())
            && !app.calls.is_up(app, call.trim()).await
        {
            base.call_id = None;
        }
        let made_of = |text: &str| Made {
            trace_named: false,
            in_person: self.made.in_person && text == self.text,
            ..self.made.clone()
        };
        let mut results: Vec<Option<Result<SendResponse, ApiError>>> =
            placed.sends.iter().map(|_| None).collect();
        for (index, part) in placed.sends.iter().enumerate().rev() {
            let (trace, client_msg_id) = ids_of(&base, self.trace_id, index, &part.target_session);
            let forward = SendRequest {
                session: part.target_session.clone(),
                text: part.text.clone(),
                trace_id: Some(trace),
                client_msg_id,
                force_session: Some(true),
                orchestrator_fallback: None,
                ..base.clone()
            };
            let made = made_of(&part.text);
            results[index] = Some(edge::send_from(app, forward, &made).await);
        }

        let mut taken: Option<SendResponse> = None;
        let mut refused: Option<(String, ApiError)> = None;
        let mut dispatches = Vec::with_capacity(placed.sends.len());
        for (part, result) in placed.sends.iter().zip(results) {
            let mut kept = receipt(part);
            match result {
                Some(Ok(sent)) => {
                    kept["target_session"] = json!(sent.session);
                    kept["dispatch"] = json!(sent.dispatch);
                    kept["ok"] = json!(true);
                    taken.get_or_insert(sent);
                }
                Some(Err(why)) => {
                    kept["ok"] = json!(false);
                    kept["error"] = json!(why.message());
                    refused.get_or_insert((part.target_session.clone(), why));
                }
                None => continue,
            }
            dispatches.push(kept);
        }
        let sent = match (taken, refused) {
            (Some(sent), _) => sent,
            (None, Some((target, why))) => {
                if let Some(recipient) = recipient
                    && let Some(member) = app.member(&target)
                {
                    recipient.clone_from(&member.record.agent_id);
                }
                return Err(why);
            }
            (None, None) => {
                let none = "the delegator sent the message to no agent";
                return Err(ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, none));
            }
        };
        let unplaced: Vec<Value> = placed.unplaced.iter().map(receipt).collect();
        let decision = json!({
            "kind": "agent_message",
            "target_session": sent.session,
            "reason": reason,
            "dispatches": dispatches,
            "unplaced": unplaced,
        });
        let row = self.row(
            "agent_message",
            json!({
                "action": "route",
                "target_session": sent.session,
                "reason": reason,
                "dispatches": dispatches,
                "unplaced": unplaced,
            }),
        );
        let decision_id = app.router.record(app, row).await.unwrap_or(0);
        let answer = SendResponse {
            session: sent.session,
            dispatch: sent.dispatch,
            ..self.answer("route", decision_id, decision)
        };
        Ok(Routed::Answered(StatusCode::OK, Box::new(answer)))
    }

    /// Asks the user whom the message was for, aloud where there is something to ask.
    pub(super) async fn clarify(
        &self,
        clarify_question: String,
        reason: String,
        error: &str,
    ) -> Result<Routed, ApiError> {
        if !clarify_question.trim().is_empty() {
            let speaker = AgentRecord {
                persona: "Clarp".to_string(),
                voice_id: self.voice_id.to_string(),
                ..AgentRecord::default()
            };
            self.app.mouth.announce(&speaker, &clarify_question).await;
        }
        let decision = json!({
            "kind": "clarify",
            "target_session": "",
            "reason": reason,
            "spoken_text": clarify_question,
        });
        let row = self.row(
            "clarify",
            json!({
                "error": error,
                "action": "clarify",
                "target_session": "",
                "reason": reason,
                "spoken_text": clarify_question,
            }),
        );
        let decision_id = self.app.router.record(self.app, row).await.unwrap_or(0);
        Ok(self.answered("clarify", decision_id, decision))
    }

    /// Lets be what was not meant for anybody.
    pub(super) async fn ignore(&self, reason: String) -> Result<Routed, ApiError> {
        let decision = json!({
            "kind": rules::IGNORED,
            "target_session": "",
            "reason": reason,
        });
        let row = self.row(
            rules::IGNORED,
            json!({
                "action": rules::IGNORED,
                "target_session": "",
                "reason": reason,
            }),
        );
        let decision_id = self.app.router.record(self.app, row).await.unwrap_or(0);
        Ok(self.answered(rules::IGNORED, decision_id, decision))
    }
}
