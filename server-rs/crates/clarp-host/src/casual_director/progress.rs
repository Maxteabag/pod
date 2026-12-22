//! Deterministic per-session progress-heartbeat timer for long-running busy `View::Casual` turns.
//!
//! Pure timer + activity Physics (zero English heuristics): when a busy turn runs longer than the
//! quiet interval since the last user-visible message, enqueues a read-only `progress_check` for
//! the `ConversationDirector`. A `hold_silent` decision does not reset the user-visible clock, so
//! long-running turns reliably surface an interim milestone well before 90 seconds.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::edge::App;
use crate::fleet::Member;

use super::actions::{DirectorAction, parse_director_action};
use super::{
    DIRECTOR_TIMEOUT, Desk, DirectorEvent, Trace, build_reading, collect_snapshot, emit_trace_raw,
    is_casual, urgent_kind_name,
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

#[derive(Debug, Clone, Copy)]
pub(super) struct WatchState {
    pub(super) turn_id: u64,
    pub(super) last_visible: Instant,
    pub(super) last_check: Instant,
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
                },
            );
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
                let state = {
                    let watched = app
                        .casual_director
                        .watched_turns
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    match watched.get(&agent_id) {
                        Some(state) if state.turn_id == turn_id => *state,
                        _ => break,
                    }
                };
                if state.last_visible.elapsed() < interval
                    || state.last_check.elapsed() < recheck_cooldown
                {
                    continue;
                }
                if app.casual_director.has_in_flight_user(&agent_id) {
                    continue;
                }
                let has_new_activity =
                    status.head_revision > last_revision || live.tool_count > last_tools;
                let long_quiet = state.last_visible.elapsed() >= interval.saturating_mul(2);
                if !has_new_activity && !long_quiet {
                    continue;
                }
                last_revision = status.head_revision;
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
                )
                .await;
            }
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

pub(super) async fn process_progress_check(
    app: App,
    member: Arc<Member>,
    turn_id: u64,
    trace_id: Option<String>,
    elapsed_secs: u64,
    tool_count: u64,
    seq: u64,
) {
    let started = Instant::now();
    if !is_casual(&app, &member) {
        return;
    }
    let view = member.agent.view();
    let Some(live) = view.status.live.as_ref().filter(|l| l.turn.0 == turn_id) else {
        return;
    };
    let live_message_id = live.message_id.clone();
    let worker_steerable = member
        .agent
        .queue()
        .await
        .map(|(_, state)| state.steerable)
        .unwrap_or(false);
    let snapshot = collect_snapshot(
        &member,
        turn_id,
        &live_message_id,
        worker_steerable,
        tool_count,
        false,
    )
    .await;
    let event = DirectorEvent::ProgressCheck {
        mode: "progress_check",
        elapsed_secs,
        tool_count,
    };
    let reading = build_reading(&snapshot, &event);
    let decided = crate::once::read_on(&app, &member.record.backend, &reading, DIRECTOR_TIMEOUT)
        .await
        .map_err(|why| why.words())
        .and_then(|raw| parse_director_action(&raw));
    let elapsed_ms = started.elapsed().as_millis() as u64;
    // Re-check that the turn is still live before emitting an interim progress update.
    if !member
        .agent
        .view()
        .status
        .live
        .as_ref()
        .is_some_and(|l| l.turn.0 == turn_id)
    {
        return;
    }
    let synthetic_client_id = format!("progress-{turn_id}-{seq}");
    let reply_id = format!("director-progress-{turn_id}-{seq}");
    match decided {
        Ok(DirectorAction::SurfaceUrgent { text, kind }) => {
            app.casual_director.note_visible(&member.record.agent_id);
            emit_trace_raw(
                &app,
                &member,
                &synthetic_client_id,
                trace_id.as_deref().unwrap_or(""),
                Trace {
                    turn_id: Some(turn_id),
                    worker_steerable,
                    decision: "progress_surface_urgent",
                    mode: Some(urgent_kind_name(kind)),
                    degraded_from: None,
                    detail: None,
                    elapsed_ms,
                },
            );
            let _ = member.agent.casual_reply(reply_id, text, trace_id).await;
        }
        Ok(DirectorAction::ReplyNow { text }) => {
            app.casual_director.note_visible(&member.record.agent_id);
            emit_trace_raw(
                &app,
                &member,
                &synthetic_client_id,
                trace_id.as_deref().unwrap_or(""),
                Trace {
                    turn_id: Some(turn_id),
                    worker_steerable,
                    decision: "progress_reply_now",
                    mode: None,
                    degraded_from: None,
                    detail: None,
                    elapsed_ms,
                },
            );
            let _ = member.agent.casual_reply(reply_id, text, trace_id).await;
        }
        Ok(DirectorAction::HoldSilent { reason }) => {
            emit_trace_raw(
                &app,
                &member,
                &synthetic_client_id,
                trace_id.as_deref().unwrap_or(""),
                Trace {
                    turn_id: Some(turn_id),
                    worker_steerable,
                    decision: "progress_hold_silent",
                    mode: None,
                    degraded_from: None,
                    detail: Some(&reason),
                    elapsed_ms,
                },
            );
        }
        Ok(DirectorAction::SteerOrPivot { .. }) => {
            // Progress checks are strictly read-only and never steer or cancel the worker.
            emit_trace_raw(
                &app,
                &member,
                &synthetic_client_id,
                trace_id.as_deref().unwrap_or(""),
                Trace {
                    turn_id: Some(turn_id),
                    worker_steerable,
                    decision: "progress_ignored_steer",
                    mode: None,
                    degraded_from: None,
                    detail: None,
                    elapsed_ms,
                },
            );
        }
        Err(why) => {
            emit_trace_raw(
                &app,
                &member,
                &synthetic_client_id,
                trace_id.as_deref().unwrap_or(""),
                Trace {
                    turn_id: Some(turn_id),
                    worker_steerable,
                    decision: "progress_error",
                    mode: None,
                    degraded_from: None,
                    detail: Some(&why),
                    elapsed_ms,
                },
            );
        }
    }
}
