//! When the front desk looks at the running work by itself, and what becomes of what it says.
//!
//! The first look comes after a quiet while. Whether there is something to tell is the model's
//! to say, with its earlier updates and their age before it, and so is when to look next: the
//! Host only keeps the time. An update is written only if, in that same step, the turn and the
//! tools it speaks of still run and the user has said and been told nothing since ([`AsSeen`]).

use std::sync::Arc;
use std::time::{Duration, Instant};

use clarp_actor::{AsSeen, Progress};
use serde_json::json;

use crate::edge::App;
use crate::fleet::Member;

use super::decision::{PROGRESS_SCHEMA, update};
use super::reader::{Question, Reader};
use super::snapshot::for_the_chat;
use super::{Desk, Trace, emit_trace_raw, is_casual};

/// How long the chat is quiet before the first look.
const FIRST_LOOK_MS: u64 = 20_000;
/// The longest the front desk can put a look off: it may misjudge how long work takes.
const LATEST_LOOK: Duration = Duration::from_secs(60 * 60);

#[derive(Debug, Clone, Copy)]
pub(super) struct WatchState {
    turn_id: u64,
    /// When the user last saw something, or the front desk last looked.
    since: Instant,
    /// How long after that it looks.
    wait: Duration,
}

impl Desk {
    fn watched<T>(
        &self,
        agent_id: &str,
        turn_id: Option<u64>,
        with: impl FnOnce(&mut WatchState) -> T,
    ) -> Option<T> {
        self.watched_turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(agent_id)
            .filter(|state| turn_id.is_none_or(|turn| state.turn_id == turn))
            .map(with)
    }

    /// The user wrote, or read something new: the quiet begins again.
    pub(crate) fn note_visible(&self, agent_id: &str) {
        self.watched(agent_id, None, |state| state.since = Instant::now());
    }

    /// Watches a busy turn of a casual chat. At most one watcher runs for a turn.
    pub(crate) fn watch_turn(&self, app: App, member: Arc<Member>, turn_id: u64) {
        let agent_id = member.record.agent_id.clone();
        let first_look = first_look();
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
            let state = WatchState {
                turn_id,
                since: Instant::now(),
                wait: first_look,
            };
            watched.insert(agent_id.clone(), state);
        }
        let poll = (first_look / 4).clamp(Duration::from_millis(50), Duration::from_secs(2));
        tokio::spawn(async move {
            let desk = Arc::clone(&app.casual_director);
            loop {
                tokio::time::sleep(poll).await;
                let view = member.agent.view();
                let live = view.status.live.as_ref();
                let Some(live) = live.filter(|live| live.turn.0 == turn_id) else {
                    break;
                };
                let of_this_turn = desk.watched(&agent_id, Some(turn_id), |state| *state);
                let Some(state) = of_this_turn.filter(|_| is_casual(&app, &member)) else {
                    break;
                };
                // Another agent's hidden turn is no news to the user, who never asked for it,
                // and what the user has just written is answered first.
                if state.since.elapsed() < state.wait
                    || !for_the_chat(&member, live)
                    || desk.has_in_flight_user(&agent_id)
                {
                    continue;
                }
                let next = look(&app, &member, live).await;
                desk.watched(&agent_id, Some(turn_id), |state| {
                    state.since = Instant::now();
                    state.wait =
                        next.map_or(first_look, |next| next.clamp(first_look, LATEST_LOOK));
                });
            }
            let mut watched = desk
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

fn first_look() -> Duration {
    let set = std::env::var("CLARP_CASUAL_PROGRESS_INTERVAL_MS")
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|ms| *ms >= 50);
    Duration::from_millis(set.unwrap_or(FIRST_LOOK_MS))
}

/// Asks once whether there is something to tell of this turn, and tells it. Answers when the
/// front desk wants to look again, where it said.
async fn look(app: &App, member: &Arc<Member>, live: &clarp_actor::LiveStatus) -> Option<Duration> {
    let started = Instant::now();
    let view = member.agent.view();
    let seen = AsSeen {
        turn: live.turn,
        tools: live.tools.iter().map(|tool| tool.id.clone()).collect(),
        head_revision: view.status.head_revision,
    };
    // Of where the chat stood, so that a Host started again does not use an id a second time.
    let of_this = format!("progress-{}-{}", live.turn.0, seen.head_revision);
    let trace_id = live.trace_id.clone();
    let mut reader = Reader::of(app, member);
    let question = Question {
        incoming: json!({"event": "progress_check"}),
        not_carried_out: &[],
        schema: PROGRESS_SCHEMA,
        about_files: false,
    };
    let answer = reader.ask(app, member, &question).await;
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let trace = |decision: &str, detail: Option<&str>| {
        let trace = Trace {
            turn_id: Some(live.turn.0),
            decision,
            detail,
            elapsed_ms,
            ..Trace::default()
        };
        let trace_id = trace_id.as_deref().unwrap_or("");
        emit_trace_raw(app, member, &reader, &of_this, trace_id, trace);
    };
    let update = match answer.and_then(|(said, _)| update(&said)) {
        Ok(update) => update,
        Err(why) => {
            trace("progress_error", Some(&why));
            return None;
        }
    };
    let next = update.look_again_in_secs.map(Duration::from_secs);
    let news = Some(update.news.as_str());
    let Some(text) = update.say else {
        trace("hold_silent", news);
        return next;
    };
    // A message of the user's that came as this look began was seen with it, and is answered
    // before anything else is said. One that comes later is found by the agent itself, which
    // looks and writes in one step.
    if app
        .casual_director
        .has_in_flight_user(&member.record.agent_id)
    {
        trace("progress_dropped_stale", Some("newer_visible_message"));
        return None;
    }
    let said = member
        .agent
        .casual_progress(format!("director-{of_this}"), text, trace_id.clone(), seen)
        .await;
    match said {
        Ok(Progress::Said) => {
            trace("progress_surface_urgent", news);
            return next;
        }
        Ok(Progress::Stale(why)) => trace("progress_dropped_stale", Some(why)),
        Ok(Progress::IdTaken) => trace("progress_error", Some("its id was taken")),
        Err(why) => trace("progress_error", Some(&why.0)),
    }
    // Not in the chat, so it is looked at again soon.
    None
}
