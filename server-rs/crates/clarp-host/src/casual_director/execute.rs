//! Carries out what the front desk chose for a user's message: says it, hands the message to the
//! worker, or stops the worker for it. What cannot be done is not done, and is said back in
//! words the front desk can choose again by.
//!
//! The worker is handed the user's own words and nothing else. What waits is read together, in
//! the order it was sent, by the next turn that starts, so no turn is ever about older words
//! than the turn before it.

use std::sync::Arc;
use std::time::{Duration, Instant};

use clarp_actor::{TakenOver, TookBack};
use clarp_kernel::conversation::{Entry, Message};
use clarp_kernel::front_desk::{self, Became};
use clarp_kernel::turn::{Admission, FRONT_DESK, Origin, TurnId};
use clarp_kernel::while_busy::WhileBusy;

use crate::agent::{Busy, Unavailable};
use crate::edge::App;
use crate::fleet::Member;

use super::decision::{Act, Decision, OUTCOME_SCHEMA, When, outcome_words};
use super::flights::Flight;
use super::patience::{patience, until_it_answers};
use super::reader::{Question, Reader};
use super::snapshot::{WorkerSnapshot, for_the_chat, published};
use super::{Trace, emit_trace, is_casual};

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

/// The user's message a decision was made about, and how things stood as it was made.
pub(super) struct About<'a> {
    pub(super) flight: &'a Flight,
    pub(super) reader: &'a Reader,
    pub(super) live_turn: u64,
    pub(super) live_message_id: String,
    pub(super) live_trace_id: Option<String>,
    pub(super) worker: WorkerSnapshot,
    /// How many choices before this one could not be carried out.
    pub(super) chose_before: usize,
    pub(super) started: Instant,
}

/// Does what was chosen. `Err`: why it could not be done; nothing was said, and nothing was done
/// but what it names.
pub(super) async fn carry_out(
    app: &App,
    member: &Arc<Member>,
    about: About<'_>,
    decision: Decision,
) -> Result<(), String> {
    let incoming = &about.flight.message;
    let worker = &about.worker;
    if decision.act == Act::Stop && !worker.for_the_chat {
        return Err(
            "The running turn is another agent's, and no message of the user's stops it. Handed \
             over, this message goes ahead of it."
                .to_owned(),
        );
    }
    if decision.act == Act::HandOver && decision.when == When::Now && !takes_words(member).await {
        return Err(
            "The running turn reads no more messages. Handed over, this one is read after it, \
             behind what waits already; `stop` puts it in the turn's place."
                .to_owned(),
        );
    }
    take_back(member, worker, &decision).await?;
    let (name, mode) = decision.traced();
    let detail = if about.chose_before == 0 {
        decision.means.clone()
    } else {
        format!(
            "{} (chosen again {} times)",
            decision.means, about.chose_before
        )
    };
    let trace = Trace {
        turn_id: Some(about.live_turn),
        worker_steerable: worker.takes_words_now,
        decision: name,
        mode,
        detail: Some(&detail),
        elapsed_ms: about.started.elapsed().as_millis() as u64,
    };
    emit_trace(app, member, about.reader, incoming, trace);
    if decision.act == Act::Stop {
        stop_and_take_up(app, member, &about, decision.say).await;
        return Ok(());
    }
    say(
        app,
        member,
        incoming,
        decision.say,
        incoming.trace_id.clone(),
    )
    .await;
    if decision.act == Act::HandOver {
        let when = match decision.when {
            When::Now => Work::WhenItCan,
            When::AfterTheTurn => Work::AfterTheTurn,
        };
        hand_over_in_order(app, member, about.flight, when).await;
    }
    Ok(())
}

/// Whether the running turn reads a message now, ahead of nothing the user asked for before.
async fn takes_words(member: &Member) -> bool {
    member.agent.queue().await.is_ok_and(|(waiting, state)| {
        state.steerable && !waiting.iter().any(|item| item.origin.is_user_send())
    })
}

/// Takes the requests the user no longer wants out of the queue. `Err`: one of them could not be.
async fn take_back(
    member: &Member,
    worker: &WorkerSnapshot,
    decision: &Decision,
) -> Result<(), String> {
    let ids = &decision.take_back;
    if ids.is_empty() {
        return Ok(());
    }
    let waits = |id: &&String| worker.queued_requests.iter().any(|one| one.id == **id);
    if let Some(unknown) = ids.iter().find(|id| !waits(id)) {
        return Err(format!(
            "No waiting request has the id {unknown}, and none was taken back."
        ));
    }
    match withdraw(member, ids).await {
        TakenBack::Done => Ok(()),
        // The stop that comes now ends that one too.
        TakenBack::InWork if decision.act == Act::Stop => Ok(()),
        TakenBack::InWork => Err(
            "A request you took back is what the running turn works on now. It goes on, unless \
             you `stop` it. Any other you listed no longer waits."
                .to_owned(),
        ),
        TakenBack::TooLate => Err(
            "A request you took back was finished already. Any other you listed no longer waits."
                .to_owned(),
        ),
        TakenBack::Unavailable => Err(
            "The requests could not be taken out of the queue. What `queued_requests` lists now \
             still waits, and will be carried out."
                .to_owned(),
        ),
    }
}

/// What became of the requests the user took back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TakenBack {
    /// None of them waits or runs any more.
    Done,
    /// The running turn has one of them.
    InWork,
    /// One was finished before.
    TooLate,
    /// The agent did not answer, or did not let one go: it is not known to be anywhere else
    /// than where it was, so nothing is stopped for it.
    Unavailable,
}

impl TakenBack {
    fn of(took: Result<TookBack, Unavailable>) -> Self {
        match took {
            Ok(TookBack {
                in_work: Some(_), ..
            }) => Self::InWork,
            Ok(TookBack {
                refused: Some(_), ..
            })
            | Err(_) => Self::Unavailable,
            Ok(TookBack { too_late: true, .. }) => Self::TooLate,
            Ok(_) => Self::Done,
        }
    }
}

/// Takes the user's waiting requests with these ids out of the queue, in one step at the agent.
async fn withdraw(member: &Member, ids: &[String]) -> TakenBack {
    let took = until_it_answers(patience(), || {
        member.agent.take_back(ids.to_vec(), FRONT_DESK.to_owned())
    })
    .await;
    let failed = match &took {
        Ok(took) => took.refused.as_ref(),
        Err(why) => Some(&why.0),
    };
    if let Some(why) = failed {
        eprintln!(
            "clarp-host: casual-director could not take requests of session {} back: {why}",
            member.record.session
        );
    }
    TakenBack::of(took)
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
    say_when_stopped: String,
) {
    let incoming = &about.flight.message;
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
    let mut handed = Ok(());
    for earlier in about.flight.earlier() {
        // Dealt with by its own flight meanwhile, it is not handed over behind that one's back.
        let still_open = || about.flight.waits_for(&earlier.id);
        handed = hand_over(app, member, &earlier, when, still_open).await;
        if handed.is_err() {
            break;
        }
    }
    if handed.is_ok() {
        handed = hand_over(app, member, incoming, when, || true).await;
    }
    // The work is stopped for words the worker has, never for words that were lost. What comes
    // after them need not wait until it is.
    if !landed(app, member, about.flight, handed).await {
        return;
    }
    let outcome = match when {
        Work::AfterTheTurn => match take_over(member, about.live_turn).await {
            Ok(TakenOver::Done) => {
                is_gone_within(member, about.live_turn, CANCEL_WAIT_TIMEOUT).await
            }
            Ok(TakenOver::NoTurn) => how_it_ended(member, &about.live_message_id).await,
            Ok(TakenOver::NotWaiting) if !runs(about.live_turn) => {
                how_it_ended(member, &about.live_message_id).await
            }
            _ => Stop::NotGone,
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
    let words = match outcome {
        Stop::Gone => say_when_stopped,
        Stop::EndedByItself | Stop::NotGone => {
            words_for(app, member, about, outcome, &say_when_stopped).await
        }
    };
    say(app, member, incoming, words, ack_trace).await;
}

/// How stopping a turn went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    Gone,
    EndedByItself,
    NotGone,
}

/// What the user hears where a stop went otherwise than the front desk wrote: it is told how, and
/// writes anew. The bare fact, where it has no words.
async fn words_for(
    app: &App,
    member: &Member,
    about: &About<'_>,
    outcome: Stop,
    unsaid: &str,
) -> String {
    let (what_happened, bare) = match outcome {
        Stop::NotGone => (
            "The running turn was told to stop and is not confirmed gone. This message is next, \
             and nothing has begun on it.",
            "I'm still waiting for the running work to stop. What you sent comes right after it.",
        ),
        Stop::Gone | Stop::EndedByItself => (
            "The turn had come to its own end before it could be stopped. Nothing was stopped, \
             and what it did stands. This message is being taken up now.",
            "That work had already finished when I got to this. I'm on what you sent now.",
        ),
    };
    let message = &about.flight.message;
    let question = Question {
        incoming: serde_json::json!({
            "event": "stop_outcome", "client_msg_id": message.id, "text": message.text,
            "what_happened": what_happened, "you_wrote_and_it_was_not_said": unsaid,
        }),
        not_carried_out: &[],
        schema: OUTCOME_SCHEMA,
        about_files: false,
    };
    let said = about.reader.clone().ask(app, member, &question).await;
    match said.and_then(|(said, _)| outcome_words(&said)) {
        Ok(words) => words,
        Err(why) => {
            eprintln!(
                "clarp-host: the front desk of session {} had no words for a stop: {why}",
                member.record.session
            );
            bare.to_owned()
        }
    }
}

/// The oldest of the user's waiting messages takes this turn's place, in one step at the agent:
/// a turn that ended meanwhile is not stopped, nor is the one that took these words up. The
/// messages behind it are read with it.
async fn take_over(member: &Member, turn: u64) -> Result<TakenOver, Unavailable> {
    until_it_answers(patience(), || {
        member
            .agent
            .take_over_first(TurnId(turn), FRONT_DESK.to_owned())
    })
    .await
}

/// How the turn about this message ended, which is gone already: stopped, as by a later message
/// that was dealt with first, or by itself.
async fn how_it_ended(member: &Member, message_id: &str) -> Stop {
    let became = member.agent.became(vec![message_id.to_owned()]).await;
    let stopped = became
        .is_ok_and(|became| became.get(message_id).copied() == Some(Became::StoppedBeforeAnAnswer));
    if stopped {
        Stop::Gone
    } else {
        Stop::EndedByItself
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

async fn is_gone_within(member: &Member, turn_id: u64, timeout: Duration) -> Stop {
    let deadline = Instant::now() + timeout;
    loop {
        let view = member.agent.view();
        let live = view.status.live.as_ref();
        if live.is_none_or(|live| live.turn.0 != turn_id) {
            return Stop::Gone;
        }
        if Instant::now() >= deadline {
            return Stop::NotGone;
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
    let handed = hand_over(app, member, &flight.message, work, || true).await;
    landed(app, member, flight, handed).await;
}

/// The message is dealt with: the worker has it, or the user is told that it does not. Returns
/// whether it has. A later message's flight may have been handing it over too, so the agent is
/// asked once more, and from then on nobody hands it over: what the user is told stays true.
async fn landed(app: &App, member: &Member, flight: &Flight, handed: Result<(), String>) -> bool {
    let Err(why) = handed else {
        flight.land();
        return true;
    };
    {
        let lock = app.casual_director.worker_lock(&member.record.agent_id);
        let _guard = lock.lock().await;
        let has_it = worker_has(member, &flight.message.id).await;
        flight.land();
        if has_it {
            return true;
        }
    }
    tell_not_handed_over(app, member, &flight.message, &why).await;
    false
}

async fn worker_has(member: &Member, message_id: &str) -> bool {
    let work = front_desk::work_id(message_id);
    let became = member.agent.became(vec![work.clone()]).await;
    became.is_ok_and(|became| became.contains_key(&work))
}

/// The user hears that a message of theirs reached nobody, whatever was said of it before.
async fn tell_not_handed_over(app: &App, member: &Member, message: &Message, why: &str) {
    eprintln!(
        "clarp-host: casual-director could not hand message {} of session {} to its worker: {why}",
        message.id, member.record.session
    );
    let trace = Trace {
        decision: "hand_over_failed",
        detail: Some(why),
        ..Trace::default()
    };
    emit_trace(app, member, &Reader::of(app, member), message, trace);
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
/// before, since handed over twice it is one message. `Err`: it does not, and why. It is tried
/// again for a while, one attempt at a time under the lock; once `wanted` says no, it is left be.
async fn hand_over(
    app: &App,
    member: &Arc<Member>,
    message: &Message,
    work: Work,
    wanted: impl Fn() -> bool,
) -> Result<(), String> {
    let mut forwarded = message.clone();
    forwarded.id = front_desk::work_id(&message.id);
    forwarded.marked = false;
    forwarded.unminted = true;
    // The user's own row shows these words already: no chat view shows them a second time.
    forwarded.origin = Origin::Trigger {
        name: FRONT_DESK.to_owned(),
    };
    let lock = app.casual_director.worker_lock(&member.record.agent_id);
    let sent = until_it_answers(patience(), || async {
        let _guard = lock.lock().await;
        if !wanted() {
            return Ok(None);
        }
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
        let to_worker = forwarded.clone();
        app.fleet
            .send_with_handoff(member, to_worker, Admission::Queue, None, marks, busy)
            .await
            .map(Some)
    })
    .await
    .map_err(|why| why.0)?;
    match sent {
        None => Ok(()),
        Some(Ok(sent)) => {
            if let Some(turn) = sent.turn
                && is_casual(app, member)
            {
                app.casual_director
                    .watch_turn(app.clone(), Arc::clone(member), turn.0);
            }
            Ok(())
        }
        // The trace has a message already. If it is this one, the worker has it.
        Some(Err(clarp_actor::TraceTaken)) => {
            if worker_has(member, &message.id).await {
                Ok(())
            } else {
                Err(clarp_actor::TRACE_TAKEN.to_owned())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_turn_that_has_the_request_is_one_that_works_on_it() {
        let took = |in_work, too_late, refused: Option<&str>| {
            TakenBack::of(Ok(TookBack {
                out: Vec::new(),
                in_work,
                too_late,
                refused: refused.map(str::to_owned),
            }))
        };
        assert_eq!(took(None, false, None), TakenBack::Done);
        assert_eq!(took(Some(TurnId(7)), true, None), TakenBack::InWork);
        assert_eq!(took(None, true, None), TakenBack::TooLate);
        assert_eq!(took(None, true, Some("held")), TakenBack::Unavailable);
        let failed = Err(Unavailable::new("the log is busy".into()));
        assert_eq!(TakenBack::of(failed), TakenBack::Unavailable);
    }
}
