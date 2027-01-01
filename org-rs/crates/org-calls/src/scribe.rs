//! What the transcriber is given to do. It is a program of its own with a credential of its own,
//! and that opens nothing but these routes. It gets one way into one call, and only into a call
//! that both agreed to have transcribed.
use crate::consent::Locality;
use crate::doctor;
use crate::routes::open;
use crate::rules::{Detail, TranscriptState};
use crate::store::{self, Errand, Kept, Phase, LEASE_MS};
use crate::token::{self, identity, scribe_identity};
use crate::transcript::{self, Heard};
use crate::watch::Errands;
use axum::extract::{DefaultBodyLimit, FromRequestParts, Path, State};
use axum::http::request::Parts;
use axum::routing::post;
use axum::{Json, Router};
use org_core::{extract_bearer_token, now_ms, ApiError, AppState};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::time::{timeout, Instant};

/// The longest that a question for work stays open.
const WAIT_MS: u64 = 30_000;
/// Time alone may bring something about, and another server on the same data rings nothing here.
const LOOK_AGAIN: Duration = Duration::from_secs(1);
/// How long it waits after the first try that failed. It doubles, up to the longest.
const RETRY_MS: i64 = 5_000;
const RETRY_MOST_MS: i64 = 600_000;
/// The words of a call that lasted for a whole day.
const TRANSCRIPT_BYTES: usize = 16 * 1024 * 1024;

pub(crate) fn router() -> Router<AppState> {
    let whole = post(hand_in).layer(DefaultBodyLimit::max(TRANSCRIPT_BYTES));
    Router::new()
        .route("/v1/scribe/doctor", post(probe))
        .route("/v1/scribe/jobs", post(next))
        .route("/v1/scribe/jobs/{id}/heartbeat", post(heartbeat))
        .route("/v1/scribe/jobs/{id}/captured", post(captured))
        .route("/v1/scribe/jobs/{id}/transcript", whole)
        .route("/v1/scribe/jobs/{id}/failed", post(failed))
}

/// Proof that it is the transcriber that asks.
struct Transcriber;

impl FromRequestParts<AppState> for Transcriber {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let given = extract_bearer_token(parts)?;
        match store::transcription(state) {
            Some(scribe) if scribe.is_scribe(&given) => Ok(Self),
            _ => Err(ApiError::unauthorized(
                "invalid_token",
                "this is not the credential of the transcriber",
            )),
        }
    }
}

/// Two ways into a room that is no call, and the engine that calls are given to: what it takes to
/// see beforehand whether sound gets through and text comes of it.
async fn probe(State(state): State<AppState>, _: Transcriber) -> Result<Json<Value>, ApiError> {
    let calls = state.calls.as_ref();
    let calls = calls.ok_or_else(|| ApiError::internal("no calls, and somebody transcribes"))?;
    let room = doctor::probe();
    // It ends by itself soon after the two have left it.
    open(calls, &room).await?;
    let now = now_ms();
    let join = doctor::GUESTS.map(|guest| {
        let token = token::join(&calls.key, &room, guest, now)?;
        Ok::<_, ApiError>(json!({"url": calls.url, "token": token}))
    });
    let join = join.into_iter().collect::<Result<Vec<_>, _>>()?;
    Ok(Json(json!({"join": join, "engine": engine(&state)})))
}

/// Where the engine is. `None`: the operator has named none.
fn engine(state: &AppState) -> Option<Value> {
    let speech = &store::transcription(state)?.speech;
    Some(json!({
        "url": speech.url.as_str(),
        "model": speech.model,
        "locality": speech.locality.as_str(),
    }))
}

fn job_lost() -> ApiError {
    ApiError::conflict("job_lost", "this run does not have this job any more")
}

/// What there is to do for a call, and who is at it.
struct Job {
    phase: Phase,
    /// The run that has it. In the second phase, until somebody takes it, the one that recorded
    /// the end of the call, if it was recorded until then.
    run: Option<String>,
    attempts: i64,
}

impl Job {
    fn load(conn: &Connection, call_id: &str) -> Result<Option<Self>, ApiError> {
        let found = conn
            .prepare_cached("SELECT phase, run, attempts FROM call_jobs WHERE call_id = ?1")?
            .query_row([call_id], |row| {
                Ok(Self {
                    phase: Phase::parse(&row.get::<_, String>(0)?).unwrap_or(Phase::Transcribe),
                    run: row.get(1)?,
                    attempts: row.get(2)?,
                })
            })
            .optional()?;
        Ok(found)
    }

    /// The run that is at it, or was the last one.
    fn taken_by(&self) -> Option<&str> {
        let taken = self.phase == Phase::Capture || self.attempts > 0;
        self.run.as_deref().filter(|_| taken)
    }
}

/// Asks again whenever something happened, until there is an answer or the time is over.
async fn wait_for<T>(
    state: &AppState,
    wait_ms: u64,
    mut ask: impl FnMut() -> Result<Option<T>, ApiError>,
) -> Result<Option<T>, ApiError> {
    let until = Instant::now() + Duration::from_millis(wait_ms);
    let mut news = state.org_events.subscribe();
    loop {
        news.borrow_and_update();
        if let Some(found) = ask()? {
            return Ok(Some(found));
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(None);
        }
        let _ = timeout(left.min(LOOK_AGAIN), news.changed()).await;
    }
}

#[derive(Deserialize)]
struct Ask {
    #[serde(default)]
    wait_ms: u64,
}

async fn next(
    State(state): State<AppState>,
    _: Transcriber,
    Json(ask): Json<Ask>,
) -> Result<Json<Value>, ApiError> {
    let job = wait_for(&state, ask.wait_ms.min(WAIT_MS), || take(&state)).await?;
    Ok(Json(json!({ "job": job })))
}

/// The next job that nobody is at.
fn take(state: &AppState) -> Result<Option<Value>, ApiError> {
    // To hear what is said now comes before what was said.
    const FREE: &str = "SELECT call_id FROM call_jobs WHERE lease_until <= ?1 AND due_ms <= ?1
                        ORDER BY phase, due_ms";
    let now = now_ms();
    // Most of the time there is none, and to find that out nobody else has to wait.
    if !state
        .db
        .with_conn(|conn| Ok(conn.prepare_cached(FREE)?.exists([now])?))?
    {
        return Ok(None);
    }
    let (job, errands) = state.db.write(|conn| {
        let mut stmt = conn.prepare_cached(FREE)?;
        let free = stmt.query_map([now], |row| row.get(0))?;
        let free = free.collect::<Result<Vec<String>, _>>()?;
        let mut errands = Vec::new();
        for call_id in free {
            let job = claim(conn, state, &call_id, now, &mut errands)?;
            if job.is_some() {
                return Ok((job, errands));
            }
        }
        Ok((None, errands))
    })?;
    Errands(errands).begin(state);
    Ok(job)
}

fn claim(
    conn: &Connection,
    state: &AppState,
    call_id: &str,
    now: i64,
    errands: &mut Vec<Errand>,
) -> Result<Option<Value>, ApiError> {
    let Some(mut kept) = store::find(conn, call_id)? else {
        return Ok(None);
    };
    // What time has made of the call may have made another job of it, or none.
    errands.extend(store::look_again(conn, state, &mut kept, now)?);
    let Some(job) = Job::load(conn, call_id)? else {
        return Ok(None);
    };
    let (attempts, due_ms) = match job.phase {
        Phase::Capture if kept.call.admits_scribe() => {
            errands.extend(store::put_out(conn, call_id)?);
            (0, now)
        }
        Phase::Transcribe if may_transcribe(conn, state, &kept)? => {
            // One that dies of it is not given it again at once.
            let attempts = job.attempts + 1;
            (attempts, now + backoff(attempts))
        }
        _ => return Ok(None),
    };
    let run = format!("run_{}", uuid::Uuid::new_v4().simple());
    conn.prepare_cached(
        "UPDATE call_jobs SET run = ?2, ready = 0, beat = 0, lease_until = ?3, attempts = ?4,
             due_ms = ?5
         WHERE call_id = ?1",
    )?
    .execute(params![call_id, run, now + LEASE_MS, attempts, due_ms])?;
    described(state, &kept, job.phase, &run, now).map(Some)
}

fn described(
    state: &AppState,
    kept: &Kept,
    phase: Phase,
    run: &str,
    now: i64,
) -> Result<Value, ApiError> {
    let calls = state.calls.as_ref();
    let call = &kept.call;
    let speakers = call.people.iter().map(|person| {
        let device = person.device_id.as_deref().unwrap_or_default();
        json!({"user_id": person.user_id, "identity": identity(&person.user_id, device)})
    });
    let join = match (phase, calls) {
        (Phase::Capture, Some(calls)) => {
            let name = scribe_identity(&call.id, run);
            let token = token::join_as_scribe(&calls.key, &call.id, &name, now)?;
            Some(json!({"url": calls.url, "token": token}))
        }
        _ => None,
    };
    let engine = engine(state).filter(|_| phase == Phase::Transcribe);
    Ok(json!({
        "call_id": call.id,
        "run": run,
        "phase": phase.as_str(),
        "now": now,
        "lease_ms": LEASE_MS,
        "speakers": speakers.collect::<Vec<_>>(),
        "join": join,
        "windows": windows(kept),
        "engine": engine,
    }))
}

/// When the call was recorded. What the transcriber has of another time is not to be used.
fn windows(kept: &Kept) -> Value {
    let windows = kept.call.windows.iter().map(|window| {
        let end = window.end.map(|(end, _)| end);
        json!({"start_ms": window.start_ms, "end_ms": end})
    });
    windows.collect()
}

/// Whether what was heard may go to the engine that there is now: the organization allows it, and
/// it is no farther away than the one that the two agreed to.
fn may_transcribe(conn: &Connection, state: &AppState, kept: &Kept) -> Result<bool, ApiError> {
    let people = kept
        .call
        .people
        .each_ref()
        .map(|person| person.user_id.as_str());
    let Some(terms) = store::offer(conn, state, &people)?.terms else {
        return Ok(false);
    };
    let too_far = conn
        .prepare_cached("SELECT 1 FROM call_windows WHERE call_id = ?1 AND locality != 'hosted'")?
        .exists([&kept.call.id])?;
    Ok(terms.locality == Locality::Local || !too_far)
}

fn backoff(attempts: i64) -> i64 {
    let doubled = u32::try_from(attempts - 1)
        .ok()
        .and_then(|n| 2_i64.checked_pow(n));
    let wait = doubled.and_then(|times| RETRY_MS.checked_mul(times));
    wait.unwrap_or(RETRY_MOST_MS).min(RETRY_MOST_MS)
}

#[derive(Deserialize)]
struct Beat {
    run: String,
    /// It grows with everything that this run says. When it has something new to say, it does not
    /// wait for the answer to what it said before, and then either of the two may arrive first.
    beat: i64,
    /// Whether it is in the call and hears both.
    #[serde(default)]
    ready: bool,
    /// What it was told last. With it, it waits for something else.
    revision: Option<i64>,
    #[serde(default)]
    wait_ms: u64,
}

/// How the call is, to a run that has or had it.
fn told(conn: &Connection, kept: &Kept, run: &str, now: i64) -> Result<Value, ApiError> {
    let job = Job::load(conn, &kept.call.id)?;
    let go_on = match job.as_ref().and_then(Job::taken_by) {
        Some(other) if other != run => return Err(job_lost()),
        taken => taken.is_some(),
    };
    Ok(json!({
        "now": now,
        "revision": kept.revision,
        "recording": go_on && kept.call.transcript.state == TranscriptState::Recording,
        "windows": windows(kept),
        "go_on": go_on,
    }))
}

/// It is still there. The answer says whether it is to record now, and it does so only for as
/// long as it gets one.
async fn heartbeat(
    State(state): State<AppState>,
    _: Transcriber,
    Path(id): Path<String>,
    Json(beat): Json<Beat>,
) -> Result<Json<Value>, ApiError> {
    let now = now_ms();
    let (answer, errands, changed) = state.db.write(|conn| {
        let mut kept = store::find(conn, &id)?.ok_or_else(job_lost)?;
        let before = kept.revision;
        // Once before it counts as heard of, for it may not have been for too long.
        let mut errands = store::look_again(conn, &state, &mut kept, now)?;
        let job = Job::load(conn, &id)?;
        if job.is_some_and(|job| job.taken_by() == Some(&beat.run)) {
            conn.prepare_cached(
                "UPDATE call_jobs SET lease_until = ?2, ready = ?3, beat = ?4
                 WHERE call_id = ?1 AND beat < ?4",
            )?
            .execute(params![id, now + LEASE_MS, beat.ready, beat.beat])?;
            errands.extend(store::look_again(conn, &state, &mut kept, now)?);
        }
        let answer = told(conn, &kept, &beat.run, now)?;
        Ok((answer, errands, kept.revision != before))
    })?;
    if changed {
        state.org_events.send_replace(());
    }
    Errands(errands).begin(&state);

    let is_new =
        |answer: &Value| answer["go_on"] != true || answer["revision"].as_i64() != beat.revision;
    if is_new(&answer) {
        return Ok(Json(answer));
    }
    // What it is told now holds for as long as the lease is from when it asked. The next answer has
    // to come before that is over, also if this server is slow.
    let wait = beat.wait_ms.min(LEASE_MS.unsigned_abs() / 4);
    let later = wait_for(&state, wait, || {
        let answer = state.db.with_conn(|conn| {
            let kept = store::find(conn, &id)?.ok_or_else(job_lost)?;
            told(conn, &kept, &beat.run, now_ms())
        })?;
        Ok(Some(answer).filter(is_new))
    });
    Ok(Json(later.await?.unwrap_or(answer)))
}

#[derive(Deserialize)]
struct Run {
    run: String,
}

/// All that it recorded is where the next one finds it. Until then the next one waits for a while.
async fn captured(
    State(state): State<AppState>,
    _: Transcriber,
    Path(id): Path<String>,
    Json(Run { run }): Json<Run>,
) -> Result<Json<Value>, ApiError> {
    state.db.write(|conn| {
        let job = Job::load(conn, &id)?.ok_or_else(job_lost)?;
        let another = job.run.as_ref().is_some_and(|last| *last != run);
        if job.phase != Phase::Transcribe || job.attempts > 0 || another {
            return Err(job_lost());
        }
        conn.execute(
            "UPDATE call_jobs SET due_ms = min(due_ms, ?2) WHERE call_id = ?1",
            params![id, now_ms()],
        )?;
        Ok(())
    })?;
    state.org_events.send_replace(());
    Ok(Json(json!({})))
}

/// The call whose words this run is at.
fn at_work(conn: &Connection, call_id: &str, run: &str) -> Result<(Kept, i64), ApiError> {
    let job = Job::load(conn, call_id)?.ok_or_else(job_lost)?;
    if job.phase != Phase::Transcribe || job.taken_by() != Some(run) {
        return Err(job_lost());
    }
    let kept = store::find(conn, call_id)?.ok_or_else(job_lost)?;
    Ok((kept, job.attempts))
}

fn finish(conn: &Connection, call_id: &str) -> Result<(), ApiError> {
    conn.execute("DELETE FROM call_jobs WHERE call_id = ?1", [call_id])?;
    Ok(())
}

#[derive(Deserialize)]
struct HandIn {
    run: String,
    #[serde(flatten)]
    heard: Heard,
}

async fn hand_in(
    State(state): State<AppState>,
    _: Transcriber,
    Path(id): Path<String>,
    Json(HandIn { run, heard }): Json<HandIn>,
) -> Result<Json<Value>, ApiError> {
    let word = state.db.write(|conn| {
        let (mut kept, _) = at_work(conn, &id, &run)?;
        transcript::publish(conn, &state, &mut kept, heard, now_ms())?;
        finish(conn, &id)?;
        Ok(kept.call.transcript.state.as_str())
    })?;
    state.org_events.send_replace(());
    // The text is written down, and what it was made of is of no more use.
    transcript::forget_audio(&state, &id);
    Ok(Json(json!({ "state": word })))
}

#[derive(Deserialize)]
struct Failure {
    run: String,
    reason: String,
}

async fn failed(
    State(state): State<AppState>,
    _: Transcriber,
    Path(id): Path<String>,
    Json(Failure { run, reason }): Json<Failure>,
) -> Result<Json<Value>, ApiError> {
    let lost = match reason.as_str() {
        "engine_unreachable" | "engine_refused" => false,
        "recording_lost" => true,
        _ => {
            return Err(ApiError::bad_request(
                "invalid_reason",
                "reason is 'engine_unreachable', 'engine_refused' or 'recording_lost'",
            ))
        }
    };
    let now = now_ms();
    let retry_at = state.db.write(|conn| {
        let (mut kept, attempts) = at_work(conn, &id, &run)?;
        if lost {
            let next = (TranscriptState::Failed, Some(Detail::RecordingLost));
            store::becomes(conn, &state, &mut kept, next, now)?;
            finish(conn, &id)?;
            return Ok(None);
        }
        let again = now + backoff(attempts);
        conn.execute(
            "UPDATE call_jobs SET lease_until = 0, due_ms = ?2, last_error = ?3 WHERE call_id = ?1",
            params![id, again, reason],
        )?;
        let next = (
            TranscriptState::Processing,
            Some(Detail::WaitingForTranscriber),
        );
        store::becomes(conn, &state, &mut kept, next, now)?;
        Ok(Some(again))
    })?;
    state.org_events.send_replace(());
    if lost {
        transcript::forget_audio(&state, &id);
    }
    Ok(Json(json!({ "retry_at": retry_at })))
}
