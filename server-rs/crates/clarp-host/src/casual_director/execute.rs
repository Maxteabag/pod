//! Carries out what the front desk chose for a user's message: says it, hands the message to the
//! worker, or stops the worker for it. What cannot be done is not done, and is said back in
//! words the front desk can choose again by.
//!
//! Whatever it says will happen is in the worker's queue, or kept as undecided in the agent's log
//! until it is. The worker is handed the user's own words and nothing else. What waits is read together, in
//! the order it was sent, by the next turn that starts, so no turn is ever about older words
//! than the turn before it.

use std::sync::Arc;
use std::time::{Duration, Instant};

use clarp_actor::{DeskReply, Progress, TakenOver, TookBack};
use clarp_kernel::conversation::{Entry, Message};
use clarp_kernel::front_desk::{self, Became};
use clarp_kernel::turn::{Admission, FRONT_DESK, TurnId};
use clarp_kernel::while_busy::WhileBusy;

use crate::agent::{Busy, Unavailable};
use crate::edge::App;
use crate::fleet::Member;

use super::decision::{Act, Decision, OUTCOME_SCHEMA, When, outcome_words};
use super::flights::Flight;
use super::patience::{LONGEST_WAIT, patience, until_it_answers};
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

/// What a decision was made about, and how things stood as it was made.
pub(super) struct About<'a> {
    pub(super) flight: &'a Flight,
    /// What the user wrote, the oldest first, and the newest of it, which the answer is under.
    pub(super) messages: &'a [Message],
    pub(super) newest: &'a Message,
    pub(super) reader: &'a Reader,
    pub(super) live_turn: TurnId,
    pub(super) live_message_id: String,
    pub(super) live_trace_id: Option<String>,
    /// How far the conversation had got then.
    pub(super) seen: u64,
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
    let worker = &about.worker;
    if decision.act == Act::Stop && !worker.for_the_chat {
        return Err(
            "The running turn is another agent's, and no message of the user's stops it. Handed \
             over, this message goes ahead of it."
                .to_owned(),
        );
    }
    if decision.act == Act::Stop && !can_be_stopped(member).await {
        return Err(
            "The running turn is one no message of the user's can stop: a goal they set, or \
             upkeep of your session. It goes on, and a message handed over is read after it."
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
        turn_id: Some(about.live_turn.0),
        worker_steerable: worker.takes_words_now,
        decision: name,
        mode,
        detail: Some(&detail),
        elapsed_ms: about.started.elapsed().as_millis() as u64,
    };
    emit_trace(app, member, about.reader, about.newest, trace);
    let reply = decision.say.map(|say| DeskReply {
        beside: Some(about.live_turn),
        seen: Some(about.seen),
        ..reply_to(app, member, about.newest, say)
    });
    match (decision.act, decision.when) {
        (Act::Stop, _) => {
            stop_and_take_up(app, member, &about, reply.unwrap_or_default()).await;
        }
        (Act::Reply, _) => {
            let mut reply = reply.unwrap_or_default();
            reply.decides = ids(about.messages);
            if !say(app, member, reply).await {
                return Err(
                    "It was not said: the running turn came to its end meanwhile, the user wrote \
                     more or was told something else in your name, or the chat could not be \
                     written to. What you took back stays out of the queue."
                        .to_owned(),
                );
            }
        }
        // Where it is out of date only the words are dropped: the worker has the message.
        // Said first, so that the turn is told of it with the message, which the log keeps as
        // undecided until the worker has it.
        (Act::HandOver, When::Now) => {
            if let Some(reply) = reply {
                say(app, member, reply).await;
            }
            hand_over_in_order(app, member, about.flight, about.messages, Work::WhenItCan).await;
        }
        // Said once it is in the queue. A turn that ended meanwhile has the worker on it.
        (Act::HandOver, When::AfterTheTurn) => {
            let work = Work::AfterTheTurn;
            if hand_over_in_order(app, member, about.flight, about.messages, work).await
                && let Some(reply) = reply
            {
                say(app, member, reply).await;
            }
        }
    }
    Ok(())
}

fn ids(messages: &[Message]) -> Vec<String> {
    messages.iter().map(|message| message.id.clone()).collect()
}

/// Whether the running turn reads a message now, ahead of nothing the user asked for before.
async fn takes_words(member: &Member) -> bool {
    member.agent.queue().await.is_ok_and(|(waiting, state)| {
        state.steerable && !waiting.iter().any(|item| item.origin.is_user_send())
    })
}

async fn can_be_stopped(member: &Member) -> bool {
    // One that does not answer is asked to stop, and what came of that is told.
    let queue = member.agent.queue().await;
    !queue.is_ok_and(|(_, state)| !state.cuttable)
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

/// The front desk's answer to this message.
fn reply_to(app: &App, member: &Member, message: &Message, text: String) -> DeskReply {
    DeskReply {
        id: front_desk::reply_id(&message.id),
        text,
        trace_id: message.trace_id.clone(),
        speak: message.speak && !is_casual(app, member),
        ..DeskReply::default()
    }
}

/// Says it, unless it is out of date. `false`: it is not in the chat.
async fn say(app: &App, member: &Member, reply: DeskReply) -> bool {
    match until_it_answers(patience(), || member.agent.desk_reply(reply.clone())).await {
        Ok(Progress::Stale(_)) => false,
        Ok(Progress::Said | Progress::IdTaken) => {
            app.casual_director.note_visible(&member.record.agent_id);
            true
        }
        Err(why) => {
            eprintln!(
                "clarp-host: the front desk could not write its reply {} to session {}: {}",
                reply.id, member.record.session, why.0
            );
            false
        }
    }
}

/// Puts what the user sent in the running turn's place, and says so once that turn is gone.
/// Everything of theirs that waits goes with it, also what they sent before it and nobody has
/// decided about yet: words that came later than this turn's would be about older things.
async fn stop_and_take_up(
    app: &App,
    member: &Arc<Member>,
    about: &About<'_>,
    mut say_when_stopped: DeskReply,
) {
    let runs = |turn: TurnId| {
        let view = member.agent.view();
        let live = view.status.live.as_ref();
        live.is_some_and(|live| live.turn == turn)
    };
    // Another turn than the one the message was about is not stopped for it, and nothing is
    // said to have been stopped.
    let when = if runs(about.live_turn) {
        Work::AfterTheTurn
    } else {
        Work::WhenItCan
    };
    let mut all = Vec::new();
    for earlier in about.flight.earlier() {
        if !is_settled(member, std::slice::from_ref(&earlier)).await {
            all.push(earlier);
        }
    }
    let before = all.len();
    all.extend_from_slice(about.messages);
    let handed = match start_on(app, member, &all).await {
        Ok(true) => Ok(()),
        Err(why) => Err(why),
        Ok(false) => {
            let mut handed = Ok(());
            for earlier in &all[..before] {
                // Dealt with by its own flight meanwhile, it is not handed over behind that
                // one's back.
                let still_open = || about.flight.waits_for(&earlier.id);
                handed = hand_over(app, member, earlier, when, still_open).await;
                if handed.is_err() {
                    break;
                }
            }
            match handed {
                Ok(()) => hand_over_each(app, member, about.messages, when).await,
                failed => failed,
            }
        }
    };
    // The work is stopped for words the worker has, never for words that were lost. What comes
    // after them need not wait until it is.
    if !landed(app, member, about.flight, about.messages, when, handed).await {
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
            _ => Stop::NotAsked,
        },
        Work::WhenItCan => how_it_ended(member, &about.live_message_id).await,
    };
    let trace_id = say_when_stopped.trace_id.take();
    let orig_trace = about
        .live_trace_id
        .as_deref()
        .filter(|orig| !orig.is_empty() && Some(*orig) != trace_id.as_deref());
    let orig_needs_closure = match orig_trace {
        Some(orig) => !trace_has_visible_reply(member, orig).await,
        None => false,
    };
    say_when_stopped.trace_id = if orig_needs_closure {
        orig_trace.map(str::to_owned)
    } else {
        trace_id
    };
    if outcome != Stop::Gone {
        let unsaid = &say_when_stopped.text;
        say_when_stopped.text = words_for(app, member, about, outcome, unsaid).await;
    }
    // The turn it was beside is gone, and it is true until the worker is over with the message.
    say_when_stopped.beside = None;
    say_when_stopped.seen = None;
    say_when_stopped.ahead_of = ids(about.messages);
    if !say(app, member, say_when_stopped).await {
        let trace = Trace {
            decision: "stop_words_dropped",
            ..Trace::default()
        };
        emit_trace(app, member, about.reader, about.newest, trace);
    }
}

/// How stopping a turn went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    Gone,
    EndedByItself,
    /// It was told to stop, and still runs.
    NotGone,
    /// It could not be told to stop, and goes on.
    NotAsked,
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
        Stop::NotAsked => (
            "The running turn could not be told to stop, and goes on. This message is with your \
             main session, and is taken up by that turn or right after it.",
            "I couldn't stop the running work. What you sent is next.",
        ),
        Stop::Gone | Stop::EndedByItself => (
            "The turn had come to its own end before it could be stopped. Nothing was stopped, \
             and what it did stands. This message is being taken up now.",
            "That work had already finished when I got to this. I'm on what you sent now.",
        ),
    };
    let mut incoming = super::incoming(about.messages);
    incoming["event"] = "stop_outcome".into();
    incoming["what_happened"] = what_happened.into();
    incoming["you_wrote_and_it_was_not_said"] = unsaid.into();
    let question = Question {
        incoming,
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
async fn take_over(member: &Member, turn: TurnId) -> Result<TakenOver, Unavailable> {
    until_it_answers(patience(), || {
        member.agent.take_over_first(turn, FRONT_DESK.to_owned())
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

async fn is_gone_within(member: &Member, turn: TurnId, timeout: Duration) -> Stop {
    let deadline = Instant::now() + timeout;
    loop {
        let view = member.agent.view();
        let live = view.status.live.as_ref();
        if live.is_none_or(|live| live.turn != turn) {
            return Stop::Gone;
        }
        if Instant::now() >= deadline {
            return Stop::NotGone;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Hands these messages over once everything the user sent before them has been dealt with: what
/// was chosen for those may take longer. Returns whether the worker has them.
pub(super) async fn hand_over_in_order(
    app: &App,
    member: &Arc<Member>,
    flight: &Flight,
    messages: &[Message],
    work: Work,
) -> bool {
    flight.earlier_landed().await;
    let handed = hand_over_each(app, member, messages, work).await;
    landed(app, member, flight, messages, work, handed).await
}

async fn hand_over_each(
    app: &App,
    member: &Arc<Member>,
    messages: &[Message],
    work: Work,
) -> Result<(), String> {
    for (at, message) in messages.iter().enumerate() {
        if start_on(app, member, &messages[at..]).await? {
            return Ok(());
        }
        hand_over(app, member, message, work, || true).await?;
    }
    Ok(())
}

/// Gives a worker that does nothing these messages for one turn. `false`: it is at work. Sent one
/// after the other, the first would begin a turn that knows nothing of those behind it.
async fn start_on(app: &App, member: &Arc<Member>, messages: &[Message]) -> Result<bool, String> {
    let desk = &app.casual_director;
    if messages.len() < 2 || member.agent.view().status.live.is_some() {
        return Ok(false);
    }
    let lock = desk.worker_lock(&member.record.agent_id);
    let started = until_it_answers(patience(), || async {
        let _guard = lock.lock().await;
        member.agent.hand_over_together(messages.to_vec()).await
    })
    .await
    .map_err(|why| why.0)?;
    if started
        && is_casual(app, member)
        && let Some(live) = &member.agent.view().status.live
    {
        desk.watch_turn(app.clone(), Arc::clone(member), live.turn.0);
    }
    Ok(started)
}

/// The messages are dealt with, and their flight lands: the worker has them, or the user is told
/// that it does not. Where the agent takes neither, it is asked again for as long as there is
/// one: nobody else would. Returns whether the worker has them.
async fn landed(
    app: &App,
    member: &Arc<Member>,
    flight: &Flight,
    messages: &[Message],
    work: Work,
    mut handed: Result<(), String>,
) -> bool {
    loop {
        let Err(why) = handed else {
            flight.land();
            return true;
        };
        {
            // Under the lock nobody hands them over, so what the user is told is true, and stays
            // so: once the flight has landed, nobody will.
            let lock = app.casual_director.worker_lock(&member.record.agent_id);
            let _guard = lock.lock().await;
            // An agent that does not answer may have them: then nothing is said.
            if let Ok(left) = member.agent.undecided().await {
                if !any_of(messages, &left) {
                    flight.land();
                    return true;
                }
                if tell_not_handed_over(app, member, messages, &why).await {
                    flight.land();
                    return false;
                }
            }
        }
        if member.agent.accepting_work().is_err() {
            return false;
        }
        tokio::time::sleep(LONGEST_WAIT).await;
        flight.earlier_landed().await;
        handed = hand_over_each(app, member, messages, work).await;
    }
}

/// Whether the agent's log says of all these messages that they are dealt with.
pub(super) async fn is_settled(member: &Member, messages: &[Message]) -> bool {
    let left = member.agent.undecided().await;
    left.is_ok_and(|left| !any_of(messages, &left))
}

fn any_of(messages: &[Message], ids: &[String]) -> bool {
    messages.iter().any(|message| ids.contains(&message.id))
}

/// The user hears that what they sent reached nobody, whatever was said of it before. `false`:
/// that could not be told.
async fn tell_not_handed_over(app: &App, member: &Member, messages: &[Message], why: &str) -> bool {
    let Some(newest) = messages.last() else {
        return true;
    };
    let notice = DeskReply {
        id: front_desk::reply_id(&format!("failed-{}", newest.id)),
        decides: ids(messages),
        ..reply_to(app, member, newest, NOT_HANDED_OVER.to_owned())
    };
    eprintln!(
        "clarp-host: casual-director could not hand message {} of session {} to its worker: {why}",
        newest.id, member.record.session
    );
    if member.agent.desk_reply(notice).await.is_err() {
        return false;
    }
    app.casual_director.note_visible(&member.record.agent_id);
    let trace = Trace {
        decision: "hand_over_failed",
        detail: Some(why),
        ..Trace::default()
    };
    emit_trace(app, member, &Reader::of(member), newest, trace);
    true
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
    let forwarded = front_desk::handover(message);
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
        Some(Err(clarp_actor::TraceTaken)) => Err(clarp_actor::TRACE_TAKEN.to_owned()),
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
