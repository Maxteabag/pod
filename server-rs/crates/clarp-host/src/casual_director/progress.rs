//! Deterministic per-session progress-heartbeat timer for long-running busy `View::Casual` turns.
//!
//! Pure timer + activity Physics (zero English heuristics): when a busy turn runs longer than the
//! quiet interval since the last user-visible message, enqueues a read-only `progress_check` for
//! the `ConversationDirector`. A `hold_silent` decision does not reset the user-visible clock, so
//! long-running turns reliably surface an interim milestone well before 90 seconds. Before
//! emitting any composed progress update, live worker and running-tool liveness are re-checked so
//! stale "still running" messages are dropped whenever the turn or a running child exits in flight.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::edge::App;
use crate::fleet::Member;

use super::actions::{DirectorAction, parse_director_action};
use super::progress_dedup::{
    EmittedProgress, duplicate_progress_reason, next_check_cooldown, normalize_progress_text,
    worker_progress_fingerprint,
};
use super::snapshot::format_live_tool;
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

    fn has_visible_since(&self, agent_id: &str, turn_id: u64, since: Instant) -> bool {
        let watched = self
            .watched_turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        watched
            .get(agent_id)
            .is_some_and(|state| state.turn_id == turn_id && state.last_visible > since)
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

/// Returns `Some(reason)` if a progress update composed from `before_running_tool_ids` is now stale
/// because the turn ended, is lingering, any previously-running tool exited, or a newer visible
/// message already landed.
pub(super) fn stale_progress_reason(
    status: &clarp_actor::Status,
    turn_id: u64,
    before_running_tool_ids: &[String],
    newer_visible: bool,
) -> Option<&'static str> {
    if status
        .lingering_turn
        .is_some_and(|lingering| lingering.0 == turn_id)
    {
        return Some("turn_lingering");
    }
    let Some(after_live) = status.live.as_ref().filter(|l| l.turn.0 == turn_id) else {
        return Some("turn_ended");
    };
    if before_running_tool_ids
        .iter()
        .any(|id| !after_live.tools.iter().any(|tool| &tool.id == id))
    {
        return Some("running_tool_exited");
    }
    if newer_visible {
        return Some("newer_visible_message");
    }
    None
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
    let live_message_id = live.message_id.clone();
    let before_running_tool_ids: Vec<String> = live.tools.iter().map(|t| t.id.clone()).collect();
    let running_tools: Vec<String> = live.tools.iter().map(format_live_tool).collect();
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
        running_tools,
        false,
    )
    .await;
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
        .and_then(|raw| parse_director_action(&raw));
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let synthetic_client_id = format!("progress-{turn_id}-{seq}");
    let reply_id = format!("director-progress-{turn_id}-{seq}");

    // Re-check live turn, lingering state, and running-tool liveness right before emitting so we
    // NEVER emit a stale "still running" update after a child process or turn has exited.
    let after_view = member.agent.view();
    let newer_visible =
        app.casual_director
            .has_visible_since(&member.record.agent_id, turn_id, started);
    if let Some(reason) = stale_progress_reason(
        &after_view.status,
        turn_id,
        &before_running_tool_ids,
        newer_visible,
    ) {
        emit_trace_raw(
            &app,
            &member,
            &synthetic_client_id,
            trace_id.as_deref().unwrap_or(""),
            Trace {
                turn_id: Some(turn_id),
                worker_steerable,
                decision: "progress_dropped_stale",
                mode: None,
                degraded_from: None,
                detail: Some(reason),
                elapsed_ms,
            },
        );
        return;
    }

    let previous = app
        .casual_director
        .last_emitted_progress(&member.record.agent_id, turn_id);
    let now = Instant::now();

    match decided {
        Ok(DirectorAction::SurfaceUrgent { text, kind }) => {
            if let Some(reason) =
                duplicate_progress_reason(previous.as_ref(), &text, fingerprint, interval, now)
            {
                emit_trace_raw(
                    &app,
                    &member,
                    &synthetic_client_id,
                    trace_id.as_deref().unwrap_or(""),
                    Trace {
                        turn_id: Some(turn_id),
                        worker_steerable,
                        decision: "progress_suppressed_duplicate",
                        mode: Some(urgent_kind_name(kind)),
                        degraded_from: None,
                        detail: Some(reason),
                        elapsed_ms,
                    },
                );
                return;
            }
            app.casual_director.note_progress_emitted(
                &member.record.agent_id,
                turn_id,
                tool_count,
                fingerprint,
                normalize_progress_text(&text),
            );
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
            if let Some(reason) =
                duplicate_progress_reason(previous.as_ref(), &text, fingerprint, interval, now)
            {
                emit_trace_raw(
                    &app,
                    &member,
                    &synthetic_client_id,
                    trace_id.as_deref().unwrap_or(""),
                    Trace {
                        turn_id: Some(turn_id),
                        worker_steerable,
                        decision: "progress_suppressed_duplicate",
                        mode: None,
                        degraded_from: None,
                        detail: Some(reason),
                        elapsed_ms,
                    },
                );
                return;
            }
            app.casual_director.note_progress_emitted(
                &member.record.agent_id,
                turn_id,
                tool_count,
                fingerprint,
                normalize_progress_text(&text),
            );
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

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use clarp_actor::{LiveStatus, LiveTool, Status};
    use clarp_kernel::turn::{Activity, Origin, TurnId};

    fn status_with_tools(turn: u64, tool_ids: &[&str]) -> Status {
        Status {
            moved: None,
            live: Some(LiveStatus {
                turn: TurnId(turn),
                message_id: "u-1".into(),
                client_id: "1".into(),
                trace_id: Some("t-1".into()),
                origin: Origin::User,
                from_queue: false,
                starting: false,
                activity: Activity::Tool {
                    name: "Bash".into(),
                },
                started_at_ms: 0,
                moved_at_ms: 0,
                tool_count: tool_ids.len() as u32,
                tools: tool_ids
                    .iter()
                    .map(|id| LiveTool {
                        id: (*id).to_owned(),
                        name: "Bash".into(),
                        category: "command",
                        label: "Bash".into(),
                        action: "run".into(),
                        summary: "python3 replay.py".into(),
                        file_path: String::new(),
                        started_at_ms: 0,
                    })
                    .collect(),
                stopping: false,
                parked: None,
                handoff_retry: None,
                held_for_an_account: false,
                waits_for_its_model: None,
                failed_attempts: 0,
                waits_for_the_network: false,
                network_retry_at_ms: None,
            }),
            lingering_turn: None,
            last: None,
            interrupted_since_ms: None,
            waiting: Vec::new(),
            queue_depth: 0,
            listed_queue_depth: 0,
            paused: false,
            queue_revision: 0,
            stop_generation: 0,
            head_revision: 1,
            backend_session: None,
            label: String::new(),
            label_at_ms: None,
            resting: None,
            context_tokens: None,
            last_compaction: None,
            completed_at_ms: None,
            answered_by: None,
            arrived: false,
            note: None,
        }
    }

    #[test]
    fn stale_progress_drops_when_running_tool_exits_or_turn_ends() {
        let before = vec!["cmd_1".to_owned()];
        // Still running: not stale.
        let running = status_with_tools(7, &["cmd_1"]);
        assert_eq!(stale_progress_reason(&running, 7, &before, false), None);

        // Child tool exited while turn is still live: MUST drop as stale!
        let exited_tool = status_with_tools(7, &[]);
        assert_eq!(
            stale_progress_reason(&exited_tool, 7, &before, false),
            Some("running_tool_exited")
        );

        // Turn lingering after exit: MUST drop as stale!
        let mut lingering = status_with_tools(7, &["cmd_1"]);
        lingering.lingering_turn = Some(TurnId(7));
        assert_eq!(
            stale_progress_reason(&lingering, 7, &before, false),
            Some("turn_lingering")
        );

        // Turn ended: MUST drop as stale!
        let mut ended = status_with_tools(7, &[]);
        ended.live = None;
        assert_eq!(
            stale_progress_reason(&ended, 7, &before, false),
            Some("turn_ended")
        );

        // Newer visible message arrived in flight: MUST drop as stale!
        assert_eq!(
            stale_progress_reason(&running, 7, &before, true),
            Some("newer_visible_message")
        );
    }
}
