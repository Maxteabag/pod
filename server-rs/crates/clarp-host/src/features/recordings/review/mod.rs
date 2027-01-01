//! Saved recordings have a durable review, separate from playback and editable notes.
//! Only one worker owns inference and delivery. HTTP decisions transact against the same
//! library, so a response can be lost without repeating a handoff.
use super::*;
use crate::edge::Principal;
use crate::features::package_control;
use http::HeaderMap;
use rusqlite::{Connection, OptionalExtension, params};
use std::time::Duration;

pub(in crate::features) mod model;
pub(super) mod worker;

pub(in crate::features) const NAME: &str = "after_recording";

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
enum Handoff {
    AlwaysAsk,
    #[default]
    SendClear,
}

#[derive(Default, Serialize, Deserialize)]
struct Settings {
    // None is an unanswered upgrade question. Only future saves are eligible.
    enabled: Option<bool>,
    handoff: Handoff,
    backend: String,
}

impl Settings {
    fn response(&self) -> Json<Value> {
        let mut body = json!(self);
        if self.enabled.is_none() {
            let handoff = match self.handoff {
                Handoff::SendClear => {
                    "Pod sends clear requests to your agents automatically. It asks first if a request is unclear or someone else may have spoken."
                }
                Handoff::AlwaysAsk => "Pod asks before sending any request to your agents.",
            };
            body["upgrade_question"] = json!(format!(
                "Review new recordings? Pod uses your speech service and Deep model to save the original and corrected text. {handoff} Contacting other people always needs your approval. Existing recordings stay as they are."
            ));
        }
        Json(body)
    }
}

pub(super) fn install(db: &Connection) -> Answer<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS review_settings (
        singleton INTEGER PRIMARY KEY CHECK(singleton=1), body TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS recording_reviews (
        id TEXT PRIMARY KEY, due INTEGER, body TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS review_due ON recording_reviews(due) WHERE due IS NOT NULL;",
    )?;
    let legacy: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM recordings WHERE kind='recording')",
        [],
        |r| r.get(0),
    )?;
    let settings = Settings {
        enabled: (!legacy).then_some(true),
        ..Default::default()
    };
    db.execute(
        "INSERT OR IGNORE INTO review_settings VALUES(1,?)",
        [json!(settings).to_string()],
    )?;
    Ok(())
}

fn settings(db: &Connection) -> Answer<Settings> {
    let body: String = db.query_row(
        "SELECT body FROM review_settings WHERE singleton=1",
        [],
        |r| r.get(0),
    )?;
    serde_json::from_str(&body).map_err(disk)
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Delivery {
    Ask,
    Pending,
    Sent,
    Dismissed,
    Held,
}

#[derive(Serialize, Deserialize)]
struct Request {
    id: String,
    agent_id: String,
    conversation_id: String,
    session: String,
    text: String,
    status: Delivery,
    confirmed: bool,
    external: bool,
    sent_at_ms: Option<i64>,
}

#[derive(Serialize, Deserialize, Default)]
struct Review {
    id: String,
    live_session: Option<String>,
    status: String,
    attempts: u32,
    error: Option<String>,
    retry_at_ms: Option<i64>,
    engine: Option<String>,
    raw: Option<String>,
    speakers: String,
    #[serde(default)]
    speaker_segments: Vec<(usize, String)>,
    mended: Option<String>,
    prompt_revision: Option<String>,
    requests: Vec<Request>,
}

fn load(db: &Connection, id: &str) -> Answer<Option<Review>> {
    let body: Option<String> = db
        .query_row("SELECT body FROM recording_reviews WHERE id=?", [id], |r| {
            r.get(0)
        })
        .optional()?;
    body.map(|s| serde_json::from_str(&s).map_err(disk))
        .transpose()
}

fn save(db: &Connection, job: &Review) -> Answer<()> {
    let due = if job.requests.iter().any(|r| r.status == Delivery::Pending) {
        Some(0)
    } else if job.mended.is_none() {
        Some(job.retry_at_ms.unwrap_or(0))
    } else {
        None
    };
    db.execute(
        "UPDATE recording_reviews SET due=?,body=? WHERE id=?",
        params![due, serde_json::to_string(job).map_err(disk)?, job.id],
    )?;
    Ok(())
}

pub(super) fn enqueue(app: &App, db: &Connection, r: &Recording, allowed: bool) -> Answer<()> {
    if !allowed
        || r.kind != calls::Kind::Recording
        || r.call.is_some()
        || settings(db)?.enabled != Some(true)
        || package_control::runtime_config(app, "recordings", NAME).is_none()
    {
        return Ok(());
    }
    let live_session = db
        .query_row(
            "SELECT l.session_id FROM live_agent l
        JOIN recording_sessions s ON s.id=l.session_id JOIN recordings r
        ON r.id=s.id OR r.client_id=s.client_id WHERE r.id=?",
            [&r.id],
            |row| row.get(0),
        )
        .optional()?;
    let job = Review {
        id: r.id.clone(),
        live_session,
        status: "queued".into(),
        ..Default::default()
    };
    db.execute(
        "INSERT INTO recording_reviews VALUES(?,0,?)",
        params![r.id, json!(job).to_string()],
    )?;
    Ok(())
}

pub(crate) async fn speech_changed(app: &App) {
    if app.features.service::<store::Library>().is_none() {
        return;
    }
    if let Err(why)=store::access(app,|_,db|{
        db.execute("UPDATE recording_reviews SET due=0 WHERE due>0 AND json_extract(body,'$.status')='waiting_transcription'",[])?;
        Ok(())
    }).await{eprintln!("recording review wake failed: {}",why.message())}
    wake(app);
}

pub(in crate::features) fn wake(app: &App) {
    if let Some(library) = app.features.service::<store::Library>() {
        library.review.notify_one();
    }
}

fn changed(app: &App, id: &str) {
    app.hub.publish(
        json!({"type":"recording.review_updated","recording_id":id,"id":id}),
        app.clock.now_ms(),
    );
    wake(app);
}

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route(
            "/recordings/review-settings",
            get(preferences).patch(configure),
        )
        .route("/recordings/{id}/review", get(detail))
        .route("/recordings/{id}/review/retry", post(retry))
        .route(
            "/recordings/{id}/review/requests/{request}/{decision}",
            post(answer),
        )
}

fn owner(app: &App, who: &Principal, headers: &HeaderMap) -> bool {
    who.connector_owner(app)
        && !who.is_agent_request(headers)
        && !crate::coordination::from_a_peer(headers)
}
fn require(app: &App, who: &Principal, headers: &HeaderMap) -> Answer<()> {
    if owner(app, who, headers) {
        Ok(())
    } else {
        Err(Error(
            StatusCode::FORBIDDEN,
            json!({"error":"owner_required"}),
        ))
    }
}

async fn preferences(
    State(app): State<App>,
    Extension(who): Extension<Principal>,
    headers: HeaderMap,
) -> Answer<Json<Value>> {
    require(&app, &who, &headers)?;
    store::access(&app, |_, db| Ok(settings(db)?.response())).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Patch {
    enabled: Option<bool>,
    handoff: Option<Handoff>,
    backend: Option<String>,
}

async fn configure(
    State(app): State<App>,
    Extension(who): Extension<Principal>,
    headers: HeaderMap,
    Json(patch): Json<Patch>,
) -> Answer<Json<Value>> {
    require(&app, &who, &headers)?;
    let result = store::access(&app, move |app, db| {
        let mut current = settings(db)?;
        if let Some(enabled) = patch.enabled {
            current.enabled = Some(enabled);
        }
        if let Some(mode) = patch.handoff {
            current.handoff = mode;
        }
        if let Some(tool) = patch.backend {
            if !tool.is_empty() && !crate::proactive::PROVIDERS.contains(&tool.as_str()) {
                return Err(bad("unsupported Deep tool"));
            }
            let (_, policy) =
                package_control::runtime_config(app, "recordings", NAME).ok_or_else(missing)?;
            if policy.locked_fields.contains("backend") || policy.locked_fields.contains("model") {
                return Err(conflict(json!({"error":"locked"})));
            }
            current.backend = tool;
        }
        db.execute(
            "UPDATE review_settings SET body=? WHERE singleton=1",
            [json!(current).to_string()],
        )?;
        Ok(current.response())
    })
    .await?;
    wake(&app);
    Ok(result)
}

async fn detail(
    State(app): State<App>,
    Extension(out): Extension<LeftOut>,
    Path(id): Path<String>,
) -> Answer<Json<Value>> {
    store::access(&app, move |_, db| {
        store::readable(db, &id, &out)?;
        Ok(Json(load(db, &id)?.map_or_else(
            || json!({"id":id,"status":"audio_only"}),
            |job| json!(job),
        )))
    })
    .await
}

async fn retry(
    State(app): State<App>,
    Extension(who): Extension<Principal>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Answer<Json<Value>> {
    require(&app, &who, &headers)?;
    store::access(&app, move |app, db| {
        let mut job = load(db, &id)?.ok_or_else(missing)?;
        if job.retry_at_ms.take().is_none() {
            return Err(conflict(json!({"error":"not_waiting"})));
        }
        job.status = "queued".into();
        save(db, &job)?;
        changed(app, &id);
        Ok(Json(json!(job)))
    })
    .await
}

async fn answer(
    State(app): State<App>,
    Extension(who): Extension<Principal>,
    headers: HeaderMap,
    Path((id, key, decision)): Path<(String, String, String)>,
) -> Answer<Json<Value>> {
    require(&app, &who, &headers)?;
    store::access(&app, move |app, db| {
        let mut job = load(db, &id)?.ok_or_else(missing)?;
        let row = job
            .requests
            .iter_mut()
            .find(|r| r.id == key)
            .ok_or_else(missing)?;
        if row.status != Delivery::Ask {
            return Err(conflict(json!({"error":"already_decided"})));
        }
        row.status = match decision.as_str() {
            "confirm" => {
                row.confirmed = true;
                Delivery::Pending
            }
            "dismiss" => Delivery::Dismissed,
            _ => return Err(bad("unknown decision")),
        };
        save(db, &job)?;
        changed(app, &id);
        Ok(Json(json!(job)))
    })
    .await
}

/// The control writes through the same review settings endpoint as the library.
pub(in crate::features) async fn describe_options(
    app: &App,
    row: &mut Value,
) -> Result<(), crate::edge::ApiError> {
    let descriptors = json!([{"key":"handoff","label":"Requests","description":"When to ask before sending a recorded request to an agent.","type":"choice","default":"send_clear","choices":[{"value":"always_ask","label":"Always ask"},{"value":"send_clear","label":"Send clear requests"}]}]);
    let values = store::access(app, |_, db| Ok(json!(settings(db)?)))
        .await
        .map_err(|e| crate::edge::ApiError::new(e.0, "recording_settings_unavailable"))?;
    row["options"] = json!(crate::features::plugins::options::present(
        descriptors.as_array().map_or(&[], Vec::as_slice),
        &values
    ));
    row["options_route"] = json!("/recordings/review-settings");
    Ok(())
}
