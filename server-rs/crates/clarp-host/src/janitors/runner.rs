use std::sync::Arc;
use std::time::Duration;

use clarp_actor::TurnFate;
use clarp_janitors::TurnOutcomeSummary;
use clarp_janitors::visits::{IdleSession, SessionId, Visits};
use clarp_kernel::conversation::Message;
use clarp_kernel::janitors::runs::{Delivery, Ended, Handed, Run};
use clarp_kernel::turn::{Admission, Origin, Outcome};
use tokio::time::Instant;

use super::{FROM_A_JANITOR, KIND};
use crate::agent::View;
use crate::edge::App;
use crate::fleet::Directory;
use crate::unkept::RecordFailure;

// ---- the runner ----------------------------------------------------------------------------

/// How the turn of a run stands in its janitor's conversation: when it started, if it has,
/// and how it ended, if it has.
fn turn_of(app: &App, run: &Run) -> (Option<i64>, Option<Ended>) {
    let directory = app.fleet.directory();
    let Some(member) = directory.janitor(&run.agent_id) else {
        return (None, None);
    };
    let view = member.agent.view();
    let trace = Some(run.trace_id.as_str());
    if let Some(live) = &view.status.live
        && live.trace_id.as_deref() == trace
    {
        return (Some(live.started_at_ms), None);
    }
    let end = view.ended.as_ref();
    let Some(end) = end.filter(|end| end.trace_id.as_deref() == trace && end.replaced_by.is_none())
    else {
        return (None, None);
    };
    let last = view.status.last.as_ref();
    let outcome = match last
        .filter(|last| last.id.0 == end.turn)
        .map(|last| &last.outcome)
    {
        Some(Outcome::Completed) => TurnOutcomeSummary::Completed,
        Some(Outcome::Failed { reason, .. }) => TurnOutcomeSummary::Failed(reason.clone()),
        Some(Outcome::Interrupted { reason }) => TurnOutcomeSummary::Interrupted(reason.clone()),
        Some(Outcome::Stopped { by, .. }) => TurnOutcomeSummary::StoppedBy(by.clone()),
        Some(Outcome::Replaced { .. }) => TurnOutcomeSummary::Replaced,
        Some(Outcome::Withdrawn { .. }) => TurnOutcomeSummary::Withdrawn,
        None => TurnOutcomeSummary::FallbackStatus(end.status.clone()),
    };
    ended_as(outcome).map_or((None, None), |ended| (end.started_at_ms, Some(ended)))
}

/// How the turn of a run ended whose end is no longer the janitor's newest: another of its turns
/// ended between two looks. Its conversation still says. `None`: it has not ended, or the
/// janitor cannot say now.
async fn ended_before(app: &App, run: &Run) -> Option<Ended> {
    let member = app.fleet.directory().janitor(&run.agent_id).cloned()?;
    let fate = member.agent.fate(Message::filed(&run.run_id).0).await;
    let outcome = match fate.ok()? {
        TurnFate::Ended { status, text, .. } => match status.as_str() {
            "completed" => TurnOutcomeSummary::Completed,
            "replaced" => TurnOutcomeSummary::Replaced,
            _ => TurnOutcomeSummary::Failed(text),
        },
        TurnFate::Gone => TurnOutcomeSummary::Withdrawn,
        TurnFate::Unknown | TurnFate::Waits | TurnFate::Runs => return None,
    };
    ended_as(outcome)
}

/// What the end of its turn means for a run; `None` where it does not end the run.
fn ended_as(outcome: TurnOutcomeSummary) -> Option<Ended> {
    match clarp_janitors::classify_turn_end(outcome) {
        clarp_janitors::RunEndDecision::Ignore => None,
        clarp_janitors::RunEndDecision::Ended { failed, why } => Some(Ended { failed, why }),
    }
}

/// Hands the turn of a run to its janitor's own mailbox: a message the Host sends by
/// itself, under the run's id, that waits its turn behind a turn that runs. Nobody is
/// told of it and nothing is said aloud.
async fn deliver(app: &App, hand: &Handed) -> Delivery {
    let directory = app.fleet.directory();
    let Some(member) = directory.janitor(&hand.session) else {
        return Delivery::NotTaken;
    };
    let managed_model = app
        .janitors
        .read(app, |book, _, _| {
            let run = book.runs.get(&hand.run_id)?;
            clarp_janitors::frozen_managed_model(&run.configuration, &member.record.backend)
        })
        .await
        .ok()
        .flatten();
    let (id, marked) = Message::filed(&hand.run_id);
    let message = Message {
        id,
        marked,
        unminted: true,
        text: hand.prompt.clone(),
        managed_model,
        origin: Origin::Trigger {
            name: FROM_A_JANITOR.to_string(),
        },
        trace_id: Some(hand.run_id.clone()),
        ..Message::default()
    };
    match member.agent.send(message, Admission::Background).await {
        Ok(_) => Delivery::Taken,
        Err(why) if why.1.is_some() => Delivery::Broke(why.0),
        Err(_) => Delivery::Broke("Unavailable".to_string()),
    }
}

/// A change the janitors' book made that the fleet refused (the agent gone, its name
/// another's): the book has it and the agent has not. Nothing waits on it: it is said.
pub(super) fn not_amended<T>(app: &App, amended: Result<T, crate::fleet::NotAmended>) {
    let why = match amended {
        Ok(_) => return,
        Err(crate::fleet::NotAmended::Unknown) => "no such agent",
        Err(crate::fleet::NotAmended::Occupied { .. }) => "its name is another agent's",
        Err(crate::fleet::NotAmended::NoContact) => "no contact could be minted for it",
    };
    app.fleet.unkept("agent", why);
}

/// Takes back the turn of a run that was cut off: a message that waits is withdrawn, a
/// turn that runs is stopped. The janitor's mailbox is not left held: its next run is not
/// this one's.
pub(super) async fn take_back(app: &App, agent: &str, run_id: &str) {
    let directory = app.fleet.directory();
    let Some(member) = directory.janitor(agent).or_else(|| directory.anyone(agent)) else {
        return;
    };
    if let Ok((waiting, _)) = member.agent.queue().await {
        for one in waiting.iter().filter(|one| one.client_id == run_id) {
            let _ = member
                .agent
                .withdraw(one.turn, FROM_A_JANITOR.to_string())
                .await;
        }
    }
    let view = member.agent.view();
    let live = view.status.live.as_ref();
    if live.is_some_and(|live| live.trace_id.as_deref() == Some(run_id)) {
        let _ = member.agent.stop(FROM_A_JANITOR.to_string()).await;
        let _ = member.agent.resume(FROM_A_JANITOR.to_string()).await;
    }
}

/// One look of the runner at every trigger of a scheduled task that may act. The apps are
/// told nothing by it, as on the Python Host: what a run's turn does is told like any turn.
async fn look(app: &App) -> Result<(), RecordFailure> {
    let desk = &app.janitors;
    let ids = desk
        .read(app, |book, world, _| book.scheduled(world))
        .await
        .map_err(RecordFailure::Read)?;
    for id in ids {
        let out = desk
            .read(app, |book, _, _| book.out_for(&id).cloned())
            .await
            .map_err(RecordFailure::Read)?;
        let (started, mut ended) = out.as_ref().map_or((None, None), |run| turn_of(app, run));
        let unseen = started.is_none() && ended.is_none();
        if let Some(run) = out.as_ref().filter(|_| unseen) {
            ended = ended_before(app, run).await;
        }
        let (hand, _) = desk
            .update(app, |book, world, now_ms| {
                // Its turn has started: said once, with the time it did.
                let unstarted = out.as_ref().filter(|run| {
                    let kept = book.runs.get(&run.run_id);
                    kept.is_some_and(|kept| kept.started_at.is_none())
                });
                if let (Some(run), Some(started_at)) = (unstarted, started) {
                    let _ = book.started(&run.run_id, world, started_at);
                }
                book.look(&id, ended.as_ref(), world, now_ms)
            })
            .await
            .map_err(RecordFailure::Write)?;
        let Some(hand) = hand else {
            continue;
        };
        let how = deliver(app, &hand).await;
        let handed = desk.update(app, |book, world, now_ms| {
            book.handed(&id, &how, world, now_ms)
        });
        let (taken, _) = handed.await.map_err(RecordFailure::Write)?;
        if how == Delivery::Taken && !taken {
            // The run was cut off between the look and the hand-over.
            take_back(app, &hand.session, &hand.run_id).await;
        }
    }
    Ok(())
}

/// Each keeper gets its look even when another could not read its records. Answers whether the
/// audio bookkeeper is owed another pass soon.
pub(super) async fn tick(app: &App) -> bool {
    if let Err(why) = look(app).await {
        why.report(&app.fleet, KIND);
    }
    // After every look, what was seen of clips is written down: the bookkeeper asks no
    // model and has no turn of its own.
    crate::audio::keep(app).await
}

/// Whether what the runner looks at of an agent is another than it was: a turn began or ended,
/// a session was bound, a background task of its tool began or ended, or what it says aloud
/// moved. An agent says so as it publishes its view ([`crate::hub::Hub::runner_moved`]).
pub(crate) fn runner_looks_again(prior: &View, view: &View) -> bool {
    let running = |view: &View| view.jobs.iter().filter(|job| unfinished(job)).count();
    !Arc::ptr_eq(&prior.speech, &view.speech)
        || prior.status.live.is_some() != view.status.live.is_some()
        || prior.provider_bindings != view.provider_bindings
        || running(prior) != running(view)
}

fn unfinished(job: &clarp_kernel::jobs::Job) -> bool {
    job.provider_owned() && job.status.is_active()
}

/// The sessions of the agents that no turn runs in and that may still have something to tell.
/// A live turn shares its own incremental read with helper cells. The turn links that outlived
/// their time are let go on the way.
fn idle_sessions(directory: &Directory, now: i64) -> Vec<IdleSession> {
    use clarp_kernel::provider_tasks::{turn_link_expired, visit_binding};
    let mut sessions = Vec::new();
    for member in directory.members.iter().chain(&directory.janitors) {
        let view = member.agent.view();
        if view.broken.is_some() {
            continue;
        }
        let current = view.status.backend_session.as_deref();
        let unfinished = view.jobs.iter().any(unfinished);
        let last_turn = view.status.last.as_ref().map(|turn| turn.ended_at_ms);
        let mut idle = |native: &str, ended_at_ms: Option<i64>| {
            if visit_binding(ended_at_ms, unfinished, now) {
                sessions.push(IdleSession {
                    id: (member.record.agent_id.clone(), native.to_owned()),
                    // A kept process has not ended, but its last turn has.
                    ended_at_ms: ended_at_ms.or(last_turn.filter(|_| current == Some(native))),
                    unfinished,
                });
            }
        };
        for (native, ended, first_exit) in &view.provider_bindings {
            if first_exit.is_some_and(|at| turn_link_expired(at, now)) {
                member.agent.expire_provider_links(native);
            }
            if view.status.live.is_none() || current != Some(native.as_str()) {
                idle(native, *ended);
            }
        }
        // Existing bindings that predate the observer have no cursor yet.
        if member.record.backend == "claude"
            && view.status.live.is_none()
            && let Some(native) = current
            && !view.provider_bindings.iter().any(|(id, _, _)| id == native)
        {
            idle(native, last_turn);
        }
    }
    sessions
}

/// Looks at the sessions whose time has come, a few at a time in turn, and answers how long
/// until the next one's comes. Idle hints are delivered by mailbox.
fn visit_idle_sessions(app: &App, visits: &mut Visits, after: &mut SessionId) -> Option<Duration> {
    let every_ms = app.config.janitors_checked_every_ms;
    let directory = app.fleet.directory();
    let now = app.clock.now_ms();
    let sessions = idle_sessions(&directory, now);
    let due = visits.due(&sessions, now, every_ms);
    for id in clarp_kernel::provider_tasks::rotate_idle(due, after) {
        let mut members = directory.members.iter().chain(&directory.janitors);
        if let Some(member) = members.find(|member| member.record.agent_id == id.0) {
            member.agent.visit_provider(&id.1);
        }
        visits.looked(id.clone(), now);
        *after = id;
    }
    visits
        .next_ms(&sessions, now, every_ms)
        .map(Duration::from_millis)
}

/// How long until a scheduled task may act, from the armed deadlines, by the sleep-budget rule
/// of [`clarp_janitors::compute_runner_wait_ms`].
async fn next_look(app: &App, every: Duration) -> Duration {
    if app.config.janitors_checked_every_ms < clarp_janitors::FAST_CADENCE_THRESHOLD_MS {
        return every;
    }
    let armed = app
        .janitors
        .read(app, |book, world, now_ms| {
            let mut has_in_flight = false;
            let mut deadlines = Vec::new();
            for id in book.scheduled(world) {
                if book.out_for(&id).is_some() {
                    has_in_flight = true;
                    break;
                }
                let next_at = book.triggers.get(&id).and_then(|trigger| {
                    let generation = book.configs.get(&trigger.agent_id).map(|c| c.generation);
                    book.progress
                        .get(&id)
                        .filter(|p| Some(p.generation) == generation)
                        .and_then(|p| p.next_run_at)
                        .or(trigger.next_run_at)
                });
                deadlines.push(next_at);
            }
            (now_ms, has_in_flight, deadlines)
        })
        .await;
    let Ok((now_ms, has_in_flight_scheduled_run, scheduled_deadlines_ms)) = armed else {
        return Duration::from_millis(
            clarp_janitors::IDLE_CAP_MS.max(clarp_janitors::MIN_SLEEP_MS),
        );
    };
    // The sessions to visit and the books of what was said aloud have times of their own.
    let snapshot = clarp_janitors::RunnerScheduleSnapshot {
        checked_every_ms: app.config.janitors_checked_every_ms,
        now_ms,
        has_visitable_bindings: false,
        has_in_flight_scheduled_run,
        scheduled_deadlines_ms,
        has_audio_bookkeeper: false,
        has_label_auditor: false,
        quota_due_ms: None,
    };
    Duration::from_millis(clarp_janitors::compute_runner_wait_ms(&snapshot))
}

/// What woke the runner.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Woken {
    Time,
    /// The janitors' book changed: every part looks again.
    Asked,
    /// An agent moved ([`runner_looks_again`]).
    Moved,
}

/// Starts the runner. It sleeps until the first thing it has to do: the earliest armed deadline
/// of a scheduled task (capped at [`clarp_janitors::IDLE_CAP_MS`]), the next idle session to
/// look at ([`Visits`]), or the rest of the audio books. It wakes at once when the janitors'
/// book changes ([`Desk::wake`]) and, once per cadence at most, when an agent moves.
/// The Janitors feature (`features::janitors`) calls it only when it is registered.
pub fn run(app: &App) {
    let app = app.clone();
    let every = Duration::from_millis(app.config.janitors_checked_every_ms.max(50));
    tokio::spawn(async move {
        let mut visits = Visits::default();
        let mut after = SessionId::default();
        let mut passed = Instant::now();
        let mut look_at = passed + every;
        let mut books_at = None;
        let mut next = look_at;
        loop {
            let mut woken = tokio::select! {
                () = tokio::time::sleep_until(next) => Woken::Time,
                () = app.janitors.wake.notified() => Woken::Asked,
                () = app.hub.runner_wait() => Woken::Moved,
            };
            if woken == Woken::Moved {
                // What moves within one cadence is looked at together.
                tokio::select! {
                    () = tokio::time::sleep_until(passed + every) => {}
                    () = app.janitors.wake.notified() => woken = Woken::Asked,
                }
            }
            passed = Instant::now();
            let visit_in = visit_idle_sessions(&app, &mut visits, &mut after);
            if woken == Woken::Asked || look_at <= passed {
                books_at = tick(&app).await.then_some(passed + every);
                look_at = Instant::now() + next_look(&app, every).await;
            } else if woken == Woken::Moved || books_at.is_some_and(|at| at <= passed) {
                books_at = crate::audio::keep(&app).await.then_some(passed + every);
            }
            next = [visit_in.map(|wait| passed + wait), books_at]
                .into_iter()
                .flatten()
                .fold(look_at, Instant::min);
        }
    });
}
