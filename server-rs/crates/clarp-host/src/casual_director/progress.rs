//! Deterministic per-session progress-heartbeat timer for long-running busy `View::Casual` turns.
//!
//! Pure timer + activity Physics (zero English heuristics): when a busy turn runs longer than the
//! quiet interval since the last user-visible message, enqueues a read-only `progress_check` for
//! the `ConversationDirector`. A check is an occasion to tell news, not a reason to: how long a turn
//! has run is none, and only what the model declares to be news is told
//! ([`super::policy::settle_progress`]). The
//! agent writes a composed update only if, in that same step, the turn and the tools it speaks of
//! still run and the user has said and been told nothing since ([`AsSeen`]).

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use clarp_actor::{AsSeen, Progress};

use crate::edge::App;
use crate::fleet::Member;

use super::actions::parse_director_decision;
use super::policy::settle_progress;
use super::progress_dedup::{
    EmittedProgress, duplicate_progress_reason, next_check_cooldown, normalize_progress_text,
    worker_progress_fingerprint,
};
use super::snapshot::for_the_chat;
use super::{
    DIRECTOR_TIMEOUT, Desk, DirectorEvent, SYSTEM_PROMPT, Trace, build_reading_for_target,
    collect_snapshot, emit_trace_raw, is_casual, run_director_read, urgent_kind_name,
};

const DEFAULT_PROGRESS_INTERVAL_MS: u64 = 20_000;

pub(super) fn compact_tail(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut start = text.len().saturating_sub(max_bytes);
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_owned()
}

pub(super) fn capture_git_status(cwd: &Path) -> String {
    clarp_child::command("git")
        .args(["status", "--short"])
        .current_dir(cwd)
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .unwrap_or_default()
}

#[derive(Debug, Clone)]
pub(super) struct WatchState {
    pub(super) turn_id: u64,
    pub(super) last_visible: Instant,
    pub(super) last_check: Instant,
    pub(super) emitted_progress: Option<EmittedProgress>,
}

impl Desk {
    /// Resets the progress-heartbeat quiet timer whenever a user-visible message is admitted or
    /// emitted for this agent.
    pub(crate) fn note_visible(&self, agent_id: &str) {
        let now = Instant::now();
        let mut watched = self
            .watched_turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(state) = watched.get_mut(agent_id) {
            state.last_visible = now;
            state.last_check = now;
        }
    }

    fn note_check(&self, agent_id: &str, turn_id: u64) {
        let mut watched = self
            .watched_turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(state) = watched.get_mut(agent_id)
            && state.turn_id == turn_id
        {
            state.last_check = Instant::now();
        }
    }

    fn last_emitted_progress(&self, agent_id: &str, turn_id: u64) -> Option<EmittedProgress> {
        let watched = self
            .watched_turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        watched
            .get(agent_id)
            .filter(|state| state.turn_id == turn_id)
            .and_then(|state| state.emitted_progress.clone())
    }

    fn note_progress_emitted(
        &self,
        agent_id: &str,
        turn_id: u64,
        tool_count: u64,
        worker_fingerprint: u64,
        normalized_text: String,
    ) {
        let now = Instant::now();
        let mut watched = self
            .watched_turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(state) = watched.get_mut(agent_id)
            && state.turn_id == turn_id
        {
            let unchanged_pings = match state.emitted_progress.as_ref() {
                Some(prev) if prev.worker_fingerprint == worker_fingerprint => {
                    prev.unchanged_pings.saturating_add(1)
                }
                _ => 0,
            };
            state.last_visible = now;
            state.last_check = now;
            state.emitted_progress = Some(EmittedProgress {
                emitted_at: now,
                tool_count,
                worker_fingerprint,
                normalized_text,
                unchanged_pings,
            });
        }
    }

    /// Starts a pure deterministic progress-heartbeat timer for a busy `View::Casual` turn.
    /// Idempotent per `(agent_id, turn_id)`: at most one watcher runs for a given live turn.
    pub(crate) fn watch_turn(&self, app: App, member: Arc<Member>, turn_id: u64) {
        let agent_id = member.record.agent_id.clone();
        let started_at = Instant::now();
        {
            let mut watched = self
                .watched_turns
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if watched
                .get(&agent_id)
                .is_some_and(|state| state.turn_id == turn_id)
            {
                return;
            }
            watched.insert(
                agent_id.clone(),
                WatchState {
                    turn_id,
                    last_visible: started_at,
                    last_check: started_at,
                    emitted_progress: None,
                },
            );
        }
        // Pre-warm the strictly read-only Codex app-server and an idle read-only thread in the
        // background whenever the effective front-desk Director runs on unbound Codex, so the
        // first busy direct question pays zero cold CLI boot overhead.
        let director_target = super::config::DirectorTarget::from_env(
            &member.record.backend,
            &member.record.model,
            member.record.bound(),
        );
        if director_target.backend == "codex" && !member.record.bound() {
            let warm_app = app.clone();
            let warm_agent = agent_id.clone();
            let warm_model = director_target.model;
            tokio::spawn(async move {
                warm_app
                    .casual_director
                    .codex_warm
                    .prewarm(&warm_app, &warm_agent, warm_model.as_deref(), SYSTEM_PROMPT)
                    .await;
            });
        }
        let interval = progress_heartbeat_interval();
        let recheck_cooldown = (interval / 2).max(Duration::from_millis(50));
        let poll_step = (interval / 4).clamp(Duration::from_millis(50), Duration::from_secs(2));
        tokio::spawn(async move {
            let (mut last_revision, mut last_tools) = {
                let initial_view = member.agent.view();
                let initial_status = &initial_view.status;
                (
                    initial_status.head_revision,
                    initial_status
                        .live
                        .as_ref()
                        .map_or(0, |live| live.tool_count),
                )
            };
            let mut seq = 0u64;
            loop {
                tokio::time::sleep(poll_step).await;
                if !is_casual(&app, &member) {
                    break;
                }
                let view = member.agent.view();
                let status = &view.status;
                let Some(live) = status.live.as_ref() else {
                    break;
                };
                if live.turn.0 != turn_id {
                    break;
                }
                // Another agent's hidden turn is no news to the user, who never asked for it.
                if !for_the_chat(&member, live) {
                    continue;
                }
                let state = {
                    let watched = app
                        .casual_director
                        .watched_turns
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    match watched.get(&agent_id) {
                        Some(state) if state.turn_id == turn_id => state.clone(),
                        _ => break,
                    }
                };
                let required_cooldown = next_check_cooldown(
                    state.emitted_progress.as_ref(),
                    u64::from(live.tool_count),
                    interval,
                );
                if state.last_visible.elapsed() < required_cooldown
                    || state.last_check.elapsed() < recheck_cooldown
                {
                    continue;
                }
                if app.casual_director.has_in_flight_user(&agent_id) {
                    continue;
                }
                let has_new_activity =
                    status.head_revision > last_revision || live.tool_count > last_tools;
                let long_quiet =
                    state.last_visible.elapsed() >= required_cooldown.saturating_mul(2);
                if !has_new_activity && !long_quiet {
                    continue;
                }
                last_tools = live.tool_count;
                seq += 1;
                app.casual_director.note_check(&agent_id, turn_id);
                let trace_id = live.trace_id.clone();
                let elapsed_secs = started_at.elapsed().as_secs();
                let tool_count = u64::from(live.tool_count);
                process_progress_check(
                    app.clone(),
                    Arc::clone(&member),
                    turn_id,
                    trace_id,
                    elapsed_secs,
                    tool_count,
                    seq,
                    interval,
                )
                .await;
                // Refresh revision/tool watermarks after a progress check so our own emitted
                // `casual_reply` does not masquerade as fresh worker activity on the next tick.
                let after = member.agent.view();
                last_revision = after.status.head_revision;
                if let Some(after_live) = after.status.live.as_ref().filter(|l| l.turn.0 == turn_id)
                {
                    last_tools = after_live.tool_count;
                }
            }
            {
                let mut watched = app
                    .casual_director
                    .watched_turns
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if watched
                    .get(&agent_id)
                    .is_some_and(|state| state.turn_id == turn_id)
                {
                    watched.remove(&agent_id);
                }
            }
            app.casual_director.codex_warm.evict_agent(&agent_id).await;
        });
    }
}

fn progress_heartbeat_interval() -> Duration {
    std::env::var("CLARP_CASUAL_PROGRESS_INTERVAL_MS")
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|ms| *ms >= 50)
        .map_or_else(
            || Duration::from_millis(DEFAULT_PROGRESS_INTERVAL_MS),
            Duration::from_millis,
        )
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn process_progress_check(
    app: App,
    member: Arc<Member>,
    turn_id: u64,
    trace_id: Option<String>,
    elapsed_secs: u64,
    tool_count: u64,
    seq: u64,
    interval: Duration,
) {
    let started = Instant::now();
    if !is_casual(&app, &member) {
        return;
    }
    let view = member.agent.view();
    let Some(live) = view.status.live.as_ref().filter(|l| l.turn.0 == turn_id) else {
        return;
    };
    let seen = AsSeen {
        turn: live.turn,
        tools: live.tools.iter().map(|tool| tool.id.clone()).collect(),
        head_revision: view.status.head_revision,
    };
    let snapshot = collect_snapshot(&member, live, false).await;
    let worker_steerable = snapshot.worker.worker_steerable;
    let fingerprint = worker_progress_fingerprint(&snapshot);
    let event = DirectorEvent::ProgressCheck {
        mode: "progress_check",
        elapsed_secs,
        tool_count,
    };
    let target = super::config::DirectorTarget::from_env(
        &member.record.backend,
        &member.record.model,
        member.record.bound(),
    );
    let reading = build_reading_for_target(&snapshot, &event, &target);
    let decided = run_director_read(&app, &member, &target, &reading, DIRECTOR_TIMEOUT)
        .await
        .and_then(|raw| parse_director_decision(&raw));
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let synthetic_client_id = format!("progress-{turn_id}-{seq}");
    // Of where the chat stood, so that a Host started again does not use an id a second time.
    let reply_id = format!("director-progress-{turn_id}-{}", seen.head_revision);

    let tell = |decision: &str, mode: Option<&str>, detail: Option<&str>| {
        emit_trace_raw(
            &app,
            &member,
            &synthetic_client_id,
            trace_id.as_deref().unwrap_or(""),
            Trace {
                turn_id: Some(turn_id),
                worker_steerable,
                decision,
                mode,
                degraded_from: None,
                detail,
                elapsed_ms,
            },
        );
    };
    let (text, kind) = match decided.map(settle_progress) {
        Ok(Ok(news)) => news,
        Ok(Err((held, why))) => {
            tell(held, None, Some(&why));
            return;
        }
        Err(why) => {
            tell("progress_error", None, Some(&why));
            return;
        }
    };
    let mode = Some(urgent_kind_name(kind));
    let previous = app
        .casual_director
        .last_emitted_progress(&member.record.agent_id, turn_id);
    if let Some(reason) = duplicate_progress_reason(
        previous.as_ref(),
        &text,
        fingerprint,
        interval,
        Instant::now(),
    ) {
        tell("progress_suppressed_duplicate", mode, Some(reason));
        return;
    }
    // A message of the user's that came as this check began was seen with it, and is answered
    // before anything else is said. One that comes later is found by the agent itself, which
    // looks and writes in one step.
    if app
        .casual_director
        .has_in_flight_user(&member.record.agent_id)
    {
        tell(
            "progress_dropped_stale",
            mode,
            Some("newer_visible_message"),
        );
        return;
    }
    let normalized = normalize_progress_text(&text);
    match member
        .agent
        .casual_progress(reply_id, text, trace_id.clone(), seen)
        .await
    {
        Ok(Progress::Said) => {
            app.casual_director.note_progress_emitted(
                &member.record.agent_id,
                turn_id,
                tool_count,
                fingerprint,
                normalized,
            );
            tell("progress_surface_urgent", mode, None);
        }
        Ok(Progress::Stale(why)) => tell("progress_dropped_stale", mode, Some(why)),
        // Not in the chat, so it is not held against the next check that has the same news.
        Ok(Progress::IdTaken) => tell("progress_error", mode, Some("its id was taken")),
        Err(why) => tell("progress_error", mode, Some(&why.0)),
    }
}
