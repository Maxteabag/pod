//! Periodic, idle-triggered, and owner-requested Intentions hygiene sweeps.
//!
//! Runs through the real Pod-Agent Intentions Janitor (`clarp-intentions-janitor`)
//! with full tool access (shell, git, filesystem, full chat history, `pod-status-fork`,
//! `pod-sub-agent`, and `pod-admin intention ...`) and zero hard-coded Rust veto rules.
//! The timer alone passes over a sweep with nothing new to look at, for six hours at most.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use axum::{
    Extension, Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::post,
};
use clarp_intentions::model::TrackedIntentionRecord;
use clarp_intentions::store::{lock_store, try_load_tracked_records};
use clarp_protocol::module_policy::Hook;
use serde_json::{Value, json};

use super::super::root;
use super::{agent, open, shown, trigger_prompt};
use crate::edge::{ApiError, App, Principal};
use crate::features::package_control::{may_change, record, runtime_config};
use crate::fleet::Member;

const ID: &str = "hygiene";

/// How long the timer may go without a sweep while nothing changes: what the Host cannot see
/// (a repository, a deployment, time passing) can still settle an intention.
const UNCHANGED_AT_MOST_MS: i64 = 6 * 60 * 60 * 1_000;

/// What a sweep had to go on: its instructions, and each open intention with when it was last
/// written and when its owner or a helper last did anything.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Seen {
    asked_as: (String, String),
    open: Vec<(String, i64, i64)>,
}

/// Whether a sweep on the timer would find just what the last finished one found.
fn nothing_new(last: Option<&(i64, Seen)>, now_ms: i64, seen: &Seen) -> bool {
    last.is_some_and(|(at, before)| {
        before == seen && now_ms.saturating_sub(*at) < UNCHANGED_AT_MOST_MS
    })
}

/// Single-flight hygiene coordinator. Concurrent triggers coalesce into at most
/// one follow-up sweep so periodic, idle, and manual runs never pile up duplicates.
#[derive(Default)]
pub(in crate::features::intentions) struct Worker {
    running: tokio::sync::Mutex<()>,
    pending: AtomicBool,
    /// When the last finished sweep began, and what it had to go on.
    last: Mutex<Option<(i64, Seen)>>,
}

impl Worker {
    pub(in crate::features::intentions) fn routes(self: &Arc<Self>) -> Router<App> {
        let worker = self.clone();
        Router::new().route(
            "/modules/intentions/janitors/hygiene/run",
            post(
                move |State(app): State<App>,
                      Extension(by): Extension<Principal>,
                      headers: HeaderMap| async move {
                    may_change(&app, &by, &headers, "run intentions/hygiene").await?;
                    if runtime_config(&app, "intentions", ID).is_none() {
                        return Err(ApiError::new(StatusCode::CONFLICT, "Hygiene disabled"));
                    }
                    let worker = worker.clone();
                    tokio::spawn(async move { worker.trigger(&app, "manual").await });
                    Ok((StatusCode::ACCEPTED, Json(json!({"accepted": true}))))
                },
            ),
        )
    }

    pub(in crate::features::intentions) async fn periodic(self: Arc<Self>, app: App) {
        let mut last = Instant::now();
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            if let Some((cfg, _)) = runtime_config(&app, "intentions", ID)
                && matches!(cfg.hook, Hook::Interval)
                && last.elapsed().as_secs() >= cfg.interval_seconds
            {
                self.trigger(&app, "interval").await;
                last = Instant::now();
            }
        }
    }

    /// Triggers a hygiene sweep with single-flight anti-reentrancy. If a sweep is
    /// already running, records one coalesced pending follow-up and returns immediately.
    pub(in crate::features::intentions) async fn trigger(&self, app: &App, source: &str) {
        let Ok(_guard) = self.running.try_lock() else {
            self.pending.store(true, Ordering::SeqCst);
            return;
        };
        let mut current_source = source;
        loop {
            self.pending.store(false, Ordering::SeqCst);
            self.run_once(app, current_source).await;
            if !self.pending.swap(false, Ordering::SeqCst) {
                break;
            }
            current_source = "coalesced";
        }
    }

    async fn run_once(&self, app: &App, source: &str) {
        let Some((cfg, _)) = runtime_config(app, "intentions", ID) else {
            return;
        };
        let now_ms = app.clock.now_ms();
        let records = {
            let _lock = lock_store();
            match try_load_tracked_records(&root(app), now_ms) {
                Ok(records) => records,
                Err(_) => {
                    record(
                        app,
                        "intentions",
                        ID,
                        "error",
                        Some(0),
                        0,
                        Some("intention_read_failed"),
                    );
                    return;
                }
            }
        };

        let directory = app.fleet.directory();
        let open: Vec<&TrackedIntentionRecord> = records
            .iter()
            .filter(|r| {
                !r.owner_session.is_empty()
                    && open(r, &r.owner_session)
                    && directory
                        .by_session(&r.owner_session)
                        .is_some_and(|m| eligible(m))
            })
            .collect();

        if open.is_empty() {
            record(
                app,
                "intentions",
                ID,
                "skipped",
                Some(0),
                0,
                Some("no_open_intentions"),
            );
            return;
        }

        let seen = Seen {
            asked_as: (cfg.prompt.clone(), cfg.model.clone()),
            open: open
                .iter()
                .map(|r| {
                    let active = std::iter::once(&r.owner_session)
                        .chain(&r.worker_sessions)
                        .filter_map(|session| directory.by_session(session))
                        .map(|member| member.agent.view().last_activity_ms)
                        .max();
                    (r.id.clone(), r.updated_at, active.unwrap_or_default())
                })
                .collect(),
        };
        if source == "interval" && nothing_new(self.last().as_ref(), now_ms, &seen) {
            record(
                app,
                "intentions",
                ID,
                "skipped",
                Some(0),
                0,
                Some("unchanged"),
            );
            return;
        }

        let open_items: Vec<Value> = open
            .iter()
            .map(|r| summarize_open(r, directory.by_session(&r.owner_session), now_ms))
            .collect();
        let prompt = build_hygiene_prompt(&cfg.prompt, source, &open_items);
        let receipt = agent::run_trigger(app, ID, prompt, &cfg.model).await;
        record(
            app,
            "intentions",
            ID,
            receipt.outcome,
            receipt.tokens,
            receipt.latency_ms,
            receipt.reason.as_deref(),
        );
        if receipt.outcome == "completed" {
            *self.last() = Some((now_ms, seen));
        }
    }

    fn last(&self) -> std::sync::MutexGuard<'_, Option<(i64, Seen)>> {
        self.last.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn eligible(member: &Member) -> bool {
    let chat = &member.record;
    chat.deleted_at_ms.is_none()
        && chat.archived_at_ms.is_none()
        && !chat.is_janitor
        && !chat.is_oracle_internal
        && !chat.bound()
        && member.agent.view().status.moved.is_none()
}

fn summarize_open(r: &TrackedIntentionRecord, member: Option<&Arc<Member>>, now_ms: i64) -> Value {
    let age_minutes = now_ms.saturating_sub(r.updated_at).max(0) / 60_000;
    let prompts: Vec<_> = r
        .prompt_entries
        .iter()
        .map(|p| shown(&p.text, 4000))
        .collect();
    json!({
        "id": r.id,
        "kind": r.kind,
        "status": r.status,
        "owner_session": r.owner_session,
        "owner_name": member.map(|m| m.record.persona.as_str()).unwrap_or(&r.owner_name),
        "owner_cwd": member.map(|m| m.record.cwd.as_str()).unwrap_or(""),
        "worker_sessions": r.worker_sessions,
        "title": shown(&r.title, 240),
        "summary": shown(&r.summary, 4000),
        "updated_age_minutes": age_minutes,
        "prompts": prompts,
    })
}

fn build_hygiene_prompt(instructions: &str, source: &str, open_items: &[Value]) -> String {
    trigger_prompt(
        instructions,
        include_str!("../hygiene-trigger.txt"),
        &[("{source}", source)],
        &json!({
            "trigger": source,
            "open_intentions_count": open_items.len(),
            "open_intentions": open_items,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_timer_passes_over_only_an_unchanged_list_and_not_for_long() {
        let seen = |updated, active| Seen {
            asked_as: ("Keep the list.".into(), String::new()),
            open: vec![("int-1".into(), updated, active)],
        };
        let last = Some((1_000, seen(5, 7)));
        let passes = |now, seen: Seen| nothing_new(last.as_ref(), now, &seen);
        assert!(passes(2_000, seen(5, 7)));
        assert!(!passes(2_000, seen(6, 7)), "written on");
        assert!(!passes(2_000, seen(5, 8)), "its chat went on");
        assert!(!passes(1_000 + UNCHANGED_AT_MOST_MS, seen(5, 7)));
        assert!(!nothing_new(None, 2_000, &seen(5, 7)), "never swept");
        let mut told = seen(5, 7);
        told.asked_as.0 = "Close what is done.".into();
        assert!(!passes(2_000, told), "new instructions");
    }
}
