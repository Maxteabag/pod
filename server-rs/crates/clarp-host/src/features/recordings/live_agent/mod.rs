//! The Live Agent of a recording (feature `stream_of_thought`): the user thinks aloud, and what
//! they ask for in passing is done while the recording goes on.
//!
//! The app sends the words while they are said: those that settled, which are kept with the
//! recording, and those that may still change, which are not. A fast model listens to all of them
//! and wakes a careful one where something may be asked for ([`judge`]). That one reads the whole
//! stream with what is on the phone and what can be done. What it wants is done unchanged
//! ([`act`]), within the limits that are the Host's, and kept in the recording's timeline
//! ([`book`]), with what each model made of the words it was asked about. Whether words ask for
//! anything, and are finished enough to act on, is the models' to say.
//!
//! One reading runs for a recording at a time ([`turns`]). Words that arrive meanwhile are in the
//! next, or already in what the careful model is shown. The careful model is begun when Live Agent
//! is switched on for a recording, and kept until the recording is saved or falls silent.
mod act;
pub(super) mod book;
mod judge;
pub(super) mod turns;

use super::{Answer, Error, bad, conflict, disk, store};
use crate::edge::{App, Principal};
use crate::features::package_control::{record, runtime_config};
use crate::voice::barge_in_arbiter::ArbiterRuntime;
use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use book::{Action, Check, Live, Outcome, Segment, Stage, Status};
use clarp_protocol::module_policy::JanitorConfig;
use http::{HeaderMap, StatusCode};
use judge::{Conversation, Moment};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};
use turns::{Read, Turn};

pub(super) const CAPABILITY: &str = "stream_of_thought";
/// Its settings are those of two janitors of the module: `/modules/recordings/janitors/live_agent`
/// for the model that acts and `live_listener` for the one that listens.
pub(super) const SETTINGS_CAPABILITY: &str = "stream_of_thought_settings";
/// `checks` and `unsettled` beside the timeline: what the Live Agent hears, and why it acts or not.
pub(super) const INSPECTOR_CAPABILITY: &str = "live_agent_inspector";
const MODULE: &str = "recordings";
pub(in crate::features) const JANITOR: &str = "live_agent";
/// Switched off, the model that acts reads every word itself.
pub(in crate::features) const LISTENER: &str = "live_listener";
/// How long a conversation with the model that acts is kept while nothing is said, and how soon
/// after one was begun another may be.
const KEPT_FOR: Duration = Duration::from_secs(600);
const BEGUN_AGAIN_AFTER: Duration = Duration::from_secs(60);
const OFF: &str = "the Live Agent is switched off in the settings of the Recordings module";
const STOPPED: &str = "the Live Agent was switched off for this recording while it read";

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
    let (live, segments, checks, unsettled) = store::access(app, move |app, db| {
        let (live, segments) = (book::live(db, &key)?, book::segments(db, &key)?);
        let library = app.features.service::<store::Library>();
        let unsettled = library.ok_or_else(super::missing)?.turns.unsettled(&key)?;
        Ok((live, segments, book::checks(db, &key)?, unsettled))
    })
    .await?;
    let actions = actions_of(app, &id).await?;
    let enabled = live.enabled && live.saved_at_ms.is_none();
    Ok(json!({
        "id": id, "enabled": enabled, "device_id": live.device_id,
        "timeline": book::timeline(&segments, &actions),
        "unsettled": if enabled { unsettled } else { String::new() },
        "checks": checks,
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
    let library = app.features.service::<store::Library>();
    let turn = library.ok_or_else(super::missing)?.turns.of(&id)?;
    if asked.enabled {
        tokio::spawn(converse(app.clone(), id.clone(), turn));
    } else {
        tokio::spawn(async move { turn.read.lock().await.conversation = None });
    }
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
    let moment = Moment {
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
    let actions = actions_of(&app, &id).await?;
    let key = id.clone();
    let checks = store::access(&app, move |_, db| book::checks(db, &key)).await?;
    let mut answer = json!({
        "id": id, "judged": false, "decided": [], "actions": actions, "checks": checks,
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

/// What there is of a recording to read, and the number of the pause that brought the last of it.
struct Heard {
    live: Live,
    segments: Vec<Segment>,
    pauses: u64,
    moment: Moment,
}

impl Heard {
    fn view<'a>(&'a self, phone: &'a Value, actions: &'a [Action]) -> judge::View<'a> {
        judge::View {
            live: &self.live,
            phone,
            segments: &self.segments,
            actions,
            moment: &self.moment,
        }
    }
}

/// Nothing where no pause arrived since the last time.
async fn heard(app: &App, id: &str, turn: &Arc<Turn>) -> Answer<Option<Heard>> {
    let (key, waiting) = (id.to_owned(), turn.clone());
    store::access(app, move |_, db| {
        let (live, segments) = (book::live(db, &key)?, book::segments(db, &key)?);
        Ok(waiting.newest()?.map(|(pauses, moment)| Heard {
            live,
            segments,
            pauses,
            moment,
        }))
    })
    .await
}

/// Keeps in the settings' run log what a reading came to, without its words.
fn ran(app: &App, janitor: &str, began: Instant, outcome: &str, reason: Option<&str>) {
    let took = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
    record(app, MODULE, janitor, outcome, None, took, reason);
}

/// What a model that was asked at `began` made of the words it was shown.
fn checked(
    app: &App,
    stage: Stage,
    began: Instant,
    (segments, moment): (&[Segment], &Moment),
    outcome: Outcome,
    reason: &str,
) -> Check {
    Check {
        id: format!("chk_{}", crate::ids::hex(16)),
        at_ms: app.clock.now_ms(),
        latency_ms: u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX),
        stage,
        outcome,
        reason: book::one_line(reason),
        segment: segments.last().map(|segment| segment.seq),
        excerpt: book::excerpt(segments, &moment.unsettled),
        action_ids: Vec::new(),
    }
}

/// Keeps a check and has the apps read it. What the user asked for is done also where it cannot
/// be kept.
async fn note(app: &App, id: &str, check: Check) {
    let key = id.to_owned();
    match store::access(app, move |_, db| book::note(db, &key, &check)).await {
        Ok(()) => announce(app, id),
        Err(why) => eprintln!(
            "clarp-host: a check of the Live Agent of {id} was not kept: {}",
            why.message()
        ),
    }
}

/// Whether the model that acts is to look at what was heard. The one that listens says so. Where
/// it is switched off, would be the same model, or gives no answer, the other looks for itself.
async fn wakes(
    app: &App,
    id: &str,
    acts: &ArbiterRuntime,
    view: &judge::View<'_>,
    acted: Option<&(Option<u32>, String)>,
) -> bool {
    let Some((config, _)) = runtime_config(app, MODULE, LISTENER) else {
        return true;
    };
    let began = Instant::now();
    let answer = match judge::runtime(app, &config) {
        Ok(listens) if listens == *acts => return true,
        Ok(listens) => judge::wakes(app, (&config, listens), view, acted).await,
        Err(why) => Err(why),
    };
    let (wake, outcome, reason) = match answer {
        Ok(heard) => {
            let (run, outcome) = if heard.wake {
                ("worked", Outcome::Woke)
            } else {
                ("unchanged", Outcome::Quiet)
            };
            ran(app, LISTENER, began, run, None);
            (heard.wake, outcome, heard.reason)
        }
        Err(why) => {
            ran(app, LISTENER, began, "error", Some(&why));
            eprintln!("clarp-host: nobody listened to a pause of {id}, it is read at once: {why}");
            (true, Outcome::Error, why)
        }
    };
    let shown = (view.segments, view.moment);
    let check = checked(app, Stage::Listener, began, shown, outcome, &reason);
    note(app, id, check).await;
    wake
}

/// Begins a conversation with the model that acts, before the first words need it, and ends it
/// when nothing was said for long. Words that come while it reads what it is shown first wait for
/// it: they would wait as long for a model that starts for them.
async fn converse(app: App, id: String, turn: Arc<Turn>) {
    let mut read = turn.read.lock().await;
    let lately = |begun: Instant| begun.elapsed() < BEGUN_AGAIN_AFTER;
    if read.conversation.is_some() || read.begun.is_some_and(lately) {
        return;
    }
    read.begun = Some(Instant::now());
    match begun(&app, &id).await {
        Ok(Some(conversation)) => read.conversation = Some(conversation),
        Ok(None) => return,
        Err(why) => {
            eprintln!("clarp-host: the Live Agent of {id} is asked anew for each pause: {why}");
            return;
        }
    }
    drop(read);
    loop {
        tokio::time::sleep(KEPT_FOR / 10).await;
        let mut read = turn.read.lock().await;
        match &read.conversation {
            Some(open) if open.used.elapsed() < KEPT_FOR => {}
            _ => {
                read.conversation = None;
                return;
            }
        }
    }
}

async fn begun(app: &App, id: &str) -> Result<Option<Conversation>, String> {
    let Some((config, _)) = runtime_config(app, MODULE, JANITOR) else {
        return Ok(None);
    };
    let runtime = judge::runtime(app, &config)?;
    let said = |why: Error| why.1.to_string();
    let key = id.to_owned();
    let live = store::access(app, move |_, db| book::live(db, &key))
        .await
        .map_err(said)?;
    let actions = actions_of(app, id).await.map_err(said)?;
    let phone = phone_of(app, &live.device_id).await.map_err(said)?;
    // No words: what it says to this first message is not acted on.
    let view = judge::View {
        live: &live,
        phone: &phone,
        segments: &[],
        actions: &actions,
        moment: &Moment::default(),
    };
    Conversation::begin(app, (&config, runtime), &view).await
}

/// What the model that acts wants done: asked in its conversation, or by itself where there is
/// none or it gives no answer there.
async fn wanted(
    app: &App,
    id: &str,
    read: &mut Read,
    (config, acts): (&JanitorConfig, ArbiterRuntime),
    view: &judge::View<'_>,
) -> Result<judge::Judgment, String> {
    if let Some(open) = read.conversation.take()
        && open.fits(config, &acts)
    {
        match open.read(app, view).await {
            Ok((judgment, open)) => {
                read.conversation = Some(open);
                return Ok(judgment);
            }
            Err(why) => {
                eprintln!("clarp-host: the conversation of the Live Agent of {id} ended: {why}");
            }
        }
    }
    judge::read(app, (config, acts), view).await
}

async fn judged(app: &App, id: &str, turn: &Arc<Turn>, number: u64) -> Answer<Judged> {
    let mut read = turn.read.lock().await;
    if number <= read.pauses {
        // It was read together with a pause that waited before it.
        let failed = read.failed.clone();
        return Ok(failed.map_or(Judged::Nothing, Judged::Unread));
    }
    let Some(mut said) = heard(app, id, turn).await? else {
        return Ok(Judged::Nothing);
    };
    read.pauses = said.pauses;
    read.failed = None;
    let words = &said.moment.unsettled;
    let unsettled = !words.is_empty() && *words != read.unsettled;
    if !said.live.enabled || !(unsettled || said.live.revision != said.live.judged) {
        return Ok(Judged::Nothing);
    }
    let unread = |read: &mut Read, why: String| {
        read.failed = Some(why.clone());
        Ok(Judged::Unread(why))
    };
    let Some((config, _)) = runtime_config(app, MODULE, JANITOR) else {
        return unread(&mut read, OFF.to_owned());
    };
    let acts = match judge::runtime(app, &config) {
        Ok(acts) => acts,
        Err(why) => return unread(&mut read, why),
    };
    let mut before = actions_of(app, id).await?;
    let mut phone = phone_of(app, &said.live.device_id).await?;
    let view = said.view(&phone, &before);
    let woken = wakes(app, id, &acts, &view, read.acted.as_ref()).await;
    if woken && let Some(later) = heard(app, id, turn).await? {
        // What was said while the other listened is read with it.
        read.pauses = later.pauses;
        said = later;
        before = actions_of(app, id).await?;
        phone = phone_of(app, &said.live.device_id).await?;
    }
    let began = Instant::now();
    let answer = if woken {
        let view = said.view(&phone, &before);
        let wanted = wanted(app, id, &mut read, (&config, acts), &view).await;
        if said.live.saved_at_ms.is_some() {
            read.conversation = None;
        } else if read.conversation.is_none() {
            tokio::spawn(converse(app.clone(), id.to_owned(), turn.clone()));
        }
        wanted
    } else {
        Ok(judge::Judgment::default())
    };
    let checked = |said: &Heard, outcome: Outcome, reason: &str| {
        let shown = (said.segments.as_slice(), &said.moment);
        checked(app, Stage::Handler, began, shown, outcome, reason)
    };
    let ran = |outcome: &str, reason: Option<&str>| {
        if woken {
            ran(app, JANITOR, began, outcome, reason);
        }
    };
    let judge::Judgment { wanted, reason } = match answer {
        // Switched off while the model read: nothing it wants is done.
        Ok(_) if runtime_config(app, MODULE, JANITOR).is_none() => {
            ran("skipped", Some("disabled"));
            if woken {
                note(app, id, checked(&said, Outcome::Skipped, OFF)).await;
            }
            return unread(&mut read, OFF.to_owned());
        }
        Ok(reading) => reading,
        Err(why) => {
            ran("error", Some(&why));
            eprintln!("clarp-host: the Live Agent of {id} did not read a pause: {why}");
            note(app, id, checked(&said, Outcome::Error, &why)).await;
            return unread(&mut read, why);
        }
    };
    let outcome = if wanted.is_empty() {
        Outcome::Waited
    } else {
        Outcome::Acted
    };
    let mut check = checked(&said, outcome, &reason);
    let Heard {
        live,
        segments,
        moment,
        ..
    } = said;
    let now = app.clock.now_ms();
    let last = segments.last().map(|segment| segment.seq);
    let mut actions: Vec<Action> = wanted
        .into_iter()
        .map(|wanted| {
            let asks = act::asks(&wanted.what, &wanted.params, &phone)
                .or_else(|| {
                    act::protected_chat(app, &live.device_id, &wanted.what, &wanted.params, &phone)
                        .then_some(act::CANNOT_BE_UNDONE)
                })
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
        if woken {
            check.outcome = Outcome::Skipped;
            check.reason = STOPPED.to_owned();
            note(app, id, check).await;
        }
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
    let ids: Vec<String> = actions.iter().map(|action| action.id.clone()).collect();
    if woken {
        read.acted = Some((last, moment.unsettled.clone()));
        // Before the actions are done: the phone may take its time.
        check.action_ids.clone_from(&ids);
        note(app, id, check).await;
    }
    read.unsettled = moment.unsettled;
    // Whether an agent answers aloud is settled when it is written to: asked for in one breath,
    // the phone's sound is changed first, in whichever order the two were named.
    actions.sort_by_key(|action| !act::mutes_or_unmutes(&action.what, &action.params));
    for action in actions {
        if action.status == Status::Doing {
            // As the phone is now: the action before may have changed it.
            let current = phone_of(app, &live.device_id).await?;
            let done = if act::draft_edit(&action.what)
                && current["ui"]["active_chat"] != phone["ui"]["active_chat"]
            {
                act::Done::failed("the active chat changed")
            } else if act::asks(&action.what, &action.params, &current).is_some() {
                // The previous values needed for undo may no longer be available.
                act::Done::failed("the phone state changed")
            } else {
                act::run(app, id, &live.device_id, &action, &current).await
            };
            changed(app, action, done).await?;
        }
    }
    if !ids.is_empty() {
        announce(app, id);
    }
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
