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
use clarp_kernel::front_desk::{self, Became};
use clarp_kernel::turn::{Admission, FRONT_DESK, Origin};
use clarp_kernel::while_busy::WhileBusy;

use crate::agent::{Busy, Unavailable};
use crate::edge::App;
use crate::fleet::Member;

use super::actions::{CancelOutcome, CancelSignal, DirectorAction, PivotMode, hard_cancel_ack};
use super::flights::Flight;
use super::patience::{patience, until_it_answers};
use super::policy::{Running, Settled};
use super::snapshot::{for_the_chat, published};
use super::{Trace, emit_trace, is_casual, urgent_kind_name};

const CANCEL_WAIT_TIMEOUT: Duration = Duration::from_secs(10);
/// How far back a turn's own answer is looked for in the visible chat.
const ANSWER_ROWS: usize = 24;
/// Said when the worker could not be given what the user sent, however often it was tried.
const NOT_HANDED_OVER: &str = "Something went wrong on my side and I couldn't take that on, so \
     nothing was started or stopped for it. Please send it again.";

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
    pub(super) live_message_id: String,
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
            if *mode == PivotMode::HardCancelAndRestart {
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

/// What became of the requests the user took back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TakenBack {
    /// None of them waits or runs any more.
    Done,
    /// This turn, which runs, is about one of them.
    InWork(u64),
    /// One was done already, or it is not known whether they left the queue.
    NotDone,
}

/// Takes the user's waiting requests with these ids out of the queue, in one step at the agent.
/// A queue that could not be changed is no sign that a request is being worked on.
pub(super) async fn withdraw(app: &App, member: &Member, ids: &[String]) -> TakenBack {
    let lock = app.casual_director.worker_lock(&member.record.agent_id);
    let _guard = lock.lock().await;
    let took = until_it_answers(patience(), || {
        member.agent.take_back(ids.to_vec(), FRONT_DESK.to_owned())
    })
    .await;
    match took {
        Ok(took) => match took.in_work {
            Some(turn) => TakenBack::InWork(turn.0),
            None if took.too_late => TakenBack::NotDone,
            None => TakenBack::Done,
        },
        Err(why) => {
            eprintln!(
                "clarp-host: casual-director could not take requests of session {} back: {}",
                member.record.session, why.0
            );
            TakenBack::NotDone
        }
    }
}

pub(super) async fn say(
    app: &App,
    member: &Member,
    incoming: &Message,
    text: String,
    trace_id: Option<String>,
) {
    say_as(
        app,
        member,
        front_desk::reply_id(&incoming.id),
        text,
        trace_id,
    )
    .await;
}

async fn say_as(app: &App, member: &Member, id: String, text: String, trace_id: Option<String>) {
    let said = until_it_answers(patience(), || {
        member
            .agent
            .casual_reply(id.clone(), text.clone(), trace_id.clone())
    })
    .await;
    match said {
        Ok(_) => app.casual_director.note_visible(&member.record.agent_id),
        Err(why) => eprintln!(
            "clarp-host: casual-director could not write its reply {id} to session {}: {}",
            member.record.session, why.0
        ),
    }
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
    // The work is stopped for words the worker has, never for words that were lost.
    let mut waiting = about.flight.earlier();
    waiting.push(incoming.clone());
    for message in &waiting {
        if let Err(why) = hand_over(app, member, message, when).await {
            tell_not_handed_over(app, member, incoming, &why).await;
            return;
        }
    }
    let outcome = match when {
        Work::AfterTheTurn => match take_over(member).await {
            Ok(TakenOver::Done) => {
                wait_for_turn_stop(member, about.live_turn, CANCEL_WAIT_TIMEOUT).await
            }
            Ok(TakenOver::NoTurn | TakenOver::NotWaiting) => {
                how_it_ended(member, &about.live_message_id).await
            }
            _ => CancelOutcome::TimedOut { elapsed_ms: 0 },
        },
        Work::WhenItCan => how_it_ended(member, &about.live_message_id).await,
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
async fn take_over(member: &Member) -> Result<TakenOver, Unavailable> {
    until_it_answers(patience(), || async {
        let (waiting, _) = member.agent.queue().await?;
        let Some(first) = waiting.iter().find(|item| item.origin.is_user_send()) else {
            return Ok(TakenOver::NotWaiting);
        };
        member
            .agent
            .take_over(first.turn, FRONT_DESK.to_owned())
            .await
    })
    .await
}

/// How the turn about this message ended, which is gone already: stopped, as by a later message
/// that was dealt with first, or by itself.
async fn how_it_ended(member: &Member, message_id: &str) -> CancelOutcome {
    let became = member.agent.became(vec![message_id.to_owned()]).await;
    let stopped = became
        .is_ok_and(|became| became.get(message_id).copied() == Some(Became::StoppedBeforeAnAnswer));
    if stopped {
        CancelOutcome::Exited {
            signal: CancelSignal::SigTerm,
            elapsed_ms: 0,
        }
    } else {
        CancelOutcome::AlreadyGone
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
    if let Err(why) = hand_over(app, member, &flight.message, work).await {
        tell_not_handed_over(app, member, &flight.message, &why).await;
    }
}

/// The user hears that a message of theirs reached nobody, whatever was said of it before.
async fn tell_not_handed_over(app: &App, member: &Member, message: &Message, why: &str) {
    eprintln!(
        "clarp-host: casual-director could not hand message {} of session {} to its worker: {why}",
        message.id, member.record.session
    );
    emit_trace(
        app,
        member,
        message,
        Trace {
            turn_id: None,
            worker_steerable: false,
            decision: "hand_over_failed",
            mode: None,
            degraded_from: None,
            detail: Some(why),
            elapsed_ms: 0,
        },
    );
    say_as(
        app,
        member,
        front_desk::reply_id(&format!("failed-{}", message.id)),
        NOT_HANDED_OVER.to_owned(),
        message.trace_id.clone(),
    )
    .await;
}

/// Hands the worker a message of the user's, word for word and as a send of theirs: it keeps its
/// place among what they asked for, a Stop lets it run as it does their other waiting messages,
/// and it does not wait behind another agent's turn. `Ok`: the worker has it, from now or from
/// before, since handed over twice it is one message. `Err`: it does not, and why.
async fn hand_over(
    app: &App,
    member: &Arc<Member>,
    message: &Message,
    work: Work,
) -> Result<(), String> {
    let mut forwarded = message.clone();
    forwarded.id = front_desk::work_id(&message.id);
    forwarded.marked = false;
    forwarded.unminted = true;
    // The user's own row shows these words already: no chat view shows them a second time.
    forwarded.origin = Origin::Trigger {
        name: FRONT_DESK.to_owned(),
    };
    let sent = until_it_answers(patience(), || {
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
        app.fleet.send_with_handoff(
            member,
            forwarded.clone(),
            Admission::Queue,
            None,
            marks,
            busy,
        )
    })
    .await
    .map_err(|why| why.0)?;
    match sent {
        Ok(sent) => {
            if let Some(turn) = sent.turn
                && is_casual(app, member)
            {
                app.casual_director
                    .watch_turn(app.clone(), Arc::clone(member), turn.0);
            }
            Ok(())
        }
        // The trace has a message already. If it is this one, the worker has it.
        Err(clarp_actor::TraceTaken) => {
            let id = &forwarded.id;
            let became = member.agent.became(vec![id.clone()]).await;
            if became.is_ok_and(|became| became.contains_key(id)) {
                Ok(())
            } else {
                Err(clarp_actor::TRACE_TAKEN.to_owned())
            }
        }
    }
}
