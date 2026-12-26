//! A reply cut for a message: held until the reply's next line end, the running prompt
//! cancelled there, and the message sent with the reply so far before it.

use std::time::{Duration, Instant};

use clarp_acp::agy::{self as shared, steer};
use clarp_acp::method;
use serde_json::json;

use super::super::{Cut, Result, Turn, Written, emit, said};
use super::{Prompts, refuse};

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
pub(super) struct Held {
    uuid: String,
    text: String,
    /// The cancel was sent.
    pub(super) cancelled: bool,
    /// When the wait for the line end, or for the cancel's answer, is over.
    pub(super) until: Instant,
}

impl Prompts<'_> {
    /// Whether a message that comes now cuts the in-flight generation: agy is writing or
    /// thinking, no tool runs, no outliving subagent/daemon tool ran in this turn, and the
    /// prompt it works on is the only one sent. Else it goes at once, as a prompt agy takes
    /// over at the next invocation boundary.
    pub(super) fn cuts(&self, turn: &Turn) -> bool {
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

    /// The message is held until the reply agy is writing can be cut.
    pub(super) fn hold(&mut self, turn: &mut Turn, uuid: String, text: String) -> Result<()> {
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
        Ok(())
    }

    /// The prompt agy writes for is cancelled: the cut. What it writes from now on is left
    /// out, until the prompt's answer.
    pub(super) fn cut_now(&mut self, turn: &mut Turn) -> Result<()> {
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
        turn.record.written = Written::default();
        // Not `cancel`, which is a Stop's: the turn goes on.
        emit(&said(
            "cut",
            json!({"uuid": held.uuid, "stage": "cancel", "session": self.session}),
        ))?;
        Ok(())
    }

    /// The wait the cut set is over: no line end came, so the reply is cut where it is; or
    /// the cancelled prompt did not answer, so the message goes all the same.
    pub(super) fn cut_over(&mut self, turn: &mut Turn) -> Result<()> {
        match self.cut.as_ref().map(|held| held.cancelled) {
            Some(false) => self.cut_now(turn),
            Some(true) => self.release(turn, true),
            None => Ok(()),
        }
    }

    /// The held message goes as a prompt, after a cut with the reply so far before it, and
    /// the messages that came after it follow.
    pub(super) fn release(&mut self, turn: &mut Turn, cut: bool) -> Result<()> {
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
    pub(super) fn unhold(&mut self, turn: &mut Turn, why: &str) -> Result<()> {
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
}
