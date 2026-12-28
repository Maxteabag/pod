//! The Live Agent of a recording (feature `stream_of_thought`): the user thinks aloud, and what
//! they ask for in passing is done while the recording goes on.
//!
//! The app sends the words while they are said: those that settled, which are kept with the
//! recording, and those that may still change, which are not. A model ([`judge`]) reads the whole
//! stream with what is on the phone and what can be done. It mostly answers with nothing. What it
//! wants is done unchanged ([`act`]), within the limits that are the Host's, and kept in the
//! recording's timeline ([`book`]). Whether words are finished enough to act on is the model's to
//! say.
//!
//! One model call runs for a recording at a time ([`turns`]). Words that arrive meanwhile are in
//! the next.
mod act;
pub(super) mod book;
mod judge;
pub(super) mod turns;

use super::{Answer, Error, bad, conflict, disk, store};
use crate::edge::{App, Principal};
use crate::features::package_control::{record, runtime_config};
use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use book::{Action, Segment, Status};
use http::{HeaderMap, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Instant;
use turns::Turn;

pub(super) const CAPABILITY: &str = "stream_of_thought";
/// Its settings are those of a janitor of the module: `/modules/recordings/janitors/live_agent`.
pub(super) const SETTINGS_CAPABILITY: &str = "stream_of_thought_settings";
const MODULE: &str = "recordings";
pub(in crate::features) const JANITOR: &str = "live_agent";
const OFF: &str = "the Live Agent is switched off in the settings of the Recordings module";

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route(
            "/recordings/sessions/{id}/live-agent",
            get(timeline).put(switch),
        )
        .route("/recordings/sessions/{id}/live-agent/pauses", post(pause))
        .route(
            "/recordings/sessions/{id}/live-agent/actions/{action_id}/{answer}",
            post(answer),
        )
        .route("/recordings/{id}/live-agent", get(timeline))
}

#[derive(Deserialize)]
struct Switch {
    enabled: bool,
    device_id: Option<String>,
}

#[derive(Deserialize)]
struct Pause {
    #[serde(default)]
    segments: Vec<Segment>,
    #[serde(default)]
    unsettled: String,
    /// What the phone wants the model to know of this moment: what plays, where in it, its words.
    #[serde(default)]
    context: Value,
    /// The app's state, as `PUT /client-control/devices/{id}/state` takes it.
    #[serde(default)]
    phone_state: Option<Value>,
}

/// The words are the user's own, and a tap is theirs: no agent says or taps for them.
fn of_the_user(principal: &Principal, headers: &HeaderMap) -> Answer<()> {
    if principal.is_agent_request(headers) || crate::coordination::from_a_peer(headers) {
        let why = json!({"error": "only the user's own app can do this"});
        return Err(Error(StatusCode::FORBIDDEN, why));
    }
    Ok(())
}

async fn actions_of(app: &App, id: &str) -> Answer<Vec<Action>> {
    let id = id.to_owned();
    let actions = store::access(app, move |_, db| book::actions(db, &id)).await?;
    let mut settled = Vec::with_capacity(actions.len());
    for mut action in actions {
        if action.status == Status::Queued
            && let Some(command) = action.receipt["command_id"].as_str()
            && let Ok(command) = crate::client_control::became(app, command).await
        {
            let done = act::answered(&command, action.undo.clone());
            if done.status != Status::Queued {
                action = changed(app, action, done).await?;
            }
        }
        settled.push(action);
    }
    Ok(settled)
}

async fn timeline(State(app): State<App>, Path(id): Path<String>) -> Answer<Json<Value>> {
    told(&app, id).await.map(Json)
}

async fn told(app: &App, id: String) -> Answer<Value> {
    let key = id.clone();
    let (live, segments) = store::access(app, move |_, db| {
        Ok((book::live(db, &key)?, book::segments(db, &key)?))
    })
    .await?;
    let actions = actions_of(app, &id).await?;
    Ok(json!({
        "id": id, "enabled": live.enabled && live.saved_at_ms.is_none(), "device_id": live.device_id,
        "timeline": book::timeline(&segments, &actions),
    }))
}

async fn switch(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(asked): Json<Switch>,
) -> Answer<Json<Value>> {
    of_the_user(&principal, &headers)?;
    let device = asked
        .device_id
        .or_else(|| principal.device_id().map(str::to_owned))
        .filter(|id| crate::client_control::names_a_device(id))
        .ok_or_else(|| bad("device_id required"))?;
    let key = id.clone();
    store::access(&app, move |_, db| {
        book::switch(db, &key, asked.enabled, &device)
    })
    .await?;
    told(&app, id).await.map(Json)
}

async fn pause(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(said): Json<Pause>,
) -> Answer<Json<Value>> {
    of_the_user(&principal, &headers)?;
    let (key, segments) = (id.clone(), said.segments);
    let moment = judge::Moment {
        unsettled: said.unsettled.trim().to_owned(),
        now: said.context,
    };
    // Together, so that no reading sees words both as settled and as those that were not yet.
    let (live, turn, number) = store::access(&app, move |app, db| {
        let live = book::hear(db, &key, &segments)?;
        let library = app.features.service::<store::Library>();
        let turn = library.ok_or_else(super::missing)?.turns.of(&key)?;
        let number = turn.arrived(moment)?;
        Ok((live, turn, number))
    })
    .await?;
    if let Some(state) = said.phone_state {
        crate::client_control::report(&app, &live.device_id, state)
            .await
            .map_err(|why| bad(why.message()))?;
    }
    // An app that hangs up does not stop what is half done.
    let (host, key) = (app.clone(), id.clone());
    let judged = tokio::spawn(async move { judged(&host, &key, &turn, number).await })
        .await
        .map_err(disk)??;
    let mut answer = json!({
        "id": id, "judged": false, "decided": [], "actions": actions_of(&app, &id).await?,
    });
    match judged {
        Judged::Nothing => {}
        Judged::Decided(ids) => {
            answer["judged"] = json!(true);
            answer["decided"] = json!(ids);
        }
        Judged::Unread(why) => answer["error"] = json!(why),
    }
    Ok(Json(answer))
}

enum Judged {
    /// Nothing new to read, or nobody who wants it read any more.
    Nothing,
    Decided(Vec<String>),
    /// The model did not answer, or was not asked as it is switched off. The words are read with
    /// those of the next pause.
    Unread(String),
}

async fn judged(app: &App, id: &str, turn: &Arc<Turn>, number: u64) -> Answer<Judged> {
    let mut read = turn.read.lock().await;
    if number <= read.pauses {
        // It was read together with a pause that waited before it.
        let failed = read.failed.clone();
        return Ok(failed.map_or(Judged::Nothing, Judged::Unread));
    }
    let (key, waiting) = (id.to_owned(), turn.clone());
    let (live, segments, (pauses, moment)) = store::access(app, move |_, db| {
        let (live, segments) = (book::live(db, &key)?, book::segments(db, &key)?);
        Ok((live, segments, waiting.newest()?))
    })
    .await?;
    read.pauses = pauses;
    read.failed = None;
    let unsettled = !moment.unsettled.is_empty() && moment.unsettled != read.unsettled;
    if !live.enabled || !(unsettled || live.revision != live.judged) {
        return Ok(Judged::Nothing);
    }
    let Some((config, _)) = runtime_config(app, MODULE, JANITOR) else {
        read.failed = Some(OFF.to_owned());
        return Ok(Judged::Unread(OFF.to_owned()));
    };
    let before = actions_of(app, id).await?;
    let phone = phone_of(app, &live.device_id).await?;
    let began = Instant::now();
    let answer = judge::read(app, &config, &live, &phone, (&segments, &before), &moment).await;
    let ran = |outcome: &str, reason: Option<&str>| {
        let took = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
        record(app, MODULE, JANITOR, outcome, None, took, reason);
    };
    let wanted = match answer {
        // Switched off while the model read: nothing it wants is done.
        Ok(_) if runtime_config(app, MODULE, JANITOR).is_none() => {
            ran("skipped", Some("disabled"));
            read.failed = Some(OFF.to_owned());
            return Ok(Judged::Unread(OFF.to_owned()));
        }
        Ok(wanted) => wanted,
        Err(why) => {
            ran("error", Some(&why));
            eprintln!("clarp-host: the Live Agent of {id} did not read a pause: {why}");
            read.failed = Some(why.clone());
            return Ok(Judged::Unread(why));
        }
    };
    let now = app.clock.now_ms();
    let last = segments.last().map(|segment| segment.seq);
    let actions: Vec<Action> = wanted
        .into_iter()
        .map(|wanted| {
            let asks = act::asks(&wanted.what, &wanted.params, &phone)
                .or(wanted.ask_first.then_some("judged"));
            // Words that have not settled have no number yet: the book gives it when they have.
            let segment = wanted
                .segment
                .filter(|seq| segments.iter().any(|segment| segment.seq == *seq))
                .or(last.filter(|_| moment.unsettled.is_empty()));
            Action {
                id: format!("act_{}", crate::ids::hex(16)),
                what: wanted.what,
                params: wanted.params,
                segment,
                because: wanted.because,
                chip: wanted.chip,
                status: if asks.is_some() {
                    Status::Waiting
                } else {
                    Status::Doing
                },
                asks: asks.map(str::to_owned),
                undo: None,
                receipt: Value::Null,
                error: None,
                decided_at_ms: now,
                changed_at_ms: now,
            }
        })
        .collect();
    let (key, kept) = (id.to_owned(), actions.clone());
    let go = store::access(app, move |_, db| {
        book::decided(db, &key, (live.revision, last), &kept)
    })
    .await?;
    if !go {
        ran("skipped", Some("stopped"));
        return Ok(Judged::Nothing);
    }
    ran(
        if actions.is_empty() {
            "unchanged"
        } else {
            "worked"
        },
        None,
    );
    read.unsettled = moment.unsettled;
    let ids = actions.iter().map(|action| action.id.clone()).collect();
    for action in actions {
        if action.status == Status::Doing {
            // As the phone is now: the action before may have changed it.
            let phone = phone_of(app, &live.device_id).await?;
            let done = act::run(app, id, &live.device_id, &action, &phone).await;
            changed(app, action, done).await?;
        }
    }
    announce(app, id);
    Ok(Judged::Decided(ids))
}

async fn phone_of(app: &App, device: &str) -> Answer<Value> {
    crate::client_control::reported(app, device)
        .await
        .map(Option::unwrap_or_default)
        .map_err(|why| disk(why.message()))
}

async fn changed(app: &App, mut action: Action, done: act::Done) -> Answer<Action> {
    action.status = done.status;
    action.undo = done.undo;
    action.receipt = done.receipt;
    action.error = done.error;
    keep(app, action).await
}

async fn keep(app: &App, mut action: Action) -> Answer<Action> {
    action.changed_at_ms = app.clock.now_ms();
    store::access(app, move |_, db| book::keep(db, &action).map(|()| action)).await
}

/// Tells the apps to read the timeline again. It holds no words.
fn announce(app: &App, id: &str) {
    let event = json!({"type": "recording.live_agent", "id": id, "recording_id": id});
    app.hub.publish(event, app.clock.now_ms());
}

/// The user's tap on an action: `confirm` or `dismiss` one that waits, `undo` one that was done.
/// A tap that comes twice does its thing once.
async fn answer(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Path((id, action, tap)): Path<(String, String, String)>,
) -> Answer<Json<Value>> {
    of_the_user(&principal, &headers)?;
    // What the tap is for, what it makes of it, and what it is where the tap came before.
    let (from, to, tapped_before): (_, _, &[Status]) = match tap.as_str() {
        "confirm" => (
            Status::Waiting,
            Status::Doing,
            &[Status::Doing, Status::Applied, Status::Queued],
        ),
        "dismiss" => (Status::Waiting, Status::Dismissed, &[Status::Dismissed]),
        "undo" => (
            Status::Applied,
            Status::Undoing,
            &[Status::Undoing, Status::Undone],
        ),
        _ => return Err(bad("expected confirm, dismiss or undo")),
    };
    // A command that was queued may be done by now.
    actions_of(&app, &id).await?;
    let now = app.clock.now_ms();
    let key = id.clone();
    let (live, taken, action) = store::access(&app, move |_, db| {
        let live = book::live(db, &key)?;
        let mut action = book::action(db, &key, &action)?;
        if tapped_before.contains(&action.status) {
            return Ok((live, false, action));
        }
        if action.status != from {
            return Err(conflict(
                json!({"error": "this action is past that", "action": action}),
            ));
        }
        if to == Status::Undoing && action.undo.is_none() {
            return Err(conflict(
                json!({"error": "this action has no way back", "action": action}),
            ));
        }
        action.status = to;
        action.changed_at_ms = now;
        book::keep(db, &action)?;
        Ok((live, true, action))
    })
    .await?;
    if !taken {
        return Ok(Json(json!(action)));
    }
    let done = tokio::spawn(async move { tapped(&app, &id, &live.device_id, action).await });
    done.await.map_err(disk)?.map(|action| Json(json!(action)))
}

async fn tapped(app: &App, id: &str, device: &str, mut action: Action) -> Answer<Action> {
    let action = match (action.status, action.undo.clone()) {
        (Status::Doing, _) => {
            let phone = phone_of(app, device).await?;
            let done = act::run(app, id, device, &action, &phone).await;
            changed(app, action, done).await?
        }
        (Status::Undoing, Some(undo)) => match act::undo(app, device, &undo).await {
            Ok(()) => {
                action.status = Status::Undone;
                action.error = None;
                keep(app, action).await?
            }
            Err(why) => {
                action.status = Status::Applied;
                action.error = Some(why.clone());
                let action = keep(app, action).await?;
                announce(app, id);
                return Err(conflict(json!({"error": why, "action": action})));
            }
        },
        _ => action,
    };
    announce(app, id);
    Ok(action)
}
