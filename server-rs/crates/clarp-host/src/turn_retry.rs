//! `POST /turn-retry`: the user's message whose turn failed, sent again at the user's word
//! (feature `turn_retry`, `docs/turn-errors.md`). It is what the buttons of a turn error do:
//! try again now, at the time the account has usage again, or after the conversation was
//! made shorter.
//!
//! The message goes again as a new message of the user's, with the same words (an attachment
//! is a link in them): the chat shows that it was sent again. Its id is made from the failed
//! message's, so a second tap is the same message, not a second one. A message whose turn
//! still runs, or that has an answer, is not sent again (409). A turn after one whose history
//! the provider rejected begins a fresh session by itself (`clarp_actor`), so `fresh` asks
//! nothing more than a try again.
//!
//! An agent's tools may ask it too, as they may send; the Host's log says which turn did.
//!
//! A try at a time is kept with the fleet until it is sent (`KEPT`), so a Host started again
//! in between still sends it. The schedules' runner looks for what is due.

use axum::Extension;
use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use clarp_kernel::conversation::Entry;
use clarp_kernel::turn::Origin;
use clarp_protocol::requests::SendRequest;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::edge::{ApiError, App, Principal};

/// The kind the tries at a time are kept as, one record each.
const KIND: &str = "turn-retry";

/// What this desk keeps, declared once (`kept.rs`).
pub(crate) const KEPT: &[crate::kept::Kind] = &[crate::kept::Kind::book(
    KIND,
    crate::kept::Key::Plain,
    crate::kept::fits::<Planned>,
)];

/// A message to be sent again at a time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Planned {
    agent_id: String,
    message_id: String,
    text: String,
    at_ms: i64,
    /// The user wrote it in person, and asked for this try so.
    #[serde(default)]
    in_person: bool,
    /// An agent's tool wrote it or asked for this try.
    #[serde(default)]
    by_a_tool: bool,
}

/// When the next planned try is due, as the runner knows it without reading the store.
#[derive(Debug, Default)]
pub(crate) struct Next(std::sync::Mutex<Known>);

#[derive(Debug, Default, Clone, Copy)]
struct Known {
    /// Counts the tries planned: a read of the store that one was planned beside is not the
    /// whole of it.
    planned: u64,
    /// `None` until the store was read; then the earliest try, if there is any.
    at: Option<Option<i64>>,
}

impl Next {
    fn known(&self) -> std::sync::MutexGuard<'_, Known> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// When the next try is due, if there is any; `Err` while that has to be read.
    pub(crate) fn at(&self) -> Result<Option<i64>, ()> {
        self.known().at.ok_or(())
    }

    /// A try was kept, due at `at_ms`.
    fn plan(&self, at_ms: i64) {
        let mut known = self.known();
        known.planned += 1;
        if let Some(at) = &mut known.at {
            *at = Some(at.map_or(at_ms, |at| at.min(at_ms)));
        }
    }

    /// What a read of the store that began when `planned` were planned found (`None`: it is to
    /// be read again).
    fn read(&self, planned: u64, at: Option<Option<i64>>) {
        let mut known = self.known();
        known.at = at.filter(|_| known.planned == planned);
    }
}

/// How far ahead a try may be planned: a usage window resets within a week.
const FURTHEST_MS: i64 = 8 * 24 * 60 * 60 * 1000;

/// The id a message sent again is filed under: one per failed message.
fn again_id(message_id: &str) -> String {
    format!("retry-{message_id}")
}

/// The key a planned try is kept under.
fn planned_key(agent_id: &str, message_id: &str) -> String {
    format!("{agent_id}:{message_id}")
}

fn bad(why: &str) -> Response {
    ApiError::new(StatusCode::BAD_REQUEST, why).into_response()
}

/// `POST /turn-retry {"session", "message_id", "at_ms"?, "compact"?, "fresh"?}`.
async fn retry(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Ok(Value::Object(asked)) = serde_json::from_slice::<Value>(&body) else {
        return bad("bad json");
    };
    let text_of = |key: &str| asked.get(key).and_then(Value::as_str).map_or("", str::trim);
    let (session, message_id) = (text_of("session"), text_of("message_id"));
    if !principal.is_agent_request(&headers)
        && let Some(summary) = app.lockdown.blocked_for_session_for_caller(
            app.clock.now_ms(),
            session,
            principal.device_id(),
        )
    {
        return crate::lockdown::locked_response(&summary);
    }
    if session.is_empty() || message_id.is_empty() {
        return bad("session and message_id required");
    }
    let at_ms = asked.get("at_ms").and_then(Value::as_i64);
    let compact = asked.get("compact").and_then(Value::as_bool) == Some(true);
    // A device paired with limited access may send, and so try again; making the conversation
    // shorter is a full device's.
    if compact
        && matches!(
            principal,
            Principal::Device {
                scope: crate::pairing::Scope::Limited,
                ..
            }
        )
    {
        return ApiError::new(
            StatusCode::FORBIDDEN,
            clarp_kernel::devices::LIMITED_REFUSAL,
        )
        .into_response();
    }
    if principal == Principal::Tools {
        let turn = headers
            .get("x-clarp-turn")
            .and_then(|value| value.to_str().ok())
            .unwrap_or("none named");
        eprintln!(
            "clarp-host: /turn-retry for {session} {message_id} asked by an agent's tools (turn {turn})"
        );
    }
    let Some(member) = app.fleet.directory().named(session).cloned() else {
        return ApiError::new(StatusCode::NOT_FOUND, "no such agent").into_response();
    };
    match crate::notify_settings::action_owner(&asked) {
        Err(why) => return why.into_response(),
        Ok(Some(id)) if id != member.record.agent_id => {
            return ApiError::new(StatusCode::CONFLICT, "notification_target_changed")
                .into_response();
        }
        _ => {}
    }
    let message = match member.agent.row(message_id.to_string()).await {
        Ok(Some(version)) => match version.entry {
            Entry::Message(message) => message,
            _ => return ApiError::new(StatusCode::NOT_FOUND, "message not found").into_response(),
        },
        Ok(None) => {
            return ApiError::new(StatusCode::NOT_FOUND, "message not found").into_response();
        }
        Err(why) => return ApiError::from(why).into_response(),
    };
    // Only the user's own words go again as the user's.
    if message.origin != Origin::User || message.sender.is_some() || message.text.trim().is_empty()
    {
        return ApiError::new(StatusCode::CONFLICT, "not a message of the user's").into_response();
    }
    if let Some(why) = settled_otherwise(&member, &message.id).await {
        return ApiError::new(StatusCode::CONFLICT, why).into_response();
    }
    let own_app = crate::voice::thinker::own_app(&app, &principal, &headers);
    let driven = crate::client_control::driven_chat(&member.record.agent_id);
    let in_person = message.in_person && own_app.is_some() && !driven;
    let by_a_tool = message.by_a_tool || driven || principal.may_be_an_agent(&app, &headers);
    let now = app.clock.now_ms();
    if at_ms.is_some_and(|at| at > now + FURTHEST_MS) {
        return bad("at_ms is more than a week ahead");
    }
    if let Some(at_ms) = at_ms.filter(|at| *at > now + 1_000) {
        let planned = Planned {
            agent_id: member.record.agent_id.clone(),
            message_id: message.id.clone(),
            text: message.text.clone(),
            at_ms,
            in_person,
            by_a_tool,
        };
        let key = planned_key(&planned.agent_id, &planned.message_id);
        let Ok(stored) = serde_json::to_vec(&planned) else {
            return ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "could not keep it")
                .into_response();
        };
        if let Err(why) = app.fleet.keep(KIND, key, Some(stored)).await {
            return ApiError::new(StatusCode::SERVICE_UNAVAILABLE, why.0).into_response();
        }
        app.schedules.retries.plan(at_ms);
        app.schedules.wake();
        return Json(json!({"ok": true, "status": "scheduled", "at_ms": at_ms})).into_response();
    }
    // Sent now: a try planned for later is no longer wanted.
    if let Err(why) = app
        .fleet
        .keep(
            KIND,
            planned_key(&member.record.agent_id, &message.id),
            None,
        )
        .await
    {
        app.fleet.unkept(KIND, &why.0);
    }
    if compact {
        // The conversation is made shorter first; the message waits behind it.
        let asked =
            json!({"session": member.record.session, "if_agent_id": member.record.agent_id})
                .to_string();
        let answer = crate::compact::compact(State(app.clone()), Bytes::from(asked)).await;
        if !answer.status().is_success() {
            return answer;
        }
    }
    match send_again(
        &app,
        &member.record.session,
        &member.record.agent_id,
        (&message.id, &message.text),
        (in_person, by_a_tool),
    )
    .await
    {
        Ok(()) => Json(json!({
            "ok": true,
            "status": if compact { "compacting" } else { "queued" },
        }))
        .into_response(),
        Err(why) => why.into_response(),
    }
}

/// The user's words, sent to the agent again as a new message of theirs. It waits behind a
/// turn that runs (the compaction asked for just before, say). `in_person`: they wrote them so,
/// and asked for this so. `by_a_tool`: an agent's tool had a part in it.
async fn send_again(
    app: &App,
    session: &str,
    agent_id: &str,
    (message_id, text): (&str, &str),
    (in_person, by_a_tool): (bool, bool),
) -> Result<(), ApiError> {
    let request = SendRequest {
        session: session.to_string(),
        if_agent_id: Some(agent_id.to_owned()),
        text: text.to_string(),
        client_msg_id: Some(again_id(message_id)),
        queue_if_busy: Some(true),
        force_session: Some(true),
        synthesize_audio: Some(false),
        hands_free: Some(false),
        client: Some("turn-retry".to_string()),
        ..SendRequest::default()
    };
    let sent = crate::edge::send_again(app, request, (in_person, by_a_tool)).await;
    sent.map(|_| ())
}

/// Why a message is not to be sent again, if it is not: its turn still runs or waits, it has
/// an answer, or it went again already. `None`: its turn failed or was cut off.
async fn settled_otherwise(
    member: &crate::fleet::Member,
    message_id: &str,
) -> Option<&'static str> {
    match member.agent.fate(message_id.to_string()).await {
        Ok(clarp_actor::TurnFate::Runs | clarp_actor::TurnFate::Waits) => {
            return Some("its turn still runs");
        }
        Ok(clarp_actor::TurnFate::Ended { status, .. }) if status == "completed" => {
            return Some("it has an answer already");
        }
        _ => {}
    }
    let again = format!("u-{}", again_id(message_id));
    matches!(member.agent.row(again).await, Ok(Some(_))).then_some("it was sent again already")
}

/// The schedules' runner's turn: every try whose time has come is sent, and forgotten. The store
/// is read only when one is due, and until it was read once.
pub async fn run_due(app: &App) {
    let next = &app.schedules.retries;
    let known = *next.known();
    if known
        .at
        .is_some_and(|at| at.is_none_or(|at| at > app.clock.now_ms()))
    {
        return;
    }
    // Known again once the whole of it was read and what was due was let go.
    let mut left = Some(None::<i64>);
    let Ok(kept) = app.fleet.kept_all(KIND).await else {
        next.read(known.planned, None);
        return;
    };
    let now = app.clock.now_ms();
    for (key, stored) in kept {
        let Ok(planned) = serde_json::from_slice::<Planned>(&stored) else {
            // What cannot be read is no try: it is let go, and a failure to is said.
            if let Err(why) = app.fleet.keep(KIND, key, None).await {
                app.fleet.unkept(KIND, &why.0);
            }
            continue;
        };
        if planned.at_ms > now {
            left = left.map(|at| Some(at.map_or(planned.at_ms, |at| at.min(planned.at_ms))));
            continue;
        }
        // Forgotten first: a try is sent at most once, even if the send then fails.
        if app.fleet.keep(KIND, key, None).await.is_err() {
            left = None;
            continue;
        }
        let directory = app.fleet.directory();
        let Some(member) = directory
            .members
            .iter()
            .find(|member| member.record.agent_id == planned.agent_id)
        else {
            continue;
        };
        // What came of it meanwhile decides: an answer, or a try sent with the button, and there
        // is nothing to send. The same words typed again by hand are not recognised.
        if let Some(why) = settled_otherwise(member, &planned.message_id).await {
            eprintln!(
                "clarp-host: the message {} of {} is not sent again at its time: {why}",
                planned.message_id, member.record.session
            );
            continue;
        }
        if let Err(why) = send_again(
            app,
            &member.record.session,
            &planned.agent_id,
            (&planned.message_id, &planned.text),
            (planned.in_person, planned.by_a_tool),
        )
        .await
        {
            eprintln!(
                "clarp-host: the message {} of {} was not sent again at its time: {}",
                planned.message_id,
                member.record.session,
                why.message()
            );
        }
    }
    next.read(known.planned, left);
}

pub fn routes() -> Router<App> {
    Router::new().route("/turn-retry", post(retry))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_try_planned_beside_a_read_of_the_store_is_never_missed() {
        let next = Next::default();
        assert_eq!(next.at(), Err(()));
        next.read(0, Some(None));
        assert_eq!(next.at(), Ok(None));
        next.plan(50);
        next.plan(90);
        assert_eq!(next.at(), Ok(Some(50)));
        // The store was read before the third was kept: what was read is not the whole of it.
        let before = next.known().planned;
        next.plan(70);
        next.read(before, Some(Some(90)));
        assert_eq!(next.at(), Err(()));
        let planned = next.known().planned;
        next.read(planned, Some(Some(70)));
        assert_eq!(next.at(), Ok(Some(70)));
    }

    #[tokio::test]
    async fn the_store_is_read_once_while_nothing_is_planned_and_again_when_a_try_is_due() {
        let place = crate::unkept::at_the_port::place("turn-retry-due");
        let app = place.app().await;
        let next = &app.schedules.retries;
        run_due(&app).await;
        assert_eq!(next.at(), Ok(None));
        // Kept without a word to the runner: a look that read the store would find it.
        let now = app.clock.now_ms();
        let planned = |at_ms| {
            serde_json::to_vec(&Planned {
                agent_id: "gone".into(),
                message_id: "m".into(),
                text: "again".into(),
                at_ms,
                in_person: false,
                by_a_tool: false,
            })
            .unwrap()
        };
        let keep = |at_ms| {
            app.fleet
                .keep(KIND, planned_key("gone", "m"), Some(planned(at_ms)))
        };
        keep(now + 60_000).await.unwrap();
        run_due(&app).await;
        assert_eq!(next.at(), Ok(None));
        next.plan(now + 60_000);
        run_due(&app).await;
        assert_eq!(next.at(), Ok(Some(now + 60_000)));
        // Due: read, sent on (its agent is gone) and forgotten.
        keep(now - 1).await.unwrap();
        next.plan(now - 1);
        run_due(&app).await;
        assert_eq!(next.at(), Ok(None));
        assert!(app.fleet.kept_all(KIND).await.unwrap().is_empty());
    }
}
