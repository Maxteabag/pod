//! Saved recordings have a durable review, separate from playback and editable notes.
//! Only one worker owns inference and delivery. HTTP decisions transact against the same
//! library, so a response can be lost without repeating a handoff.
use super::*;
use crate::edge::Principal;
use crate::features::package_control;
use clarp_kernel::heard::language_set::UNSUPPORTED;
use http::HeaderMap;
use rusqlite::{Connection, OptionalExtension, params};
use std::time::Duration;

mod backup;
pub(super) mod cards;
mod model;
mod pieces;
pub(super) mod worker;

use crate::features::janitor_defaults;
use clarp_kernel::janitors;
pub(super) const NAME: &str = "recording-review";
pub(super) fn identity() -> &'static str {
    janitors::own_id(NAME).unwrap_or_default()
}
fn janitor(app: &App) -> Option<std::sync::Arc<crate::fleet::Member>> {
    app.fleet
        .directory()
        .janitor(identity())
        .filter(|m| {
            m.record.agent_id == identity()
                && m.record.archived_at_ms.is_none()
                && !m.record.kept_apart()
                && m.record.org_id.is_none()
        })
        .cloned()
}
pub(super) async fn new_library(app: &App) -> bool {
    store::access(app, |_, db| Ok(!upgrade_pending(db)?))
        .await
        .unwrap_or(false)
}
fn upgrade_pending(db: &Connection) -> Answer<bool> {
    Ok(db.query_row(
        "SELECT pending FROM recording_review_upgrade WHERE singleton=1",
        [],
        |r| r.get(0),
    )?)
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
enum Handoff {
    AlwaysAsk,
    #[default]
    SendClear,
}

#[derive(PartialEq, Eq)]
struct Settings {
    enabled: bool,
    revision: u64,
    handoff: Handoff,
    own: janitor_defaults::JanitorDefaults,
    runtime: janitor_defaults::JanitorDefaults,
    prompt: String,
}

impl Settings {
    async fn reader(&self, app: &App) -> Result<janitor_defaults::JanitorDefaults, &'static str> {
        janitor_defaults::for_job(
            app,
            janitor_defaults::Job::Reader,
            janitor_defaults::Tier::Deep,
            &self.own.backend,
            &self.own.model,
            &self.own.effort,
        )
        .await
        .map_err(|_| "no_reader")
    }

    /// A pinned reader may use a custom account. Only diagnose its local
    /// login after the read itself failed. Never redirect a pinned job.
    async fn missing_login(&self, app: &App) -> Option<&'static str> {
        use crate::logins::sign_in::{Unavailable, ready};
        let selected = self.reader(app).await;
        let tool = selected.as_ref().unwrap_or(&self.runtime).backend.as_str();
        if !matches!(ready(app, tool, false).await, Err(Unavailable::SignedOut)) {
            return None;
        }
        match tool {
            "claude" => Some("Claude"),
            "codex" => Some("Codex"),
            "agy-acp" => Some("Antigravity"),
            _ => None,
        }
    }
}

fn settings(app: &App) -> Option<Settings> {
    if !app.features.has(Module::Janitors.key()) {
        return None;
    }
    let config = app.janitors.builtin_config(NAME)?;
    let member = janitor(app)?;
    let policy = package_control::policy(app, "recordings").ok()?;
    if !package_control::module_allowed(app, "recordings")
        || !policy.permits_tier(clarp_protocol::module_policy::Tier::Global)
    {
        return None;
    }
    let options = janitors::option_values(NAME, Some(&Value::Object(config.options))).ok()?;
    let own = janitor_defaults::own_choice_of(app, NAME);
    let runtime = janitor_defaults::resolve(
        app,
        janitor_defaults::Tier::Deep,
        &own.backend,
        &own.model,
        &own.effort,
    );
    let enabled = config.enabled && member.agent.view().status.moved.is_none();
    Some(Settings {
        enabled,
        revision: config.revision,
        runtime,
        own,
        handoff: serde_json::from_value(options.get("handoff")?.clone()).ok()?,
        prompt: options.get("instructions")?.as_str()?.to_owned(),
    })
}

pub(super) fn install(db: &Connection) -> Answer<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS recording_review_upgrade (
        singleton INTEGER PRIMARY KEY CHECK(singleton=1), pending INTEGER NOT NULL);
        INSERT OR IGNORE INTO recording_review_upgrade VALUES(1,EXISTS(SELECT 1 FROM recordings WHERE kind='recording'));
        CREATE TABLE IF NOT EXISTS recording_reviews (
        id TEXT PRIMARY KEY, due INTEGER, body TEXT NOT NULL);
        CREATE INDEX IF NOT EXISTS review_due ON recording_reviews(due) WHERE due IS NOT NULL;
        CREATE TABLE IF NOT EXISTS recording_request_ledger (
            recording_id TEXT NOT NULL,request_id TEXT NOT NULL,agent_id TEXT NOT NULL,
            status TEXT NOT NULL,sent_at_ms INTEGER,PRIMARY KEY(recording_id,request_id));
        UPDATE recording_reviews SET due=0 WHERE json_extract(body,'$.status')='transcription_interrupted'
          AND json_extract(body,'$.raw') IS NULL;
        UPDATE recording_reviews SET due=0 WHERE due IS NULL
          AND json_extract(body,'$.backup.phase')='overdue';")?;
    Ok(())
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Delivery {
    Verify,
    Ask,
    Pending,
    Sent,
    Dismissed,
    Held,
}

/// Side effects of the frozen comparison are replayed after SQLite commits.
#[derive(Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum CardChange {
    #[default]
    None,
    Revise,
    Withdraw,
}

#[derive(Clone, Serialize, Deserialize)]
struct Request {
    #[serde(default)]
    card_change: CardChange,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_answer: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    corrects: Option<String>,
    id: String,
    agent_id: String,
    conversation_id: String,
    session: String,
    text: String,
    #[serde(default)]
    excerpt: String,
    status: Delivery,
    confirmed: bool,
    #[serde(default)]
    owner_certain: bool,
    #[serde(alias = "external")]
    requires_approval: bool,
    sent_at_ms: Option<i64>,
    #[serde(default)]
    decision_id: Option<String>,
    #[serde(default)]
    round: u32,
    #[serde(default)]
    follow_up: Option<String>,
    #[serde(default)]
    delivery_issue: Option<String>,
    #[serde(default)]
    deliver_after: Option<i64>,
}

#[derive(Serialize, Deserialize, Default)]
struct Review {
    #[serde(default)]
    source: Option<pieces::Source>,
    #[serde(default)]
    pieces: Vec<pieces::Piece>,
    #[serde(default)]
    backup: Option<backup::Backup>,
    id: String,
    live_session: Option<String>,
    status: String,
    attempts: u32,
    error: Option<String>,
    retry_at_ms: Option<i64>,
    #[serde(default)]
    verification_deadline_ms: Option<i64>,
    engine: Option<String>,
    raw: Option<String>,
    speakers: String,
    #[serde(default)]
    speaker_segments: Vec<(usize, String)>,
    #[serde(default)]
    timed_segments: Vec<(f64, f64, String)>,
    mended: Option<String>,
    prompt_revision: Option<String>,
    requests: Vec<Request>,
    #[serde(default)]
    announced: bool,
    #[serde(default)]
    waiting_notice: bool,
}

impl Review {
    /// Routing evidence belongs to the janitor's private ledger and conversation.
    fn text_view(&self) -> Value {
        let unheard: Vec<_> = self.pieces.iter().filter_map(pieces::Piece::gap).collect();
        json!({"id":self.id,"status":self.status,"unheard_ms":unheard,"backup":self.backup.as_ref().map(backup::Backup::text_view),"raw":self.raw,"mended":self.mended,
               "speaker_segments":self.speaker_segments,"timed_segments":self.timed_segments,"engine":self.engine,
               "retry_at_ms":self.retry_at_ms,"attempts":self.attempts})
    }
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
    let due = if job.waiting_notice
        || job.requests.iter().any(|r| {
            r.status == Delivery::Pending
                || (r.status == Delivery::Ask
                    && (r.decision_id.is_none() || r.card_change != CardChange::None))
        })
        || (job.mended.is_some() && !job.announced)
    {
        Some(0)
    } else if job.status == UNSUPPORTED {
        None
    } else if job.mended.is_none() || job.needs_recheck() {
        Some(job.retry_at_ms.unwrap_or(0))
    } else {
        None
    };
    let due = due
        .into_iter()
        .chain(job.verification_deadline())
        .chain(
            job.requests
                .iter()
                .filter(|r| r.status == Delivery::Ask && !job.awaiting_primary())
                .filter_map(|r| r.deliver_after),
        )
        .min();
    db.execute(
        "UPDATE recording_reviews SET due=?,body=? WHERE id=?",
        params![due, serde_json::to_string(job).map_err(disk)?, job.id],
    )?;
    Ok(())
}

/// Deletion retains delivery evidence without keeping audio, text, titles
/// or in-progress recognition. The caller commits this with the deletion.
pub(super) fn erase(db: &Connection, id: &str) -> Answer<()> {
    if let Some(job) = load(db, id)? {
        let mut write = db.prepare(
            "INSERT OR IGNORE INTO recording_request_ledger
            (recording_id,request_id,agent_id,status,sent_at_ms) VALUES(?,?,?,?,?)",
        )?;
        // A second hearing can carry forward a provisional request ID. Keep
        // its final state, never the earlier placeholder for the same ID.
        let earlier = job.backup.iter().flat_map(|b| b.requests.iter());
        for row in job.requests.iter().chain(earlier) {
            let status = match row.status {
                Delivery::Sent => "sent",
                Delivery::Dismissed => "dismissed",
                Delivery::Verify | Delivery::Pending | Delivery::Held | Delivery::Ask => {
                    "recording deleted"
                }
            };
            write.execute(params![id, row.id, row.agent_id, status, row.sent_at_ms])?;
        }
    }
    db.execute("DELETE FROM recording_reviews WHERE id=?", [id])?;
    Ok(())
}

pub(super) fn enqueue(app: &App, db: &Connection, r: &Recording, allowed: bool) -> Answer<()> {
    if !allowed
        || r.kind != calls::Kind::Recording
        || r.call.is_some()
        || !settings(app).is_some_and(|s| s.enabled)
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

async fn speech_changed(app: &App) {
    if app.features.service::<store::Library>().is_none() {
        return;
    }
    if let Err(why) = store::access(app, |_, db| {
        // After a permanent refusal with no transcript, only a settings
        // change can make progress. Never reopen an existing owner decision.
        db.execute(
            "UPDATE recording_reviews SET due=0, body=json_set(body,'$.retry_at_ms',NULL) WHERE
            (due>0 AND json_extract(body,'$.status') IN ('waiting_transcription','waiting_primary'))
            OR (json_extract(body,'$.status')=? AND json_extract(body,'$.raw') IS NULL)",
            [UNSUPPORTED],
        )?;
        Ok(())
    })
    .await
    {
        eprintln!("recording review wake failed: {}", why.message())
    }
    wake(app);
}

pub(super) fn wake(app: &App) {
    if let Some(library) = app.features.service::<store::Library>() {
        library.review.notify_one();
    }
}

fn changed(app: &App, job: &Review) {
    app.hub.publish(
        json!({"type":"recording.review_updated","recording_id":job.id,"id":job.id,"status":job.status}),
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
    let prefs = settings(&app).ok_or_else(missing)?;
    let pending = !prefs.enabled
        && prefs.revision == 1
        && store::access(&app, |_, db| upgrade_pending(db)).await?;
    Ok(Json(
        json!({"enabled":(!pending).then_some(prefs.enabled),"handoff":prefs.handoff,
        "revision":prefs.revision}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Patch {
    enabled: bool,
    revision: u64,
}

/// Only the one-time audio-library question. Every subsequent change uses Janitors.
async fn configure(
    State(app): State<App>,
    Extension(who): Extension<Principal>,
    headers: HeaderMap,
    Json(patch): Json<Patch>,
) -> Answer<Json<Value>> {
    require(&app, &who, &headers)?;
    if patch.revision != 1 || !store::access(&app, |_, db| upgrade_pending(db)).await? {
        return Err(conflict(json!({"error":"upgrade_already_answered"})));
    }
    let saved = app
        .janitors
        .change(&app, identity(), |book, world, now| {
            book.set_enabled(
                identity(),
                &json!(patch.revision),
                patch.enabled,
                world,
                now,
            )?;
            // A decline starts from disabled. Still advance the revision so a
            // stale offer on another device cannot turn it back on.
            if !patch.enabled
                && let Some(config) = book.configs.get_mut(identity())
            {
                config.revision = config.revision.saturating_add(1);
                config.updated_at = now;
            }
            Ok(Vec::new())
        })
        .await
        .map_err(|why| disk(why.0))?;
    if saved.is_err() {
        return Err(conflict(json!({"error":"settings_changed"})));
    }
    store::access(&app, |_, db| {
        db.execute(
            "UPDATE recording_review_upgrade SET pending=0 WHERE singleton=1",
            [],
        )?;
        Ok(())
    })
    .await?;
    wake(&app);
    preferences(State(app), Extension(who), headers).await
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
            |job| job.text_view(),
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
        changed(app, &job);
        Ok(Json(job.text_view()))
    })
    .await
}
