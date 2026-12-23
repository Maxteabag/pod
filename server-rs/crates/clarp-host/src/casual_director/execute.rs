//! Carries out what was settled about a user's message: says it, hands the message to the
//! worker, or stops the worker for it.
//!
//! The worker is handed the user's own words and nothing else. What waits is read together, in
//! the order it was sent, by the next turn that starts, so no turn is ever about older words
//! than the turn before it.

use std::sync::Arc;
use std::time::{Duration, Instant};

use clarp_actor::TakenOver;
use clarp_kernel::conversation::{Entry, Message};
use clarp_kernel::front_desk;
use clarp_kernel::turn::{Admission, FRONT_DESK, Origin};
use clarp_kernel::while_busy::WhileBusy;

use crate::agent::Busy;
use crate::edge::App;
use crate::fleet::Member;

use super::actions::{CancelOutcome, CancelSignal, DirectorAction, PivotMode, hard_cancel_ack};
use super::flights::Flight;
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

/// The user's message a decision was made about, and the turn that ran as it was made.
pub(super) struct About<'a> {
    pub(super) flight: &'a Flight,
    pub(super) live_turn: u64,
    pub(super) live_trace_id: Option<String>,
    pub(super) running: Running,
}

pub(super) async fn execute_action(
    app: &App,
    member: &Arc<Member>,
    about: About<'_>,
    settled: Settled,
    elapsed_ms: u64,
) {
    let incoming = &about.flight.message;
    let trace_id = incoming.trace_id.clone();
    let Settled {
        action,
        degraded_from,
        because,
    } = settled;
    let trace = |mode, detail| Trace {
        turn_id: Some(about.live_turn),
        worker_steerable: about.running.steerable,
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
        DirectorAction::SteerOrPivot { mode, user_ack } => {
            emit_trace(app, member, incoming, trace(Some(mode.name()), because));
            // A turn of another agent's is not the user's to stop: it makes way for their work,
            // and the agent is left the note to take it up again.
            if *mode == PivotMode::HardCancelAndRestart && about.running.for_the_chat {
                stop_and_take_up(app, member, &about, user_ack.as_deref()).await;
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
            hand_over_in_order(app, member, about.flight, when).await;
        }
    }
}

/// Takes the user's waiting requests with these ids out of the queue. Whether each was still
/// there: one that was not is being worked on.
pub(super) async fn withdraw(member: &Member, ids: &[String]) -> bool {
    let Ok((waiting, _)) = member.agent.queue().await else {
        return false;
    };
    let mut all = true;
    for id in ids {
        let work = front_desk::work_id(id);
        let item = waiting
            .iter()
            .find(|item| item.message_id == work || item.message_id == *id);
        all &= match item {
            Some(item) => matches!(
                member
                    .agent
                    .withdraw(item.turn, FRONT_DESK.to_owned())
                    .await,
                Ok((true, _))
            ),
            None => false,
        };
    }
    all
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
        .casual_reply(front_desk::reply_id(&incoming.id), text, trace_id)
        .await;
}

/// Puts what the user sent in the running turn's place, and says so once that turn is gone.
/// Everything of theirs that waits goes with it, also what they sent before it and nobody has
/// decided about yet: words that came later than this turn's would be about older things.
async fn stop_and_take_up(
    app: &App,
    member: &Arc<Member>,
    about: &About<'_>,
    user_ack: Option<&str>,
) {
    let incoming = &about.flight.message;
    let lock = app.casual_director.worker_lock(&member.record.agent_id);
    let _guard = lock.lock().await;
    let runs = |turn: u64| {
        let view = member.agent.view();
        view.status
            .live
            .as_ref()
            .is_some_and(|live| live.turn.0 == turn)
    };
    // Another turn than the one the message was about is not stopped for it, and nothing is
    // said to have been stopped.
    let when = if runs(about.live_turn) {
        Work::AfterTheTurn
    } else {
        Work::WhenItCan
    };
    for earlier in about.flight.earlier() {
        hand_over(app, member, &earlier, when).await;
    }
    let fresh = hand_over(app, member, incoming, when).await;
    let outcome = match when {
        // A later message stopped the work first, and took this one along.
        _ if !fresh => CancelOutcome::Exited {
            signal: CancelSignal::SigTerm,
            elapsed_ms: 0,
        },
        Work::AfterTheTurn => match take_over(member).await {
            Some(TakenOver::Done) => {
                wait_for_turn_stop(member, about.live_turn, CANCEL_WAIT_TIMEOUT).await
            }
            Some(TakenOver::NoTurn | TakenOver::NotWaiting) => CancelOutcome::AlreadyGone,
            _ => CancelOutcome::TimedOut { elapsed_ms: 0 },
        },
        Work::WhenItCan => CancelOutcome::AlreadyGone,
    };
    let trace_id = incoming.trace_id.clone();
    let orig_trace = about
        .live_trace_id
        .as_deref()
        .filter(|orig| !orig.is_empty() && Some(*orig) != trace_id.as_deref());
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
}

/// The oldest of the user's waiting messages takes the running turn's place, in one step at the
/// agent: a turn that ended meanwhile is not stopped, nor is the one that took these words up.
/// The messages behind it are read with it.
async fn take_over(member: &Member) -> Option<TakenOver> {
    let (waiting, _) = member.agent.queue().await.ok()?;
    let Some(first) = waiting.iter().find(|item| item.origin.is_user_send()) else {
        return Some(TakenOver::NotWaiting);
    };
    member
        .agent
        .take_over(first.turn, FRONT_DESK.to_owned())
        .await
        .ok()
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

/// Hands the message over once everything the user sent before it has been dealt with: two
/// messages may be judged at once, and the later judgement may come first.
pub(super) async fn hand_over_in_order(
    app: &App,
    member: &Arc<Member>,
    flight: &Flight,
    work: Work,
) {
    flight.earlier_landed().await;
    let lock = app.casual_director.worker_lock(&member.record.agent_id);
    let _guard = lock.lock().await;
    hand_over(app, member, &flight.message, work).await;
}

/// Hands the worker a message of the user's, word for word and as a send of theirs: it keeps its
/// place among what they asked for, a Stop lets it run as it does their other waiting messages,
/// and it does not wait behind another agent's turn. Handed over twice it is one message:
/// `false`, the worker had it already.
async fn hand_over(app: &App, member: &Arc<Member>, message: &Message, work: Work) -> bool {
    let mut forwarded = message.clone();
    forwarded.id = front_desk::work_id(&message.id);
    forwarded.marked = false;
    forwarded.unminted = true;
    // The user's own row shows these words already: no chat view shows them a second time.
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
        user_word: true,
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
            return !sent.duplicate;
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
    true
}
