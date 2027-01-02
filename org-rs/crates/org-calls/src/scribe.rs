//! What the recorder is given to do. It is a program of its own with a credential of its own, and
//! that opens nothing but these routes. It gets one way into one call, and only into a call that
//! both agreed to have recorded. When the call is over, it puts together what it has of it.
use crate::doctor;
use crate::recording::{self, span, Missing, Status};
use crate::routes::open;
use crate::rules::TranscriptState;
use crate::store::{self, Errand, Fault, Kept, Phase, LEASE_MS};
use crate::token::{self, identity, scribe_identity};
use crate::watch::{complain_of, Errands};
use axum::extract::{FromRequestParts, Path, State};
use axum::http::request::Parts;
use axum::routing::post;
use axum::{Json, Router};
use org_core::events::last_place;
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
/// How long a job waits that nobody can be given now: until somebody has made room on the disk, or
/// until its call can be read.
const PUT_OFF_MS: i64 = 60_000;

pub(crate) fn router() -> Router<AppState> {
    Router::new()
        .route("/v1/scribe/doctor", post(probe))
        .route("/v1/scribe/jobs", post(next))
        .route("/v1/scribe/jobs/{id}/heartbeat", post(heartbeat))
        .route("/v1/scribe/jobs/{id}/captured", post(captured))
        .route("/v1/scribe/jobs/{id}/recorded", post(recorded))
}

/// Proof that it is the recorder that asks.
struct Recorder;

impl FromRequestParts<AppState> for Recorder {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let given = extract_bearer_token(parts)?;
        match store::recorder(state) {
            Some(recorder) if recorder.has(&given) => Ok(Self),
            _ => Err(ApiError::unauthorized(
                "invalid_token",
                "this is not the credential of the recorder",
            )),
        }
    }
}

/// Two ways into a room that is no call: what it takes to see beforehand whether sound gets
/// through.
async fn probe(State(state): State<AppState>, _: Recorder) -> Result<Json<Value>, ApiError> {
    let calls = state.calls.as_ref();
    let calls = calls.ok_or_else(|| ApiError::internal("no calls, and somebody records them"))?;
    let room = doctor::probe();
    // It ends by itself soon after the two have left it.
    open(calls, &room).await?;
    let now = now_ms();
    let join = doctor::GUESTS.map(|guest| {
        let token = token::join(&calls.key, &room, guest, now)?;
        Ok::<_, ApiError>(json!({"url": calls.url, "token": token}))
    });
    let join = join.into_iter().collect::<Result<Vec<_>, _>>()?;
    Ok(Json(json!({ "join": join })))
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
                    phase: Phase::parse(&row.get::<_, String>(0)?).unwrap_or(Phase::Assemble),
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
    /// Why it cannot write down what it would hear, if it cannot.
    fault: Option<String>,
}

async fn next(
    State(state): State<AppState>,
    _: Recorder,
    Json(ask): Json<Ask>,
) -> Result<Json<Value>, ApiError> {
    let fault = ask.fault.as_deref();
    let fault = fault.map(|word| Fault::parse(word).unwrap_or(Fault::Failed));
    note(&state, fault)?;
    let job = wait_for(&state, ask.wait_ms.min(WAIT_MS), || take(&state)).await?;
    Ok(Json(json!({ "job": job })))
}

/// Whether anything can be recorded holds for the calls that go on as well, and from this moment.
fn note(state: &AppState, fault: Option<Fault>) -> Result<(), ApiError> {
    if state.db.with_conn(store::fault)? == fault {
        return Ok(());
    }
    let errands = state.db.write(|conn| {
        store::set_fault(conn, fault)?;
        let now = now_ms();
        let mut errands = Vec::new();
        store::each_under_way(conn, |kept| {
            errands.extend(store::look_again(conn, state, kept, now)?);
            Ok(())
        })?;
        Ok(errands)
    })?;
    state.org_events.send_replace(());
    Errands(errands).begin(state);
    Ok(())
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
    let (job, errands, changed) = state.db.write(|conn| {
        let place = last_place(conn)?;
        let mut stmt = conn.prepare_cached(FREE)?;
        let free = stmt.query_map([now], |row| row.get(0))?;
        let free = free.collect::<Result<Vec<String>, _>>()?;
        let mut errands = Vec::new();
        let mut job = None;
        for call_id in free {
            let mut left = Vec::new();
            match store::apart(conn, || claim(conn, state, &call_id, now, &mut left)) {
                Ok(found) => {
                    errands.append(&mut left);
                    job = found;
                }
                // One that cannot be read holds up no other.
                Err(err) => {
                    complain_of(&err);
                    put_off(conn, &call_id, now)?;
                }
            }
            if job.is_some() {
                break;
            }
        }
        Ok((job, errands, last_place(conn)? > place))
    })?;
    if changed {
        state.org_events.send_replace(());
    }
    Errands(errands).begin(state);
    Ok(job)
}

fn put_off(conn: &Connection, call_id: &str, now: i64) -> Result<(), ApiError> {
    conn.prepare_cached("UPDATE call_jobs SET due_ms = ?2 WHERE call_id = ?1")?
        .execute(params![call_id, now + PUT_OFF_MS])?;
    Ok(())
}

/// This call, and those that are being put together by now.
fn put_together_with(conn: &Connection, call_id: &str, now: i64) -> Result<Vec<String>, ApiError> {
    let mut stmt = conn.prepare_cached(
        "SELECT call_id FROM call_jobs
         WHERE call_id = ?1 OR (phase = 'transcribe' AND lease_until > ?2)",
    )?;
    let found = stmt.query_map(params![call_id, now], |row| row.get(0))?;
    Ok(found.collect::<Result<_, _>>()?)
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
        // What was recorded is there until somebody has made room, and the database keeps its own.
        Phase::Assemble if !recording::fit(state, &put_together_with(conn, call_id, now)?) => {
            put_off(conn, call_id, now)?;
            return Ok(None);
        }
        Phase::Assemble => {
            // One that dies of it is not given it again at once.
            let attempts = job.attempts + 1;
            (attempts, now + backoff(attempts))
        }
        Phase::Capture => return Ok(None),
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
    let call = &kept.call;
    let speakers = call.people.iter().map(|person| {
        let device = person.device_id.as_deref().unwrap_or_default();
        json!({"user_id": person.user_id, "identity": identity(&person.user_id, device)})
    });
    let (phase, join, span) = match (phase, &state.calls) {
        (Phase::Capture, Some(calls)) => {
            let name = scribe_identity(&call.id, run);
            let token = token::join_as_scribe(&calls.key, &call.id, &name, now)?;
            let join = json!({"url": calls.url, "token": token});
            ("capture", Some(join), None)
        }
        (Phase::Capture, None) => ("capture", None, None),
        (Phase::Assemble, _) => {
            let (start, end) = span(call);
            let span = json!({"start_ms": start, "end_ms": end});
            ("assemble", None, Some(span))
        }
    };
    Ok(json!({
        "call_id": call.id,
        "run": run,
        "phase": phase,
        "now": now,
        "lease_ms": LEASE_MS,
        "speakers": speakers.collect::<Vec<_>>(),
        "join": join,
        "windows": windows(kept),
        "span": span,
    }))
}

/// When the call was recorded. What the recorder has of another time is not to be used.
fn windows(kept: &Kept) -> Value {
    let windows = kept.call.windows.iter().map(|window| {
        let end = window.end.map(|(end, _)| end);
        json!({"start_ms": window.start_ms, "end_ms": end})
    });
    windows.collect()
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
    _: Recorder,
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
    _: Recorder,
    Path(id): Path<String>,
    Json(Run { run }): Json<Run>,
) -> Result<Json<Value>, ApiError> {
    state.db.write(|conn| {
        let job = Job::load(conn, &id)?.ok_or_else(job_lost)?;
        let another = job.run.as_ref().is_some_and(|last| *last != run);
        if job.phase != Phase::Assemble || job.attempts > 0 || another {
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

/// What came of putting a call together.
#[derive(Deserialize)]
struct Recorded {
    run: String,
    /// Whether the files are where this server looks for them. Otherwise nothing of the call is
    /// left that could be read.
    saved: bool,
    #[serde(flatten)]
    missing: Missing,
}

/// The two can have it now.
async fn recorded(
    State(state): State<AppState>,
    _: Recorder,
    Path(id): Path<String>,
    Json(Recorded {
        run,
        saved,
        missing,
    }): Json<Recorded>,
) -> Result<Json<Value>, ApiError> {
    let errands = state.db.write(|conn| {
        let job = Job::load(conn, &id)?.ok_or_else(job_lost)?;
        if job.phase != Phase::Assemble || job.taken_by() != Some(&run) {
            return Err(job_lost());
        }
        let mut kept = store::find(conn, &id)?.ok_or_else(job_lost)?;
        let size = match saved {
            true => Some(recording::size(&state, &kept.call).ok_or_else(|| {
                ApiError::conflict("recording_not_there", "the files of this call are missing")
            })?),
            false => None,
        };
        let now = now_ms();
        let ((), errands) = store::change_after(conn, &state, &mut kept, now, |kept| {
            let gaps = recording::gaps(&kept.call, &missing);
            let recording = kept.recording.as_mut();
            let recording = recording.filter(|recording| recording.state == Status::Processing);
            recording.ok_or_else(job_lost)?.finish(size, gaps);
            Ok(())
        })?;
        let said = json!({"room_id": kept.call.room_id, "saved": saved});
        store::audit(conn, &kept.call, None, "call.recording", &said)?;
        Ok(errands)
    })?;
    state.org_events.send_replace(());
    Errands(errands).begin(&state);
    if !saved {
        recording::forget(&state, &id);
    }
    Ok(Json(json!({})))
}
