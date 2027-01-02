//! `/background-jobs`: what runs and what ended within a day, one job, and cancelling one.

use clarp_kernel::provider_tasks::EndedBy;

use super::*;
use crate::agent::View;

/// The routes of this group, merged into the Host's router by `edge::router`.
pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/background-jobs", get(background_jobs))
        .route(
            "/background-jobs/{job_id}",
            get(background_job).delete(cancel_background_job),
        )
}

/// All the list is made of, as it was at one moment: each agent's view and the jobs of the
/// computer are published whole, and only once a change is written.
struct Shown {
    directory: Arc<Directory>,
    /// The view of each member of the directory, in its order.
    views: Vec<Arc<View>>,
    computer: Arc<Vec<Job>>,
}

impl Shown {
    fn now(app: &App) -> Result<Self, ApiError> {
        let directory = app.fleet.directory();
        let members = directory.members.iter();
        Ok(Self {
            views: members.map(|member| member.agent.view()).collect(),
            computer: app.fleet.listed_computer_jobs()?,
            directory,
        })
    }

    /// Whether an answer kept earlier was made of just this.
    fn made(&self, kept: &CachedBackgroundJobs) -> bool {
        weak_arc_eq(&kept.directory, &self.directory)
            && weak_arc_eq(&kept.computer, &self.computer)
            && kept.views.len() == self.views.len()
            && kept
                .views
                .iter()
                .zip(&self.views)
                .all(|(kept, view)| weak_arc_eq(kept, view))
    }

    /// Every job that is worth showing, with the agent it belongs to.
    fn jobs(&self, now: i64) -> Vec<(Option<Arc<Member>>, Job)> {
        let mut jobs: Vec<(Option<Arc<Member>>, Job)> = Vec::new();
        for (member, view) in self.directory.members.iter().zip(&self.views) {
            for job in &view.jobs {
                // What a mirror of another tool shows already is not listed again, and never
                // takes the place of a job that is.
                if !view.mirrored_provider(&job.id) {
                    jobs.push((Some(member.clone()), job.clone()));
                }
            }
        }
        jobs.extend(
            self.computer
                .iter()
                .filter(|job| {
                    job.status.is_active()
                        || job.updated_at_ms >= now - crate::agent::JOB_SHOWN_FOR_MS
                })
                .map(|job| (None, job.clone())),
        );
        // What runs first, then what ended; within each, the last changed first.
        jobs.sort_by(|(_, one), (_, other)| {
            (one.status.is_terminal(), other.updated_at_ms, &other.id).cmp(&(
                other.status.is_terminal(),
                one.updated_at_ms,
                &one.id,
            ))
        });
        jobs
    }
}

/// Every job the Host knows that is worth showing, with the agent it belongs to.
pub(crate) async fn shown_jobs(
    app: &App,
    now: i64,
) -> Result<Vec<(Option<Arc<Member>>, Job)>, ApiError> {
    Ok(Shown::now(app)?.jobs(now))
}

/// How many jobs that ended one answer lists; `ended_next` is where the rest begin.
const ENDED_PAGE: usize = 100;

/// Where the jobs that ended before this one begin: its moment and its id.
fn ended_cursor(job: &Job) -> String {
    format!("{}:{}", job.updated_at_ms, job.id)
}

/// Whether a job comes after the one a cursor names, in the order they are listed.
fn is_after(job: &Job, (at, id): (i64, &str)) -> bool {
    (job.updated_at_ms, job.id.as_str()) < (at, id)
}

#[derive(Debug, Default, Deserialize)]
struct BackgroundJobsQuery {
    after_revision: Option<u64>,
    /// The `ended_next` of an answer: the jobs that ended before those it listed.
    ended_before: Option<String>,
}

// This tag describes the page the app will hold after applying a delta. A tag on
// the delta JSON would only describe the changed rows. The ordered row digests
// already exclude elapsed time and heartbeat age, which tick on the client.
const PAGE_VALIDATOR: &str = "x-pod-page-validator";

fn page_scope(app: &App, principal: &Principal, revision: u64) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(app.hub.epoch().as_bytes());
    hash.update([0]);
    hash.update(principal.device_id().unwrap_or_default().as_bytes());
    hash.update(revision.to_be_bytes());
    format!("jobs-{:x}-", hash.finalize())
}

fn page_validator(
    scope: &str,
    rows: &[(String, [u8; 32])],
    snapshot_revision: u64,
    ended_next: Option<&str>,
) -> String {
    use sha2::{Digest, Sha256};

    let mut hash = Sha256::new();
    hash.update(scope.as_bytes());
    hash.update(snapshot_revision.to_be_bytes());
    for (_, digest) in rows {
        hash.update(digest);
    }
    hash.update(ended_next.unwrap_or_default().as_bytes());
    format!("{scope}{:x}", hash.finalize())
}

/// `GET /background-jobs`: what runs, and what ended within a day.
async fn background_jobs(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    Query(query): Query<BackgroundJobsQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let now = app.clock.now_ms();
    if let Some(cursor) = &query.ended_before {
        let from = cursor
            .split_once(':')
            .and_then(|(at, id)| Some((at.parse::<i64>().ok()?, id)))
            .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "invalid ended_before"))?;
        let jobs = shown_jobs(&app, now).await?;
        let older: Vec<_> = jobs
            .iter()
            .filter(|(_, job)| job.status.is_terminal() && is_after(job, from))
            .collect();
        let page = &older[..older.len().min(ENDED_PAGE)];
        let next = page.last().filter(|_| older.len() > page.len());
        let listed: Vec<Value> = page
            .iter()
            .map(|(member, job)| project_job(member.as_deref(), &app.server_id, job, now))
            .collect();
        return Ok(Json(json!({
            "jobs": listed,
            "ended_next": next.map(|(_, job)| ended_cursor(job)),
            "observed_at": now,
        }))
        .into_response());
    }
    let owner_reader = is_owner_reader(&principal, &headers);
    let limited = matches!(
        principal,
        Principal::Device {
            scope: Scope::Limited,
            ..
        }
    );
    // The phone apps throw away a list whose number is below that of the last event, so an answer
    // is kept only while the number stands still. That alone is not enough: a change has its
    // number before it is written, so the answer must also be made of what is shown now (issue
    // 1063). Read before what is listed.
    let revision = app.revisions.latest();
    let shown = Shown::now(&app)?;
    if owner_reader && query.after_revision.is_none() {
        let hit = {
            let entries = app
                .snapshot_cache
                .background_jobs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            entries
                .iter()
                .find(|entry| {
                    entry.limited == limited
                        && entry.snapshot_revision == revision
                        && shown.made(entry)
                        && now >= entry.cached_at_ms
                        && now - entry.cached_at_ms < entry.ttl_ms
                })
                .map(|entry| {
                    (
                        Arc::clone(&entry.etag),
                        entry.exact_digest,
                        entry.body.clone(),
                    )
                })
        };
        if let Some((etag, exact_digest, body)) = hit {
            if if_none_match_hits(&headers, &etag) {
                return Ok(crate::tagged::not_modified(&etag));
            }
            return Ok(cached_snapshot_response(&etag, exact_digest, body));
        }
    }
    let jobs = shown.jobs(now);
    let (active, ended): (Vec<_>, Vec<_>) =
        jobs.iter().partition(|(_, job)| job.status.is_active());
    let has_active = !active.is_empty();
    let ttl_ms = if has_active {
        BG_JOBS_TTL_ACTIVE_MS
    } else {
        let mut ttl = BG_JOBS_TTL_QUIET_MS;
        for (_, job) in &ended {
            let expires_at = job
                .updated_at_ms
                .saturating_add(crate::agent::JOB_SHOWN_FOR_MS);
            ttl = ttl.min(expires_at.saturating_sub(now).max(0));
            if ttl == 0 {
                break;
            }
        }
        ttl
    };
    let listed: Vec<Value> = active
        .iter()
        .chain(ended.iter().take(ENDED_PAGE))
        .map(|(member, job)| project_job(member.as_deref(), &app.server_id, job, now))
        .collect();
    let ended_next = (ended.len() > ENDED_PAGE).then(|| ended_cursor(&ended[ENDED_PAGE - 1].1));
    let delta_key = format!("jobs:{limited}");
    let digests: Vec<(String, [u8; 32])> = listed
        .iter()
        .map(|row| {
            let id = row["job_id"].as_str().unwrap_or_default().to_owned();
            (id, crate::delta::digest_job_value(row))
        })
        .collect();
    let digest_refs: Vec<(&str, [u8; 32])> =
        digests.iter().map(|(id, d)| (id.as_str(), *d)).collect();
    if let Some(after_rev) = query.after_revision {
        let outcome = app
            .snapshot_cache
            .jobs_delta
            .diff(&delta_key, &digest_refs, after_rev);
        let list_revision = match &outcome {
            crate::delta::DeltaOutcome::Full { revision }
            | crate::delta::DeltaOutcome::Delta { revision, .. } => *revision,
        };
        // Only full-access clients read the entire unredacted page. Tools and
        // peers pass through the privacy filter later and never get this tag.
        let validator = (owner_reader && !limited).then(|| {
            page_validator(
                &page_scope(&app, &principal, list_revision),
                &digests,
                revision,
                ended_next.as_deref(),
            )
        });
        let tag = validator
            .as_deref()
            .and_then(crate::tagged::weak_etag_header);
        let mut held = headers.get_all(header::IF_NONE_MATCH).iter();
        let supplied = held.next();
        let single = held.next().is_none();
        let same_scope = single
            && supplied.is_some_and(|value| {
                validator.is_some()
                    && value.to_str().is_ok_and(|value| {
                        value
                            .strip_prefix("W/\"")
                            .and_then(|s| s.strip_suffix('"'))
                            .and_then(|s| s.strip_prefix(&page_scope(&app, &principal, after_rev)))
                            .is_some_and(|digest| {
                                digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit())
                            })
                    })
            });
        if let (Some(value), Some(expected), Some(raw)) = (supplied, &tag, &validator)
            && value == expected
            && single
            && after_rev == list_revision
            && matches!(&outcome, crate::delta::DeltaOutcome::Delta { changed, removed, .. }
                if changed.is_empty() && removed.is_empty())
        {
            return Ok(crate::tagged::not_modified(raw));
        }
        let body = match outcome {
            crate::delta::DeltaOutcome::Delta {
                revision: delta_rev,
                changed,
                removed,
            } if supplied.is_none() || (same_scope && after_rev != list_revision) => {
                let changed_jobs: Vec<&Value> = changed.into_iter().map(|i| &listed[i]).collect();
                json!({
                    "jobs": changed_jobs,
                    "removed": removed,
                    "ended_next": ended_next,
                    "revision": delta_rev,
                    "delta": true,
                    "full": false,
                    "snapshot_revision": revision,
                    "observed_at": now,
                })
            }
            // If the list number stands still but a supplied page tag no longer
            // matches, a delta alone cannot repair a different order or scope.
            _ => json!({
                "jobs": listed,
                "removed": [],
                "ended_next": ended_next,
                "revision": list_revision,
                "delta": false,
                "full": true,
                "snapshot_revision": revision,
                "observed_at": now,
            }),
        };
        let mut response = Json(body).into_response();
        if let Some(tag) = tag {
            response.headers_mut().insert(PAGE_VALIDATOR, tag);
        }
        return Ok(response);
    }
    let delta_rev = app
        .snapshot_cache
        .jobs_delta
        .observe(&delta_key, &digest_refs);
    let body = json!({
        "jobs": listed,
        "ended_next": ended_next,
        "revision": delta_rev,
        "snapshot_revision": revision,
        "observed_at": now,
    });
    if owner_reader && let Ok(serialized) = serde_json::to_vec(&body) {
        let caller = crate::tagged::Caller {
            reader: crate::bound_privacy::Reader::Owner,
            limited,
        };
        let etag: Arc<str> = Arc::from(tag_ignoring_json_fields(
            &caller,
            &serialized,
            &[
                b"\"observed_at\":",
                b"\"elapsed_ms\":",
                b"\"heartbeat_age_ms\":",
            ],
        ));
        let exact_digest = crate::tagged::body_exact_digest(&serialized);
        let bytes = axum::body::Bytes::from(serialized);
        if ttl_ms > 0 {
            let mut entries = app
                .snapshot_cache
                .background_jobs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            entries.retain(|entry| entry.limited != limited);
            if entries.len() >= BG_JOBS_CACHE_MAX {
                entries.remove(0);
            }
            entries.push(CachedBackgroundJobs {
                limited,
                snapshot_revision: revision,
                directory: Arc::downgrade(&shown.directory),
                views: shown.views.iter().map(Arc::downgrade).collect(),
                computer: Arc::downgrade(&shown.computer),
                etag: Arc::clone(&etag),
                exact_digest,
                body: bytes.clone(),
                cached_at_ms: now,
                ttl_ms,
            });
        }
        if if_none_match_hits(&headers, &etag) {
            return Ok(crate::tagged::not_modified(&etag));
        }
        return Ok(cached_snapshot_response(&etag, exact_digest, bytes));
    }
    Ok(Json(body).into_response())
}

fn project_job(member: Option<&Member>, computer_id: &str, job: &Job, now: i64) -> Value {
    match member {
        Some(member) => wire::job(&member.record, job, now),
        None => wire::computer_job(computer_id, job, now),
    }
}

/// The agent a job belongs to, with the job as it stands.
async fn job_and_owner(app: &App, job_id: &str) -> Result<Option<(Arc<Member>, Job)>, ApiError> {
    let Some(agent_id) = app.fleet.job_owner(job_id.to_string()).await? else {
        return Ok(None);
    };
    let directory = app.fleet.directory();
    let Some(member) = directory
        .named(&agent_id)
        .filter(|member| member.record.agent_id == agent_id)
    else {
        return Ok(None);
    };
    let job = member.agent.job_record(job_id.to_owned()).await?;
    Ok(job.map(|job| (member.clone(), job)))
}

/// `GET /background-jobs/<id>`: one job with its timeline, its progress and the end of its log.
async fn background_job(
    State(app): State<App>,
    Path(job_id): Path<String>,
    Extension(principal): Extension<Principal>,
) -> Result<Json<Value>, ApiError> {
    let (member, job, timeline) = if let Some((member, job)) = job_and_owner(&app, &job_id).await? {
        let timeline = member.agent.job_timeline(job.id.clone(), 200).await?;
        (Some(member), job, timeline)
    } else if let Some(row) = app.fleet.computer_job(job_id).await? {
        (None, row.job, row.timeline)
    } else {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "job not found"));
    };
    let now = app.clock.now_ms();
    let owner = member.as_ref().map(|m| &m.record);
    // A log may hold anything its worker printed: a device with limited scope is shown the
    // timeline and the progress, not the file.
    let limited = matches!(
        principal,
        Principal::Device {
            scope: Scope::Limited,
            ..
        }
    );
    let log = if limited {
        joblog::forbidden()
    } else if job.provider_owned() {
        joblog::provider_output(&job.metadata)
    } else {
        let roots = joblog::roots(&job.worker_cwd, owner.map_or("", |r| &r.cwd));
        joblog::tail(&job.log_path, &roots, joblog::TAIL_BYTES)
    };
    Ok(Json(json!({
        "job": project_job(member.as_deref(), &app.server_id, &job, now),
        "handle": job.handle(),
        "is_process": true,
        "owner_session": owner.map_or("", |r| r.session.as_str()),
        "owner_agent_id": owner.map_or("", |r| r.agent_id.as_str()),
        "started_trace_id": job.started_trace_id,
        "helper_session": "",
        "progress": { "text": job.progress_text, "at": job.progress_at_ms },
        "timeline": wire::job_timeline(&timeline),
        "log": log,
    })))
}

#[derive(Debug, Deserialize)]
struct CancelQuery {
    expected_generation: Option<String>,
}

/// The largest generation a JSON client can hold exactly.
const MAX_GENERATION: u64 = (1 << 53) - 1;

/// The run a cancel names: in the address, or else in the body. `Err` for one that is no
/// run's number. Absent means "whatever run there is".
fn expected_generation(query: &CancelQuery, body: &[u8]) -> Result<Option<u64>, ()> {
    let in_range = |value: u64| (1..=MAX_GENERATION).contains(&value);
    if let Some(raw) = &query.expected_generation {
        let raw = raw.trim();
        if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
            return Err(());
        }
        return raw
            .parse()
            .ok()
            .filter(|v| in_range(*v))
            .map(Some)
            .ok_or(());
    }
    if body.is_empty() {
        return Ok(None);
    }
    let Ok(Value::Object(fields)) = serde_json::from_slice::<Value>(body) else {
        return Err(());
    };
    match fields.get("expected_generation") {
        None => Ok(None),
        Some(value) => value.as_u64().filter(|v| in_range(*v)).map(Some).ok_or(()),
    }
}

/// `DELETE /background-jobs/<id>`: the user ends a job. With `expected_generation`, only if it
/// is still that run.
async fn cancel_background_job(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    headers: HeaderMap,
    Path(job_id): Path<String>,
    Query(query): Query<CancelQuery>,
    body: axum::body::Bytes,
) -> Result<Response, ApiError> {
    let Ok(expected) = expected_generation(&query, &body) else {
        let refused = json!({ "ok": false, "error": "invalid expected_generation" });
        return Ok((StatusCode::BAD_REQUEST, Json(refused)).into_response());
    };
    let owned = job_and_owner(&app, &job_id).await?;
    let is_agent = principal == Principal::Tools;
    let caller_label = if is_agent {
        let caller = crate::turn_identity::presented(&app, turn_of(&headers)).await?;
        let reader = match &caller {
            Some(caller) => crate::bound_privacy::reader_of_agent(&app, &caller.record),
            None => crate::bound_privacy::Reader::Unknown,
        };
        if let Some((member, _)) = &owned
            && !crate::bound_privacy::may_read(&reader, &member.record)
        {
            return Err(crate::bound_privacy::words_refused(&member.record.persona));
        }
        let who = caller
            .as_ref()
            .map_or("unattributed", |c| c.record.session.as_str());
        eprintln!("clarp-host: agent ({who}) cancelling background job {job_id}");
        caller
            .as_ref()
            .map_or_else(|| "an agent".to_string(), |c| c.record.session.clone())
    } else {
        "the user".to_string()
    };
    if let Some((member, current)) = &owned
        && current.provider_owned()
    {
        let same_run = expected.is_none_or(|wanted| wanted == current.generation);
        let by = if is_agent {
            EndedBy::Agent
        } else {
            EndedBy::User
        };
        if same_run && let Some(job) = member.agent.end_command(job_id.clone(), by).await? {
            let receipt = json!({
                "ok": true,
                "changed": true,
                "job": project_job(Some(member), &app.server_id, &job, app.clock.now_ms()),
                "job_handle": job.handle(),
            });
            return Ok(Json(receipt).into_response());
        }
        let job = wire::job(&member.record, current, app.clock.now_ms());
        let (status, mut receipt) = clarp_kernel::provider_tasks::cancel_refusal(&job);
        if let Some(wanted) = expected.filter(|generation| *generation != current.generation) {
            receipt["error"] = json!("generation_mismatch");
            receipt["expected_generation"] = json!(wanted);
            receipt["current_generation"] = json!(current.generation);
        }
        return Ok((
            StatusCode::from_u16(status).unwrap_or(StatusCode::CONFLICT),
            Json(receipt),
        )
            .into_response());
    }
    let member = owned.map(|(m, _)| m);
    let command = JobCommand::Cancel {
        id: job_id.clone(),
        expected_generation: expected,
        reason: if is_agent {
            "agent_cancelled"
        } else {
            "user_cancelled"
        }
        .to_string(),
    };
    let change = match &member {
        Some(member) => member
            .agent
            .job(command)
            .await?
            .map_err(|refusal| ApiError::new(StatusCode::BAD_REQUEST, refusal.to_string()))?,
        None => {
            if app.fleet.computer_job(job_id).await?.is_none() {
                return Err(ApiError::new(StatusCode::NOT_FOUND, "job not found"));
            }
            app.ears.installs.cancel(&app, command).await?
        }
    };
    let Some(job) = change.job else {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "job not found"));
    };
    let changed = change.record.is_some();
    let now = app.clock.now_ms();
    let mut receipt = json!({
        "changed": changed,
        "job": project_job(member.as_deref(), &app.server_id, &job, now),
        "job_handle": job.handle(),
    });
    let conflict = |receipt: &mut Value, error: String| {
        receipt["ok"] = json!(false);
        receipt["error"] = json!(error);
        (StatusCode::CONFLICT, Json(receipt.clone())).into_response()
    };
    if change.generation_mismatch {
        receipt["expected_generation"] = json!(expected);
        receipt["current_generation"] = json!(job.generation);
        return Ok(conflict(&mut receipt, "generation_mismatch".to_string()));
    }
    if job.status != clarp_kernel::jobs::JobStatus::Cancelled {
        let error = format!("job already {}", job.status.as_str());
        return Ok(conflict(&mut receipt, error));
    }
    if changed {
        app.snapshot_cache
            .background_jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }
    if changed && let Some(member) = member {
        // The job is closed for its worker from this moment. The owner is told, so that it
        // can clean up what the worker left; nothing depends on that message arriving.
        let worker_pid = match job.worker.pid {
            0 => "unknown".to_string(),
            pid => pid.to_string(),
        };
        let token = match job.worker.start_token.as_str() {
            "" => "unknown",
            token => token,
        };
        let handle = job.handle();
        let text = format!(
            "{caller_label} cancelled background job {}: {} (handle {handle}; pid={worker_pid} \
             start_token={token}). Before stopping anything, run `pod-agent-bg {} job-cancelled \
             {handle}`. Proceed only if it returns 0 and the target process still matches that \
             exact worker identity; otherwise this cleanup was superseded by a newer generation.",
            job.id, job.title, member.record.session
        );
        let message = Message {
            id: format!("u-{}", ids::uuid()),
            text,
            origin: Origin::Trigger {
                name: "automation".to_string(),
            },
            trace_id: Some(ids::hex(8)),
            sender: None,
            client: None,
            ..Message::default()
        };
        let _ = member.agent.send(message, Admission::Queue).await;
    }
    receipt["ok"] = json!(true);
    Ok(Json(receipt).into_response())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "jobs_tests.rs"]
mod tests;
