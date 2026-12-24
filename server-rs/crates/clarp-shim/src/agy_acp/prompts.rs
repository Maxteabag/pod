//! The prompts of one turn: the turn's own message, and each message the Host sends while the
//! turn runs (`clarp_acp::agy::steer`), all on the one conversation that is open.
//!
//! agy 1.5 holds one prompt at a time. Sent a prompt while another runs, it answers the
//! running one at once as ended and goes on under the new one with both messages (seen on
//! 23 Nov 2026). The work is a chain that passes from prompt to prompt: an answer given while a
//! newer prompt is on its way is held, and the newer prompt takes the chain over the moment
//! Antigravity is seen at work on it (its first update after the answer before it) or answers
//! it. That is when its message is read, and its answer then covers every message the chain
//! carried. An error to the newer prompt before either is a refusal: its message is never
//! read, and the held answer stands.
//!
//! An answer alone is no sign that a message was taken. Antigravity can end a prompt at once
//! with nothing done (seen on 24 Dec 2026): no word, thought or tool call since the prompt
//! became its own, and no tokens spent. Such an answer to a message not read yet is a refusal
//! too, and the Host runs the message as a turn of its own. Only where a still newer prompt is
//! on its way does the message go on with that one, as the work does.
//!
//! It was seen where two prompts were sent together with nothing running yet. So a message
//! that comes before Antigravity is seen at work on such a prompt waits here until it is, or
//! until the prompt is answered: then the message goes next.
//!
//! A message read only after the turn's own message was answered is answered as a prompt of
//! its own on the same conversation, and its read comes after that answer: the Host makes it a
//! turn of its own in the same process. The driver goes on until every prompt it sent is
//! answered and the Host's input is closed (the shim closes it on the first settled line), or a
//! short while has passed: what comes later is left unread.

use std::collections::{BTreeSet, VecDeque};
use std::time::{Duration, Instant};

use clarp_acp::agy::{self as shared, Failure, steer};
use clarp_acp::client::{Answer, Ended, Handler};
use clarp_acp::method;
use serde_json::{Value, json};

use super::{
    Cut, Outcome, Result, Turn, early_for, emit, failed_for, mark_poisoned, read_out, said,
};

/// How long the driver waits, once nothing is open, for the Host to close its input: a message
/// the Host wrote before it read the last answer is still taken up; one that comes later is
/// left unread, and the Host runs it as a turn of its own.
const INPUT_CLOSES_WITHIN: Duration = Duration::from_secs(5);

/// How long a message held for a cut waits for a line end in what agy writes: then the reply
/// is cut where it is.
const LINE_END_WITHIN: Duration = Duration::from_secs(1);

/// How long a cut waits for the cancelled prompt's answer: then the held message goes as a
/// prompt all the same, and agy takes it as it takes any prompt sent while one runs.
const CUT_ANSWER_WITHIN: Duration = Duration::from_secs(8);

/// A message held to cut the reply agy is writing (owner request of 24 Nov 2026, clarp #753).
/// agy 1.5 reads a prompt sent while it writes only once it has written its whole answer: a
/// list of fifty goes on to the end before a "stop" is read. So the reply is cut at its next
/// line end: the prompt is cancelled there, and the message goes as the next prompt on the
/// same conversation, with the reply so far given back before it, since agy forgets the text
/// of a cancelled prompt (it keeps the tools it ran). The cut is no Stop: the turn goes on,
/// and the message is read and answered as any other.
struct Held {
    uuid: String,
    text: String,
    /// The cancel was sent.
    cancelled: bool,
    /// When the wait for the line end, or for the cancel's answer, is over.
    until: Instant,
}

/// A prompt sent and not answered.
struct Sent {
    id: u64,
    /// The message this prompt carries: the turn's own, or one the Host sent.
    uuid: String,
    /// The messages its answer covers, each of them read (or the turn's own).
    covers: Vec<String>,
    /// The messages it carries, until Antigravity is seen to take them: its own, after those
    /// of older prompts that were ended for it with nothing done.
    unread: Vec<String>,
    /// How much work was seen (`Record::work`) when it was sent, or when the prompt before it
    /// was answered: what is seen after that is work on this one.
    since: u64,
    /// What the answers of the chain it took over spent.
    spent: Value,
    /// The prompt was cancelled for a cut: its answer, whenever it comes, is no Stop.
    cut: bool,
}

/// An answer given while a newer prompt was on its way: the chain of work it ends, waiting for
/// the newer prompt to take it over.
struct Handed {
    /// The message whose prompt was answered.
    uuid: String,
    covers: Vec<String>,
    answer: Answer,
    spent: Value,
}

struct Prompts<'a> {
    session: &'a str,
    /// The turn's own message.
    own: &'a str,
    /// Antigravity's `promptCapabilities` from `initialize`, used when encoding attachments on
    /// steered `session/prompt` calls.
    capabilities: &'a Value,
    flight: VecDeque<Sent>,
    held: Option<Handed>,
    /// A message held for a cut of the reply agy writes, and those that came after it.
    cut: Option<Held>,
    after_cut: Vec<(String, String)>,
    /// Messages that came before Antigravity was seen at work on a prompt sent where nothing
    /// ran (`Record::fresh`), in order.
    early: Vec<(String, String)>,
    /// Whether a reply is cut for a message at all ([`steer::CUT_ENV`]).
    cuts_replies: bool,
    /// How the turn's own message was answered, once it was.
    outcome: Option<Outcome>,
    /// Every message the Host gave: each is sent, and read, at most once.
    given: BTreeSet<String>,
}

/// Sends the turn's own prompt and every message the Host sends while it runs, and waits until
/// each is answered or refused: how the turn's own message went.
pub(super) fn converse(
    turn: &mut Turn,
    session: &str,
    own: &str,
    first: Vec<Value>,
    capabilities: &Value,
    silence: Duration,
) -> Result<Outcome> {
    let id = turn.client.send_request(
        method::SESSION_PROMPT,
        json!({"sessionId": session, "prompt": first}),
    )?;
    super::phase("prompt", turn.record.launched)?;
    turn.record.prompting = true;
    turn.record.fresh = true;
    let mut prompts = Prompts {
        session,
        own,
        capabilities,
        flight: VecDeque::from([Sent {
            id,
            uuid: own.to_string(),
            covers: (!own.is_empty())
                .then(|| own.to_string())
                .into_iter()
                .collect(),
            unread: Vec::new(),
            since: turn.record.work,
            spent: Value::Null,
            cut: false,
        }]),
        held: None,
        cut: None,
        after_cut: Vec::new(),
        early: Vec::new(),
        cuts_replies: steer::cuts_replies(std::env::var(steer::CUT_ENV).ok().as_deref()),
        outcome: None,
        given: BTreeSet::new(),
    };
    // What the Host sent while the conversation was being opened comes first, in order.
    for line in std::mem::take(&mut turn.waiting) {
        prompts.owner(turn, &line)?;
    }
    let tool_silence = Duration::from_secs(shared::TOOL_SILENCE_MOST_SECS);
    let mut closing = None;
    loop {
        prompts.took(turn);
        if prompts.flight.is_empty() {
            if turn.owner_done || turn.stopping.is_some() {
                break;
            }
            let until = *closing.get_or_insert_with(|| Instant::now() + INPUT_CLOSES_WITHIN);
            match turn
                .client
                .wait_any(&[], INPUT_CLOSES_WITHIN, Some(until), &mut turn.record)?
            {
                Err(Ended::Owner(Some(line))) => prompts.owner(turn, &line)?,
                Err(Ended::Owner(None)) => turn.owner_done = true,
                Err(Ended::Interrupted) => turn.stop(session)?,
                Err(Ended::Woken) => {}
                Err(Ended::Silent | Ended::Closed) | Ok(_) => break,
            }
            continue;
        }
        // A tool that runs says nothing until it ends: a build or a test suite. The short
        // bound holds only while no tool call is open.
        let short = turn.record.open_tools.is_empty();
        let bound = if short { silence } else { tool_silence };
        let ids: Vec<u64> = prompts.flight.iter().map(|sent| sent.id).collect();
        let cut_until = prompts.cut.as_ref().map(|held| held.until);
        let deadline = match (turn.stopping, cut_until) {
            (Some(stop), Some(cut)) => Some(stop.min(cut)),
            (stop, cut) => stop.or(cut),
        };
        match turn
            .client
            .wait_any(&ids, bound, deadline, &mut turn.record)?
        {
            Ok((id, answer)) => {
                prompts.took(turn);
                prompts.answered(turn, id, answer)?;
            }
            Err(Ended::Owner(Some(line))) => prompts.owner(turn, &line)?,
            Err(Ended::Owner(None)) => turn.owner_done = true,
            Err(Ended::Interrupted) => {
                turn.stop(session)?;
                prompts.unhold(turn, "stopped")?;
            }
            Err(Ended::Woken) => {
                prompts.took(turn);
                prompts.woken(turn)?;
            }
            Err(Ended::Silent) if cut_until.is_some_and(|until| Instant::now() >= until) => {
                prompts.cut_over(turn)?;
            }
            Err(Ended::Silent)
                if short && turn.stopping.is_none() && !turn.record.open_tools.is_empty() => {}
            Err(how) => {
                prompts.took(turn);
                prompts.give_up(turn, how)?;
                break;
            }
        }
    }
    turn.record.prompting = false;
    Ok(match prompts.outcome {
        Some(outcome) => outcome,
        None if turn.stopping.is_some() => Outcome::Stopped,
        None => Outcome::Failed("Antigravity's turn ended before it answered".to_string()),
    })
}

impl Prompts<'_> {
    /// A line of the Host's: a message for the running turn. It goes as a prompt at once,
    /// unless Antigravity has yet to be seen at work on the prompt it was given last.
    fn owner(&mut self, turn: &mut Turn, line: &Value) -> Result<()> {
        let Some((uuid, text)) = steer::steered(line) else {
            emit(&said(
                "steer",
                json!({"sent": false, "why": "not a message"}),
            ))?;
            return Ok(());
        };
        // The turn's own message is never read again, and a message given twice is sent once.
        if uuid == self.own || !self.given.insert(uuid.clone()) {
            emit(&said(
                "steer",
                json!({"uuid": uuid, "sent": false, "why": "given before"}),
            ))?;
            return Ok(());
        }
        if turn.stopping.is_some() {
            emit(&said(
                "steer",
                json!({"uuid": uuid, "sent": false, "why": "stopped"}),
            ))?;
            return Ok(());
        }
        if turn.record.fresh {
            emit(&said(
                "steer",
                json!({"uuid": uuid, "sent": false, "why": "before agy is at work"}),
            ))?;
            self.early.push((uuid, text));
            return Ok(());
        }
        self.deliver(turn, uuid, text)
    }

    /// The messages that waited for Antigravity to be at work go, in order. One sent where
    /// nothing runs makes those after it wait again.
    fn deliver_early(&mut self, turn: &mut Turn) -> Result<()> {
        for (uuid, text) in std::mem::take(&mut self.early) {
            if turn.record.fresh {
                self.early.push((uuid, text));
            } else {
                self.deliver(turn, uuid, text)?;
            }
        }
        Ok(())
    }

    /// A message goes: at once, or held to cut the reply agy is writing.
    fn deliver(&mut self, turn: &mut Turn, uuid: String, text: String) -> Result<()> {
        if self.cut.is_some() {
            // One that comes while a message is held for a cut goes after it, in order.
            emit(&said(
                "steer",
                json!({"uuid": uuid, "sent": false, "why": "after a cut"}),
            ))?;
            self.after_cut.push((uuid, text));
            return Ok(());
        }
        if self.cuts(turn) {
            emit(&said("cut", json!({"uuid": uuid, "stage": "held"})))?;
            let cut_at_once = !turn.record.writing || turn.record.written.at_line_start();
            self.cut = Some(Held {
                uuid,
                text,
                cancelled: false,
                until: Instant::now() + LINE_END_WITHIN,
            });
            turn.record.cut = Cut::Line;
            if cut_at_once {
                // Thinking (no reply being written) or agy's last word ended a line: cut at once.
                self.cut_now(turn)?;
            }
            return Ok(());
        }
        let attachments = shared::attached(&text);
        self.send(turn, uuid, &text, &attachments)
    }

    /// Whether a message that comes now cuts the in-flight generation: agy is writing or
    /// thinking, no tool runs, no outliving subagent/daemon tool ran in this turn, and the
    /// prompt it works on is the only one sent. Else it goes at once, as a prompt agy takes
    /// over at the next invocation boundary.
    fn cuts(&self, turn: &Turn) -> bool {
        self.cuts_replies
            && (turn.record.writing || turn.record.thinking)
            && turn.record.open_tools.is_empty()
            && !turn.record.outliving_tool
            && self.held.is_none()
            && self.flight.len() == 1
            && self
                .flight
                .front()
                .is_some_and(|sent| sent.unread.is_empty())
    }

    /// The record saw what the cut waits for (the line end, or agy's stopping to write), or
    /// what the early messages wait for (agy at work).
    fn woken(&mut self, turn: &mut Turn) -> Result<()> {
        match turn.record.cut {
            Cut::Due => self.cut_now(turn)?,
            Cut::Missed => self.release(turn, false)?,
            Cut::None | Cut::Line | Cut::Cutting => {}
        }
        self.deliver_early(turn)
    }

    /// The prompt agy writes for is cancelled: the cut. What it writes from now on is left
    /// out, until the prompt's answer.
    fn cut_now(&mut self, turn: &mut Turn) -> Result<()> {
        let Some(held) = self.cut.as_mut().filter(|held| !held.cancelled) else {
            return Ok(());
        };
        let _ = turn
            .client
            .notify(method::SESSION_CANCEL, json!({"sessionId": self.session}));
        held.cancelled = true;
        held.until = Instant::now() + CUT_ANSWER_WITHIN;
        if let Some(front) = self.flight.front_mut() {
            front.cut = true;
        }
        // What agy writes for the cancelled prompt is left out until its answer, and what it
        // writes after that is a message of its own.
        turn.record.cut = Cut::Cutting;
        turn.record.writing = false;
        turn.record.thinking = false;
        turn.record.written = super::Written::default();
        // Not `cancel`, which is a Stop's: the turn goes on.
        emit(&said(
            "cut",
            json!({"uuid": held.uuid, "stage": "cancel", "session": self.session}),
        ))?;
        Ok(())
    }

    /// The wait the cut set is over: no line end came, so the reply is cut where it is; or
    /// the cancelled prompt did not answer, so the message goes all the same.
    fn cut_over(&mut self, turn: &mut Turn) -> Result<()> {
        match self.cut.as_ref().map(|held| held.cancelled) {
            Some(false) => self.cut_now(turn),
            Some(true) => self.release(turn, true),
            None => Ok(()),
        }
    }

    /// The held message goes as a prompt, after a cut with the reply so far before it, and
    /// the messages that came after it follow.
    fn release(&mut self, turn: &mut Turn, cut: bool) -> Result<()> {
        let Some(held) = self.cut.take() else {
            return Ok(());
        };
        // A cancelled prompt not answered yet (the bound passed) still has what it writes
        // left out, until it leaves the flight; what is left out from now on is kept, since it
        // may be the message's.
        if self.flight.iter().any(|sent| sent.cut) {
            turn.record.keep_late = true;
        } else {
            turn.record.cut = Cut::None;
        }
        // Extract attachments from the user's message alone (never from the cut reply prefix).
        let attachments = shared::attached(&held.text);
        let mut text = held.text;
        if cut {
            let reply = turn
                .record
                .answer_text
                .get(turn.record.since..)
                .unwrap_or_default();
            emit(&said(
                "cut",
                json!({"uuid": held.uuid, "stage": "sent", "given_back": reply.len(),
                       "left_out": turn.record.dropped}),
            ))?;
            if !reply.trim().is_empty() {
                text = steer::with_reply(reply, &text);
            }
        }
        turn.record.dropped = 0;
        self.send(turn, held.uuid, &text, &attachments)?;
        for (uuid, text) in std::mem::take(&mut self.after_cut) {
            let attachments = shared::attached(&text);
            self.send(turn, uuid, &text, &attachments)?;
        }
        Ok(())
    }

    /// A Stop, or the end of the wait: a message held for a cut, or for Antigravity to be at
    /// work, is not taken, and nothing names it but its refusal.
    fn unhold(&mut self, turn: &mut Turn, why: &str) -> Result<()> {
        turn.record.cut = Cut::None;
        turn.record.keep_late = false;
        turn.record.late.clear();
        let held = self.cut.take().map(|held| held.uuid);
        let after = std::mem::take(&mut self.after_cut)
            .into_iter()
            .map(|(uuid, _)| uuid);
        for uuid in held.into_iter().chain(after) {
            refuse(&uuid, &json!(why))?;
        }
        self.refuse_early(why)
    }

    /// The messages that waited for Antigravity to be at work are not sent.
    fn refuse_early(&mut self, why: &str) -> Result<()> {
        for (uuid, _) in std::mem::take(&mut self.early) {
            refuse(&uuid, &json!(why))?;
        }
        Ok(())
    }

    /// A message sent as a prompt: agy takes it over from the prompt it runs, if one runs.
    fn send(
        &mut self,
        turn: &mut Turn,
        uuid: String,
        text: &str,
        attachments: &[String],
    ) -> Result<()> {
        let content = super::prompt_blocks(attachments, text, self.capabilities)?;
        let sent = turn.client.send_request(
            method::SESSION_PROMPT,
            json!({"sessionId": self.session, "prompt": content}),
        );
        let Ok(id) = sent else {
            emit(&said(
                "steer",
                json!({"uuid": uuid, "sent": false, "why": "agy's input is closed"}),
            ))?;
            return Ok(());
        };
        emit(&said("steer", json!({"uuid": uuid, "sent": true})))?;
        if self.flight.is_empty() {
            turn.record.read_next = vec![uuid.clone()];
            turn.record.fresh = true;
        }
        self.flight.push_back(Sent {
            id,
            uuid: uuid.clone(),
            covers: Vec::new(),
            unread: vec![uuid],
            since: turn.record.work,
            spent: Value::Null,
            cut: false,
        });
        Ok(())
    }

    /// The record printed the read of the first prompt's messages: it takes over the chain.
    fn took(&mut self, turn: &mut Turn) {
        let took = std::mem::take(&mut turn.record.took);
        let Some(front) = self.flight.front_mut() else {
            return;
        };
        if took.is_empty() || front.unread != took {
            return;
        }
        front.unread.clear();
        if let Some(held) = self.held.take() {
            let mut covers = held.covers;
            covers.append(&mut front.covers);
            front.covers = covers;
            front.spent = held.spent;
        }
        front.covers.extend(took);
    }

    fn answered(&mut self, turn: &mut Turn, id: u64, mut answer: Answer) -> Result<()> {
        let own_cut = self.flight.iter().any(|sent| sent.id == id && sent.cut);
        // The answer of a prompt cancelled for a cut, in time or after the bound: agy stopped
        // where it was cut. A cut is no Stop: should this answer stand alone (the message
        // refused), it reads as ended.
        if own_cut
            && turn.stopping.is_none()
            && let Answer::Result(result) = &mut answer
            && result["stopReason"] == "cancelled"
        {
            result["stopReason"] = json!("end_turn");
        }
        if self.cut.is_some() && self.flight.front().is_some_and(|sent| sent.id == id) {
            // The prompt a message was held for answered. The held message goes first, so that
            // this answer hands the work over to it, as any answer given while a newer prompt
            // is on its way.
            let cut = self.cut.as_ref().is_some_and(|held| held.cancelled);
            turn.record.writing = false;
            turn.record.thinking = false;
            turn.record.written = super::Written::default();
            self.release(turn, cut)?;
        }
        // Answers come in the order the prompts were sent. One that passed over an older
        // prompt answered it too: what that one carried and had read goes with it.
        let Some(at) = self.flight.iter().position(|sent| sent.id == id) else {
            return Ok(());
        };
        turn.record.fresh = false;
        let work = turn.record.work;
        // Why the messages this prompt carries were not taken, if they were not.
        let refusal = (!self.flight[at].unread.is_empty())
            .then(|| {
                let worked = work > self.flight[at].since;
                refusal(&answer, worked, turn.stopping.is_some())
            })
            .flatten();
        // A refusal is no passing over: agy turned the newer prompt away and goes on with the
        // older one, whose answer is still to come.
        if let Some(why) = &refusal
            && at > 0
        {
            turn.record.gave_back = true;
            for uuid in self
                .flight
                .remove(at)
                .into_iter()
                .flat_map(|sent| sent.unread)
            {
                refuse(&uuid, why)?;
            }
            return Ok(());
        }
        // What is seen from here on is work on the next prompt.
        for newer in self.flight.iter_mut().skip(at + 1) {
            newer.since = work;
        }
        if refusal.as_ref().is_some_and(|why| why == EMPTY) && self.flight.len() > 1 {
            // Ended at once for the prompt after it, as agy ends any prompt a newer one comes
            // for: its messages go on with that one, and are read, or refused, with it.
            if let Some(mut ended) = self.flight.pop_front()
                && let Some(next) = self.flight.front_mut()
            {
                ended.unread.append(&mut next.unread);
                next.unread = ended.unread;
            }
            self.next_unread(turn);
            return Ok(());
        }
        // A prompt cancelled for a cut leaves the flight with this answer: its own, or one
        // that passed over it (agy never answered it). What agy writes next is not of it, and
        // a message of its own.
        let passes_cut = self.flight.iter().take(at).any(|sent| sent.cut);
        let late = if own_cut || passes_cut {
            turn.record.cut = Cut::None;
            turn.record.writing = false;
            turn.record.thinking = false;
            turn.record.written = super::Written::default();
            turn.record.keep_late = false;
            std::mem::take(&mut turn.record.late)
        } else {
            Vec::new()
        };
        let mut before: Vec<Sent> = self.flight.drain(..at).collect();
        let Some(mut sent) = self.flight.pop_front() else {
            return Ok(());
        };
        if turn.stopping.is_some() && !self.flight.is_empty() {
            // A prompt sent before the Stop becomes Antigravity's next: it is cancelled too,
            // so that nothing unread is worked on.
            let _ = turn
                .client
                .notify(method::SESSION_CANCEL, json!({"sessionId": self.session}));
        }
        for older in &mut before {
            let mut covers = std::mem::take(&mut older.covers);
            covers.append(&mut sent.covers);
            sent.covers = covers;
        }
        if let Some(why) = refusal {
            // Antigravity never took them: they are not read, and nothing names them. The
            // lines are for the record; the Host runs what no line says was read.
            turn.record.gave_back = true;
            for uuid in &sent.unread {
                refuse(uuid, &why)?;
            }
            self.next_unread(turn);
            if self.flight.is_empty() {
                // Those behind it run after it, in the order they were said.
                self.refuse_early("after a refusal")?;
                if let Some(held) = self.held.take() {
                    self.settle(turn, held)?;
                }
            }
            return Ok(());
        }
        let unread = std::mem::take(&mut sent.unread);
        if !unread.is_empty() {
            // Answered, and worked on: Antigravity took them, even with nothing said between.
            for uuid in &unread {
                read_out(uuid)?;
            }
            if let Some(held) = self.held.take() {
                let mut covers = held.covers;
                covers.append(&mut sent.covers);
                sent.covers = covers;
                sent.spent = held.spent;
            }
            sent.covers.extend(unread);
        }
        if passes_cut {
            // What agy wrote after the message went was the message's, since its answer
            // passed over the cancelled prompt: it follows the message's read. Had the
            // cancelled prompt answered, it would have been that prompt's, and left out.
            for message in late {
                turn.record.notification(&message)?;
            }
        }
        let mut spent = std::mem::take(&mut sent.spent);
        if let Answer::Result(result) = &answer {
            steer::add_usage(&mut spent, &result["usage"]);
        }
        let held = Handed {
            uuid: sent.uuid,
            covers: sent.covers,
            answer,
            spent,
        };
        if self.flight.is_empty() {
            // Nothing waits to be read now: a read held for this prompt was printed above.
            turn.record.read_next.clear();
            if turn.stopping.is_none() && matches!(held.answer, Answer::Result(_)) {
                // It was answered before any work was seen, so what waited for that goes now,
                // and takes the turn over from it.
                self.deliver_early(turn)?;
            }
            if self.flight.is_empty() {
                self.refuse_early("the prompt before it failed")?;
                return self.settle(turn, held);
            }
            self.held = Some(held);
            turn.record.since = turn.record.answer_text.len();
            Ok(())
        } else {
            // A newer prompt is on its way: this answer hands the work to it.
            self.held = Some(held);
            turn.record.since = turn.record.answer_text.len();
            self.next_unread(turn);
            Ok(())
        }
    }

    /// The first prompt's messages are read with Antigravity's next update, unless the turn
    /// was stopped: after a Stop nothing more is read.
    fn next_unread(&mut self, turn: &mut Turn) {
        turn.record.read_next = self
            .flight
            .front()
            .filter(|_| turn.stopping.is_none())
            .map(|sent| sent.unread.clone())
            .unwrap_or_default();
    }

    /// An answer that ends the chain: printed as Antigravity gave it, with what the whole
    /// chain spent, and the messages it covers.
    fn settle(&mut self, turn: &mut Turn, held: Handed) -> Result<()> {
        let text = std::mem::take(&mut turn.record.answer_text);
        turn.record.since = 0;
        turn.record.settled = true;
        // The answer ends the message being written, as the Host reads it: what agy writes
        // next is a message of its own.
        turn.record.writing = false;
        turn.record.thinking = false;
        let stopped = turn.stopping.is_some();
        let own = held.covers.iter().any(|uuid| uuid == self.own)
            || (self.own.is_empty() && self.outcome.is_none());
        // An answer that covers the turn's own message is told as its answer, so that how the
        // turn stopped (a limit, a refusal) is the turn's; else as that of the prompt answered.
        let tag = tag(self.own, &held.covers, &held.uuid);
        let outcome = match held.answer {
            Answer::Result(mut result) => {
                if held
                    .spent
                    .as_object()
                    .is_some_and(|spent| !spent.is_empty())
                {
                    result["usage"] = held.spent;
                }
                emit(&said("prompted", json!({"uuid": tag, "result": result})))?;
                emit(&steer::settled_line(false, &text, &held.covers))?;
                if stopped {
                    Outcome::Stopped
                } else {
                    Outcome::Answered
                }
            }
            Answer::Error(error) => {
                let said = shared::error_text(&error);
                if shared::classify(&said) == Failure::Signature {
                    mark_poisoned(self.session, turn.bound_profile.as_ref());
                }
                let failure = failed_for("prompt", &error, &tag)?;
                emit(&steer::settled_line(true, &said, &held.covers))?;
                if stopped { Outcome::Stopped } else { failure }
            }
        };
        if own && self.outcome.is_none() {
            self.outcome = Some(outcome);
        }
        Ok(())
    }

    /// The wait ended without an answer: Antigravity is gone or silent, or a Stop's wait is
    /// over. An answer already given stands; a message not read stays unread; work that was
    /// under way fails, unless it was stopped.
    fn give_up(&mut self, turn: &mut Turn, how: Ended) -> Result<()> {
        self.unhold(turn, "unanswered")?;
        if let Some(held) = self.held.take() {
            self.settle(turn, held)?;
        }
        turn.record.read_next.clear();
        let stopped = turn.stopping.is_some();
        for sent in self.flight.drain(..) {
            // Never taken: nothing reads as its answer.
            for uuid in &sent.unread {
                refuse(uuid, &json!("unanswered"))?;
            }
            // Under way: it failed, and says so for every message it carried. After a Stop
            // the Host ends those with the turn.
            if sent.unread.is_empty() && !stopped {
                let tag = tag(self.own, &sent.covers, &sent.uuid);
                let ended = early_for("prompt", how.clone(), &tag)?;
                let text = std::mem::take(&mut turn.record.answer_text);
                emit(&steer::settled_line(true, &text, &sent.covers))?;
                turn.record.settled = true;
                if sent.covers.iter().any(|uuid| uuid == self.own) || self.own.is_empty() {
                    self.outcome.get_or_insert(ended);
                }
            }
        }
        if stopped {
            let outcome = if matches!(how, Ended::Silent) {
                Outcome::ForcedStop
            } else {
                Outcome::Stopped
            };
            self.outcome.get_or_insert(outcome);
        }
        Ok(())
    }
}

/// The message an answer line names: the turn's own (`own`) where the answer covers it.
fn tag(own: &str, covers: &[String], answered: &str) -> String {
    if !own.is_empty() && covers.iter().any(|uuid| uuid == own) {
        own.to_string()
    } else {
        answered.to_string()
    }
}

/// The reason of a refusal by an answer with nothing done.
const EMPTY: &str = "empty_answer";

/// The line that says a message was not taken, and why.
fn refuse(uuid: &str, why: &Value) -> Result<()> {
    emit(&json!({"type": "steer_refused", "uuid": uuid, "reason": why}))?;
    Ok(())
}

/// Why an answer to a prompt whose messages were not read yet leaves them unread, if it does.
/// `worked`: Antigravity was seen at work on the prompt.
fn refusal(answer: &Answer, worked: bool, stopped: bool) -> Option<Value> {
    match answer {
        Answer::Error(error) => Some(error.clone()),
        Answer::Result(_) if stopped => Some(json!("stopped")),
        Answer::Result(result) if result["stopReason"] == "cancelled" => Some(json!("cancelled")),
        Answer::Result(result) => (!worked && !spent_any(&result["usage"])).then(|| json!(EMPTY)),
    }
}

/// Whether an answer says that tokens were spent on it.
fn spent_any(usage: &Value) -> bool {
    usage
        .as_object()
        .is_some_and(|usage| usage.values().any(|count| count.as_u64() > Some(0)))
}
