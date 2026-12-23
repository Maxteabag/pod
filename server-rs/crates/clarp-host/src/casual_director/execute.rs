//! Carries out what was settled about a user's message: says it, hands it to the worker, or
//! stops the worker first.

use std::sync::Arc;
use std::time::{Duration, Instant};

use clarp_kernel::conversation::{Entry, Message};
use clarp_kernel::turn::{Admission, FRONT_DESK, Origin};
use clarp_kernel::while_busy::WhileBusy;

use crate::agent::Busy;
use crate::edge::App;
use crate::fleet::Member;

use super::actions::{CancelOutcome, CancelSignal, DirectorAction, PivotMode, hard_cancel_ack};
use super::policy::{Running, Settled};
use super::snapshot::{for_the_chat, published};
use super::{Trace, emit_trace, is_casual, urgent_kind_name};

const CANCEL_WAIT_TIMEOUT: Duration = Duration::from_secs(10);
/// How far back a turn's own answer is looked for in the visible chat.
const ANSWER_ROWS: usize = 24;

/// When the worker takes what the front desk hands it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Work {
    /// Into the running turn where that takes words, else next.
    WhenItCan,
    /// When the running turn is over.
    AfterTheTurn,
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn execute_action(
    app: &App,
    member: &Arc<Member>,
    incoming: &Message,
    live_turn: u64,
    live_trace_id: Option<String>,
    running: Running,
    settled: Settled,
    elapsed_ms: u64,
) {
    let trace_id = incoming.trace_id.clone();
    let Settled {
        action,
        degraded_from,
        because,
    } = settled;
    let trace = |mode, detail| Trace {
        turn_id: Some(live_turn),
        worker_steerable: running.steerable,
        decision: action.name(),
        mode,
        degraded_from,
        detail,
        elapsed_ms,
    };
    match &action {
        DirectorAction::ReplyNow { text } => {
            emit_trace(app, member, incoming, trace(None, because));
            say(app, member, incoming, text.clone(), trace_id).await;
        }
        DirectorAction::HoldSilent { reason } => {
            emit_trace(app, member, incoming, trace(None, Some(reason)));
        }
        DirectorAction::SurfaceUrgent { text, kind } => {
            emit_trace(
                app,
                member,
                incoming,
                trace(Some(urgent_kind_name(*kind)), because),
            );
            say(app, member, incoming, text.clone(), trace_id).await;
        }
        DirectorAction::SteerOrPivot {
            mode,
            updated_brief,
            user_ack,
        } => {
            let lock = app.casual_director.worker_lock(&member.record.agent_id);
            let _guard = lock.lock().await;
            emit_trace(app, member, incoming, trace(Some(mode.name()), because));
            let brief = updated_brief.clone();
            // A turn of another agent's is not the user's to stop: it makes way for their work,
            // and the agent is left the note to take it up again.
            if *mode == PivotMode::HardCancelAndRestart && running.for_the_chat {
                stop_and_restart(
                    app,
                    member,
                    incoming,
                    live_turn,
                    live_trace_id.as_deref(),
                    user_ack.as_deref(),
                    brief,
                )
                .await;
                return;
            }
            if let Some(ack) = user_ack.as_ref().filter(|ack| !ack.trim().is_empty()) {
                say(app, member, incoming, ack.clone(), trace_id).await;
            }
            let when = if *mode == PivotMode::WaitThenSwitch {
                Work::AfterTheTurn
            } else {
                Work::WhenItCan
            };
            dispatch_worker(app, member, incoming, brief, when).await;
        }
    }
}

async fn say(
    app: &App,
    member: &Member,
    incoming: &Message,
    text: String,
    trace_id: Option<String>,
) {
    app.casual_director.note_visible(&member.record.agent_id);
    let _ = member
        .agent
        .casual_reply(format!("director-{}", incoming.id), text, trace_id)
        .await;
}

/// Stops the running turn, says so once it is gone, and gives the worker its new brief.
async fn stop_and_restart(
    app: &App,
    member: &Arc<Member>,
    incoming: &Message,
    live_turn: u64,
    live_trace_id: Option<&str>,
    user_ack: Option<&str>,
    updated_brief: String,
) {
    let trace_id = incoming.trace_id.clone();
    let still_runs = member
        .agent
        .view()
        .status
        .live
        .as_ref()
        .is_some_and(|live| live.turn.0 == live_turn);
    // Another turn than the one the message was about is not stopped for it, and nothing is
    // said to have been stopped.
    let outcome = if still_runs {
        let _ = member.agent.stop(FRONT_DESK.to_owned()).await;
        wait_for_turn_stop(member, live_turn, CANCEL_WAIT_TIMEOUT).await
    } else {
        CancelOutcome::AlreadyGone
    };
    let orig_trace =
        live_trace_id.filter(|orig| !orig.is_empty() && Some(*orig) != trace_id.as_deref());
    let orig_needs_closure = match orig_trace {
        Some(orig) => !trace_has_visible_reply(member, orig).await,
        None => false,
    };
    let ack_trace = if orig_needs_closure {
        orig_trace.map(str::to_owned)
    } else {
        trace_id
    };
    let ack = hard_cancel_ack(outcome, user_ack).or_else(|| {
        orig_needs_closure.then(|| "Stopped the previous task and switching now.".to_owned())
    });
    if let Some(ack) = ack {
        say(app, member, incoming, ack, ack_trace).await;
    }
    // Also where the stopped turn has not gone yet: the agent runs one turn at a time, so the
    // work waits for it, and the user's words are not lost with a process that will not end.
    dispatch_worker(app, member, incoming, updated_brief, Work::WhenItCan).await;
    // The stop held what waited, so that nothing slipped in before the new work. What the user
    // had asked for before is not dropped by it: it runs after.
    if still_runs && member.agent.view().status.paused {
        let _ = member.agent.resume(FRONT_DESK.to_owned()).await;
    }
}

async fn trace_has_visible_reply(member: &Member, trace: &str) -> bool {
    let Ok(page) = member.agent.tail(ANSWER_ROWS, published(member)).await else {
        return false;
    };
    page.entries.iter().any(|item| match &item.entry {
        Entry::Reply(reply) => {
            reply.trace_id.as_deref() == Some(trace) && !reply.text.trim().is_empty()
        }
        Entry::Note(note) => {
            note.trace_id.as_deref() == Some(trace) && !note.text.trim().is_empty()
        }
        _ => false,
    })
}

async fn wait_for_turn_stop(member: &Member, turn_id: u64, timeout: Duration) -> CancelOutcome {
    let started = Instant::now();
    let deadline = started + timeout;
    loop {
        let view = member.agent.view();
        let still_live = view
            .status
            .live
            .as_ref()
            .is_some_and(|live| live.turn.0 == turn_id);
        if !still_live {
            return CancelOutcome::Exited {
                signal: CancelSignal::SigTerm,
                elapsed_ms: started.elapsed().as_millis() as u64,
            };
        }
        if Instant::now() >= deadline {
            return CancelOutcome::TimedOut {
                elapsed_ms: started.elapsed().as_millis() as u64,
            };
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Hands the worker work for the user, as a send of the user's own: it keeps its place among
/// what they asked for, a Stop lets it run as it does their other waiting messages, and it does
/// not wait behind another agent's turn.
pub(super) async fn dispatch_worker(
    app: &App,
    member: &Arc<Member>,
    incoming: &Message,
    updated_brief: String,
    work: Work,
) {
    let mut forwarded = incoming.clone();
    forwarded.id = format!("director-work-{}", incoming.id);
    forwarded.marked = false;
    forwarded.unminted = true;
    forwarded.text = updated_brief;
    // Its words are the front desk's, so no chat view shows them as a second message.
    forwarded.origin = Origin::Trigger {
        name: FRONT_DESK.to_owned(),
    };
    // Only a turn that is work for this chat is waited for. Another agent's makes way, as it
    // does for any message of the user's.
    let waits = work == Work::AfterTheTurn
        && member
            .agent
            .view()
            .status
            .live
            .as_ref()
            .is_some_and(|live| for_the_chat(member, live));
    let marks = clarp_actor::Marks {
        coordination: None,
        trace_named: false,
        user_word: false,
        wait_for_turn: waits,
        helper_receipt: None,
    };
    let busy = if waits {
        Busy::Asked(WhileBusy::AfterTurn)
    } else {
        Busy::Unasked
    };
    match app
        .fleet
        .send_with_handoff(member, forwarded, Admission::Queue, None, marks, busy)
        .await
    {
        Ok(Ok(sent)) => {
            if let Some(turn) = sent.turn
                && is_casual(app, member)
            {
                app.casual_director
                    .watch_turn(app.clone(), Arc::clone(member), turn.0);
            }
        }
        Ok(Err(_)) => eprintln!(
            "clarp-host: casual-director could not hand a message of session {} to its worker: \
             its trace is another message's",
            member.record.session
        ),
        Err(why) => eprintln!(
            "clarp-host: casual-director could not hand a message of session {} to its worker: {}",
            member.record.session, why.0
        ),
    }
}
