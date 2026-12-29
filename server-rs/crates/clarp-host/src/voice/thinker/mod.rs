//! Private, call-scoped research. Only final dispatch can claim an utterance.
//! Neither a reader nor its children can submit messages to a chat.
mod runner;
mod tools;

use crate::edge::{ApiError, App, Principal};
use crate::fleet::AgentRecord;
use crate::live_agent::{Brief, Stream, inspector::Segment};
use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    routing::{get, post},
};
use http::{HeaderMap, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::watch;

const IDLE: Duration = Duration::from_secs(600);
type Answer = Result<Json<Value>, ApiError>;

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/fluid-call-thinker/sessions", post(open))
        .route("/fluid-call-thinker/sessions/{id}/partials", post(partial))
        .route("/fluid-call-thinker/sessions/{id}", get(inspect))
        .route("/fluid-call-thinker/sessions/{id}/end", post(end))
}

#[derive(Default)]
pub(crate) struct Calls(Mutex<HashMap<String, Arc<Call>>>);

struct Call {
    agent: AgentRecord,
    owner: Principal,
    epoch: String,
    state: Mutex<StateOfCall>,
    stop: watch::Sender<bool>,
}

struct StateOfCall {
    touched: Instant,
    current: Option<String>,
    words: HashMap<String, Utterance>,
}

#[derive(Default)]
struct Utterance {
    stream: Stream<()>,
    segments: BTreeMap<u32, Segment>,
    brief: Brief,
    sha: Option<String>,
    active: bool,
    claimed: Option<(String, String)>,
}

impl Utterance {
    fn snapshot(&self) -> Value {
        let mut v = self.brief.snapshot(self.stream.revision);
        v["commit"] = json!(self.sha);
        v
    }

    fn inspector(&self) -> Value {
        let mut v = self.snapshot();
        v["checks"] = Value::Array(
            self.brief
                .checks
                .iter()
                .map(|(revision, check)| {
                    let mut value = json!(check);
                    value["revision"] = json!(revision);
                    value
                })
                .collect(),
        );
        v["receipts"] = json!(self.brief.receipts);
        v["unsettled"] = json!(self.stream.unsettled);
        v["segments"] = json!(self.segments.values().collect::<Vec<_>>());
        v["active"] = json!(self.active);
        v["claimed"] = json!(self.claimed.is_some());
        v
    }
}

fn missing() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "no live thinker")
}
fn conflict() -> ApiError {
    ApiError::new(StatusCode::CONFLICT, "stale or committed utterance")
}

fn allowed(app: &App, owner: &Principal, headers: &HeaderMap) -> Result<(), ApiError> {
    if owner.connector_owner(app)
        && !owner.is_agent_request(headers)
        && !crate::coordination::from_a_peer(headers)
    {
        Ok(())
    } else {
        Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "owner device required",
        ))
    }
}

fn available(app: &App, owner: &Principal, agent: &AgentRecord) -> bool {
    let policy = crate::config::EffectiveGateway::for_app(app);
    agent.backend == "claude"
        && agent.speaks_to_cloud()
        && agent.binding().is_ok_and(|b| b.is_none())
        && agent.archived_at_ms.is_none()
        && agent.deleted_at_ms.is_none()
        && !app.org_mcp_active()
        && !policy.profiles_only()
        && policy.selection(&agent.backend, &agent.model).is_ok()
        && owner.connector_owner(app)
        && app
            .lockdown
            .blocked_for_session_for_caller(app.clock.now_ms(), &agent.session, owner.device_id())
            .is_none()
}

impl Call {
    fn valid(&self, app: &App) -> bool {
        !*self.stop.borrow()
            && app.member(&self.agent.session).is_some_and(|m| {
                let a = &m.record;
                a.agent_id == self.agent.agent_id
                    && a.conversation_id == self.agent.conversation_id
                    && a.cwd == self.agent.cwd
                    && a.model == self.agent.model
                    && a.effort == self.agent.effort
                    && available(app, &self.owner, a)
            })
    }
}

impl Calls {
    fn find(
        &self,
        app: &App,
        id: &str,
        owner: &Principal,
        headers: &HeaderMap,
    ) -> Result<Arc<Call>, ApiError> {
        allowed(app, owner, headers)?;
        let call = self
            .0
            .lock()
            .map_err(|_| missing())?
            .get(id)
            .cloned()
            .ok_or_else(missing)?;
        if call.owner != *owner || !call.valid(app) {
            return Err(missing());
        }
        Ok(call)
    }

    // Never queue the speaker behind inspection, a model, or a tool.
    pub(super) fn claim(
        &self,
        app: &App,
        id: &str,
        nonce: &str,
        agent: &AgentRecord,
        device: Option<&str>,
        message: &str,
    ) -> Option<String> {
        let call = self.0.try_lock().ok()?.get(id)?.clone();
        if call.owner.device_id() != device
            || call.agent.agent_id != agent.agent_id
            || call.agent.conversation_id != agent.conversation_id
            || !call.valid(app)
        {
            return None;
        }
        let mut state = call.state.try_lock().ok()?;
        if state.touched.elapsed() >= IDLE || *call.stop.borrow() {
            return None;
        }
        if state.current.as_deref() != Some(nonce) {
            return None;
        }
        // A short utterance may commit before the first partial.
        let u = state.words.entry(nonce.to_owned()).or_default();
        if u.stream.revision == 0 {
            u.claimed
                .get_or_insert_with(|| (message.to_owned(), String::new()));
            return None;
        }
        if let Some((bound, brief)) = &u.claimed {
            return (bound == message).then(|| brief.clone());
        }
        // Escape provider reminder delimiters in untrusted source text.
        let brief = u.snapshot().to_string().replace("---", r"\u002d--");
        u.claimed = Some((message.to_owned(), brief.clone()));
        Some(brief)
    }
}

#[derive(Deserialize)]
struct Start {
    session: String,
    call_epoch: String,
    utterance_nonce: Option<String>,
}

async fn open(
    State(app): State<App>,
    Extension(owner): Extension<Principal>,
    headers: HeaderMap,
    Json(start): Json<Start>,
) -> Answer {
    allowed(&app, &owner, &headers)?;
    if start.call_epoch.is_empty() || start.utterance_nonce.as_deref() == Some("") {
        return Err(conflict());
    }
    let member = app.member(&start.session).ok_or_else(missing)?;
    if !available(&app, &owner, &member.record) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "requires a personal Claude subscription agent with permission to read this session",
        ));
    }
    let id = crate::ids::hex(16);
    let call = Arc::new(Call {
        agent: member.record.clone(),
        owner,
        epoch: start.call_epoch,
        state: Mutex::new(StateOfCall {
            touched: Instant::now(),
            current: start.utterance_nonce,
            words: HashMap::new(),
        }),
        stop: watch::channel(false).0,
    });
    {
        let mut calls = app.mouth.thinkers.0.lock().map_err(|_| missing())?;
        for (key, prior) in calls.iter() {
            if prior.owner == call.owner
                && prior.agent.agent_id == call.agent.agent_id
                && prior.epoch == call.epoch
                && prior.valid(&app)
            {
                return Ok(Json(json!({"id":key})));
            }
        }
        calls.retain(|_, prior| {
            let replace = prior.owner == call.owner && prior.agent.agent_id == call.agent.agent_id;
            if replace {
                prior.stop.send_replace(true);
            }
            !replace
        });
        calls.insert(id.clone(), call.clone());
    }
    let key = id.clone();
    tokio::spawn(async move {
        let mut stopped = call.stop.subscribe();
        loop {
            let Some(left) = call
                .state
                .lock()
                .ok()
                .and_then(|s| IDLE.checked_sub(s.touched.elapsed()))
            else {
                break;
            };
            if *stopped.borrow() {
                return;
            }
            tokio::select! { _=stopped.changed()=>return, _=tokio::time::sleep(left)=>{} }
        }
        call.stop.send_replace(true);
        if let Ok(mut calls) = app.mouth.thinkers.0.lock() {
            calls.remove(&key);
        }
    });
    Ok(Json(json!({"id":id})))
}

#[derive(Deserialize)]
struct Partial {
    utterance_nonce: String,
    revision: u64,
    #[serde(default, alias = "interim")]
    unsettled: String,
    #[serde(default)]
    segments: Vec<Segment>,
}

async fn partial(
    State(app): State<App>,
    Extension(owner): Extension<Principal>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<Partial>,
) -> Answer {
    let call = app.mouth.thinkers.find(&app, &id, &owner, &headers)?;
    let nonce = input.utterance_nonce;
    if nonce.is_empty() || input.revision == 0 {
        return Err(conflict());
    }
    let launch = {
        let mut state = call.state.lock().map_err(|_| missing())?;
        if let Some(last) = &state.current
            && last != &nonce
            && (state.words.contains_key(&nonce)
                || state.words.get(last).is_none_or(|u| u.claimed.is_none()))
        {
            return Err(conflict());
        }
        state.current = Some(nonce.clone());
        state.touched = Instant::now();
        let u = state.words.entry(nonce.clone()).or_default();
        if u.claimed.is_some() || !u.stream.offer(input.revision, &input.unsettled, ()) {
            return Err(conflict());
        }
        for segment in input.segments {
            u.segments.insert(segment.seq, segment);
        }
        !std::mem::replace(&mut u.active, true)
    };
    if launch {
        tokio::spawn(runner::drive(app, call, nonce));
    }
    Ok(Json(json!({"revision":input.revision})))
}

async fn inspect(
    State(app): State<App>,
    Extension(owner): Extension<Principal>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Answer {
    let call = app.mouth.thinkers.find(&app, &id, &owner, &headers)?;
    let state = call.state.lock().map_err(|_| missing())?;
    let mut out = state
        .current
        .as_ref()
        .and_then(|n| state.words.get(n))
        .map_or_else(|| Utterance::default().inspector(), Utterance::inspector);
    out["id"] = json!(id);
    out["call_epoch"] = json!(call.epoch);
    out["utterance_nonce"] = json!(state.current);
    out["previous"] = Value::Object(
        state
            .words
            .iter()
            .filter(|(k, _)| Some(*k) != state.current.as_ref())
            .map(|(k, u)| (k.clone(), u.inspector()))
            .collect(),
    );
    Ok(Json(out))
}

async fn end(
    State(app): State<App>,
    Extension(owner): Extension<Principal>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Answer {
    allowed(&app, &owner, &headers)?;
    let mut calls = app.mouth.thinkers.0.lock().map_err(|_| missing())?;
    let call = calls
        .get(&id)
        .filter(|c| c.owner == owner)
        .ok_or_else(missing)?;
    call.stop.send_replace(true);
    calls.remove(&id);
    Ok(Json(json!({"ended":true})))
}
