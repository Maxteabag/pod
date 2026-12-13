//! SQLite owns work and ordering. Notify only shortens the local wait.
//! Never hold the database over DNS, a hook, readiness, or a Host reply.
use super::*;
use crate::activity::{leases, probe};
use crate::managed_hosts::hooks;
use org_core::resolve_and_pin_outbound_url;
use std::time::Duration;
use tokio::task::JoinSet;

const DEADLINE_MS: i64 = 180_000;
const LEASE_MS: i64 = 70_000;

struct Claim {
    host: Target,
    lease: String,
    hooked: bool,
    ready: bool,
    send: Option<Send>,
}

struct Send {
    id: String,
    payload: String,
    session: String,
}

enum Outcome {
    Ready {
        revision: Option<String>,
        active: bool,
    },
    Delivered(Value),
    Retry,
    Rejected(&'static str),
    Gone,
}

fn claim(state: &AppState, id: &str) -> Result<Option<Claim>, ApiError> {
    state.db.write(|c| {
        let now = now_ms();
        let lease = random_token_hex(16);
        let row = c
            .query_row(
                "UPDATE edge_wakes SET lease=?2,due=?3 WHERE host=?1 AND due<=?4
            RETURNING member,binding,actor,hooked,ready,started",
                params![id, lease, now + LEASE_MS, now],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, bool>(3)?,
                        r.get::<_, Option<i64>>(4)?,
                        r.get::<_, i64>(5)?,
                    ))
                },
            )
            .optional()?;
        let Some((member, binding, actor, hooked, ready, started)) = row else { return Ok(None) };
        let host = match personal(c, state, &member, id) {
            Ok(h) if h.token_hash == binding => h,
            Err(e) if e.status.is_server_error() => return Err(e),
            _ => {
                c.execute("DELETE FROM edge_wakes WHERE host=?1", [id])?;
                return Ok(None);
            }
        };
        c.execute(
            "UPDATE edge_sends SET status='failed',payload=NULL,error='delivery_timeout'
           WHERE host=?1 AND payload IS NOT NULL AND created<=?2",
            params![id, now - DEADLINE_MS],
        )?;
        let send = loop {
            let next = c
                .query_row(
                    "SELECT id,payload,session,actor FROM edge_sends
                WHERE host=?1 AND binding=?2 AND payload IS NOT NULL ORDER BY rowid LIMIT 1",
                    params![id, binding],
                    |r| {
                        Ok((
                            Send {
                                id: r.get(0)?,
                                payload: r.get(1)?,
                                session: r.get(2)?,
                            },
                            r.get::<_, String>(3)?,
                        ))
                    },
                )
                .optional()?;
            let Some((send, auth)) = next else { break None };
            if active(c, &member, &auth)? {
                c.execute("UPDATE edge_wakes SET actor=?2 WHERE host=?1", params![id, auth])?;
                break Some(send);
            }
            c.execute("UPDATE edge_sends SET status='revoked',payload=NULL,error='session_revoked' WHERE id=?1", [send.id])?;
        };
        if send.is_none()
            && (ready.is_some() || started <= now - DEADLINE_MS || !active(c, &member, &actor)?)
        {
            c.execute("UPDATE edge_wakes SET due=NULL,lease=NULL WHERE host=?1", [id])?;
            return Ok(None);
        }
        Ok(Some(Claim {
            host,
            lease,
            hooked: hooked || manual_ingress(c, state, id)?,
            ready: ready.is_some_and(|t| t > now - WARM_MS),
            send,
        }))
    })
}

impl Claim {
    fn current(&self, c: &Connection, state: &AppState) -> Result<bool, ApiError> {
        let actor: Option<String> = c
            .query_row(
                "SELECT actor FROM edge_wakes WHERE host=?1 AND lease=?2 AND due>?3",
                params![self.host.id, self.lease, now_ms()],
                |r| r.get(0),
            )
            .optional()?;
        let Some(actor) = actor else { return Ok(false) };
        Ok(active(c, &self.host.user, &actor)?
            && personal(c, state, &self.host.user, &self.host.id)? == self.host)
    }

    async fn wake(&self, state: &AppState) -> Outcome {
        if state.host_hooks.wake.is_some() && !self.hooked {
            let Ok(request) = hooks::wake_request(state, &self.host.user, &self.host.id).await
            else {
                return Outcome::Retry;
            };
            if !state
                .db
                .with_conn(|c| self.current(c, state))
                .unwrap_or(false)
            {
                return Outcome::Gone;
            }
            let Ok(reply) = request.send().await else {
                return Outcome::Retry;
            };
            match reply.status().as_u16() {
                200 | 202 | 204 => {}
                401 | 403 | 404 | 409 => return Outcome::Rejected("wake_denied"),
                _ => return Outcome::Retry,
            }
            if !state
                .db
                .write(|c| {
                    Ok(c.execute(
                        "UPDATE edge_wakes SET hooked=1 WHERE host=?1 AND lease=?2",
                        params![self.host.id, self.lease],
                    )? == 1)
                })
                .unwrap_or(false)
            {
                return Outcome::Gone;
            }
        }
        // An idle observation can retire an old heartbeat, never a report
        // that arrived while this probe was in flight.
        let Ok(revision) = state.db.with_conn(|c| leases::revision(c, &self.host)) else {
            return Outcome::Retry;
        };
        match probe::read(state, &self.host, |c| self.current(c, state)).await {
            Ok(activity) => Outcome::Ready {
                revision,
                active: activity.keep_awake,
            },
            Err(probe::Failure::Retry) => Outcome::Retry,
            Err(probe::Failure::Stop) => Outcome::Rejected("host_unavailable"),
        }
    }

    async fn dispatch(&self, state: &AppState, send: &Send) -> Outcome {
        let Ok(mut target) =
            resolve_and_pin_outbound_url(&self.host.origin, state.allow_loopback_outbound).await
        else {
            return Outcome::Retry;
        };
        target.url.set_path("/send");
        let Ok(body) = state.signing_key.open_secret(&send.payload) else {
            return Outcome::Rejected("invalid_payload");
        };
        let Ok(token) = state.signing_key.open_secret(&self.host.encrypted) else {
            return Outcome::Rejected("invalid_owner");
        };
        let request = target
            .client
            .post(target.url)
            .bearer_auth(&token)
            .header("Content-Type", "application/json")
            .body(body);
        // The dispatch decision is serialized against offboarding after all
        // startup and DNS awaits. A retired lease cannot publish a late reply.
        let permitted = state.db.write(|c| {
            if !self.current(c, state)? || token.trim().is_empty() {
                return Ok(false);
            }
            Ok(c.execute(
                "UPDATE edge_sends SET status='dispatched'
                WHERE id=?1 AND payload IS NOT NULL AND binding=?2
                  AND NOT EXISTS(SELECT 1 FROM tokens WHERE token_hash=?3)",
                params![
                    send.id,
                    self.host.token_hash,
                    sha256_hex(token.trim().as_bytes())
                ],
            )? == 1)
        });
        if !matches!(permitted, Ok(true)) {
            return Outcome::Gone;
        }
        let Ok(mut reply) = request.send().await else {
            return Outcome::Retry;
        };
        if reply.status().is_server_error() || matches!(reply.status().as_u16(), 408 | 429) {
            return Outcome::Retry;
        }
        if reply.status() != StatusCode::OK {
            return Outcome::Rejected("host_rejected");
        }
        let mut bytes = Vec::new();
        loop {
            match reply.chunk().await {
                Ok(Some(b)) if bytes.len() + b.len() <= 65536 => bytes.extend_from_slice(&b),
                Ok(None) => break,
                Ok(Some(_)) => return Outcome::Rejected("invalid_receipt"),
                Err(_) => return Outcome::Retry,
            }
        }
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(v) if v["ok"] == true && v["session"] == send.session => Outcome::Delivered(v),
            _ => Outcome::Rejected("invalid_receipt"),
        }
    }

    fn finish(&self, state: &AppState, result: Outcome) -> Result<(), ApiError> {
        state.db.write(|c| {
            let now = now_ms();
            let id = &self.host.id;
            let attempts = c.query_row(
                "SELECT attempts FROM edge_wakes WHERE host=?1 AND lease=?2",
                params![id, self.lease],
                |r| r.get::<_, u32>(0),
            ).optional()?;
            let Some(attempts) = attempts else {
                return Ok(());
            };
            // An expired or revoked device may share an outstanding probe
            // with another device. Its stale failure must not retire the
            // other device's work, and its success cannot authorize a send.
            let result = match self.current(c, state) {
                Ok(true) => result,
                Err(err) if err.status.is_server_error() => return Err(err),
                _ => Outcome::Gone,
            };
            let mut delay = 0;
            let mut ready = None;
            let mut failures = 0;
            let mut again = false;
            match result {
                Outcome::Ready { revision, active } => {
                    if let Some(revision) = revision {
                        leases::observe(c, id, &revision, active, now)?;
                    }
                    ready = Some(now);
                }
                Outcome::Delivered(reply) => {
                    if let Some(send) = &self.send {
                        let receipt = state.signing_key.seal_secret(&reply.to_string())?;
                        c.execute(
                            "UPDATE edge_sends SET status='delivered',payload=NULL,receipt=?2
                             WHERE id=?1 AND status='dispatched'",
                            params![send.id, receipt],
                        )?;
                    }
                    ready = Some(now);
                }
                Outcome::Retry => {
                    failures = attempts + 1;
                    delay = 250_i64 << attempts.min(5);
                    again = true;
                }
                Outcome::Rejected(reason) => {
                    failures = attempts + 1;
                    if self.ready {
                        if let Some(send) = &self.send {
                            c.execute(
                                "UPDATE edge_sends SET status='failed',payload=NULL,error=?2
                               WHERE id=?1 AND payload IS NOT NULL",
                                params![send.id, reason],
                            )?;
                        }
                    } else {
                        c.execute(
                            "UPDATE edge_sends SET status='failed',payload=NULL,error=?2
                            WHERE host=?1 AND payload IS NOT NULL",
                            params![id, reason],
                        )?;
                    }
                }
                Outcome::Gone => {
                    // A stale decision can never be treated as a successful
                    // probe. Back off on a transient database failure too.
                    delay = 250;
                }
            }
            c.execute(
                "UPDATE edge_wakes SET lease=NULL,ready=?2,attempts=?3,
                due=CASE WHEN ?4 OR EXISTS(SELECT 1 FROM edge_sends WHERE host=?1 AND payload IS NOT NULL)
                    THEN ?5 END WHERE host=?1",
                params![id, ready, failures, again, now + delay],
            )?;
            Ok(())
        })
    }
}

async fn work(state: AppState, job: Claim) -> Result<(), ApiError> {
    let outcome = tokio::time::timeout(Duration::from_secs(55), async {
        match &job.send {
            Some(send) if job.ready => job.dispatch(&state, send).await,
            _ => job.wake(&state).await,
        }
    })
    .await
    .unwrap_or(Outcome::Retry);
    job.finish(&state, outcome)
}

pub(crate) async fn run(state: AppState) {
    let mut jobs = JoinSet::new();
    loop {
        let due = state.db.with_conn(|c| {
            let mut query =
                c.prepare_cached("SELECT host FROM edge_wakes WHERE due<=?1 ORDER BY due")?;
            let rows = query.query_map([now_ms()], |r| r.get::<_, String>(0))?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        });
        match due {
            Ok(ids) => {
                for id in ids {
                    match claim(&state, &id) {
                        Ok(Some(job)) => {
                            jobs.spawn(work(state.clone(), job));
                        }
                        Ok(None) => {}
                        Err(_) => eprintln!("could not claim managed wake"),
                    }
                }
            }
            Err(_) => eprintln!("could not read managed wake queue"),
        }
        tokio::select! {
            _ = state.edge_work.notified() => {},
            _ = tokio::time::sleep(Duration::from_millis(500)) => {},
            result = jobs.join_next(), if !jobs.is_empty() => {
                if !matches!(result, Some(Ok(Ok(())))) {
                    eprintln!("managed wake worker failed");
                }
            },
        }
    }
}
