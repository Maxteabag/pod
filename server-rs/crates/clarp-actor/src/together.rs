//! The user's messages that waited behind a turn go to its tool with the turn's own message, as
//! one turn.
//!
//! The owner, on 23 Nov 2026, of an agent that answered his waiting messages one turn at a
//! time: "he should know what is going on". When a turn starts for a message of the user's
//! and more of the user's messages wait directly behind it, they are reserved for that turn
//! and read at once (`Command::Join` with `Join::together`, then `Command::JoinRead`), in the
//! same append: the same reservation a steered message has, so their rows enter the
//! conversation in order before the answer, the queue tells each one started, and they settle
//! with the turn. The prompt holds all of them, numbered in the order they were sent. Every
//! attempt of the turn is given the same prompt, rebuilt from what the log holds.
//!
//! Other agents' messages that waited behind another agent's go together the same way, each
//! under its sender's name, so that an agent whose helpers all reported while it worked is
//! started once and not once for each. They never share a prompt with the user's messages, nor
//! with one that is more than plain words between agents ([`plain_from_agent`]) or whose
//! sender's words have other readers ([`super::types::TurnPreferences::same_readers`]).

use clarp_kernel::agent::Command;
use clarp_kernel::conversation::Message;
use clarp_kernel::steering::Join;
use clarp_kernel::told;
use clarp_kernel::turn::{Admission, Origin, Outcome, Turn, TurnId};

use super::{Actor, ActorError, Outputs, steering};

/// The attempt a message's Claude input identity is named for when it goes into another
/// turn's prompt: an identity no attempt, steer or fork of its own ever has.
const TOGETHER_ATTEMPT: u32 = 2_001;

/// The reply to several utterances follows the one the caller most recently sent.
pub(super) fn reply_trace(carrier: &Message, latest: Option<&Message>) -> Option<String> {
    if (carrier.voice_call.is_some() || carrier.fluid.is_some())
        && let Some(trace) = latest.and_then(|one| one.trace_id.as_ref())
    {
        return Some(trace.clone());
    }
    carrier.trace_id.clone()
}

/// The agent that sent a message which may share a prompt with other agents' messages: one with
/// words and nothing that belongs to a turn of its own. Every field is named, so that one a
/// message gains is judged here before it can be read in another message's turn. `mark`: the
/// coordination mark of the message's turn, which says that the Host knows who sent it.
pub(super) fn plain_from_agent<'a>(message: &'a Message, mark: Option<&str>) -> Option<&'a str> {
    let Message {
        id: _,
        text,
        managed_model,
        origin,
        trace_id: _,
        sender,
        client: _,
        speak,
        text_chat,
        in_person,
        by_a_tool,
        queue_edit: _,
        unheard,
        call,
        voice_call,
        marked: _,
        unminted,
        host_epoch,
        sent_at_ms: _,
        intention,
        lockdown_gate,
        afresh_above,
        card,
        fluid,
        looked_up,
    } = message;
    let Origin::Agent { agent_id } = origin else {
        return None;
    };
    let known = !agent_id.is_empty()
        && mark == Some(agent_id.as_str())
        && sender.as_ref().is_some_and(|by| by.agent_id == *agent_id);
    let plain = managed_model.is_none()
        && !speak
        && !text_chat
        && !in_person
        && !by_a_tool
        && !unheard
        && call.is_none()
        && voice_call.is_none()
        && !unminted
        && host_epoch.is_none()
        && intention.is_none()
        && lockdown_gate.is_none()
        && afresh_above.is_none()
        && card.is_none()
        && fluid.is_none()
        && looked_up.is_empty();
    // A tool reads a prompt that begins so as a command of its own (`/compact`), which it is
    // only as the whole prompt.
    let command = text.trim_start().starts_with('/');
    (known && plain && !command).then_some(agent_id)
}

/// Who sent a message, as the agent that reads it knows them: the name, and the session it can
/// answer to.
pub(super) fn sender_label(message: &Message) -> String {
    if message.origin.is_user_send() {
        return "the user".to_owned();
    }
    let Some(sender) = &message.sender else {
        return "another agent".to_owned();
    };
    match (sender.name.trim(), sender.session.trim()) {
        ("", "") => sender.agent_id.clone(),
        ("", only) | (only, "") => only.to_owned(),
        (name, session) if name == session => name.to_owned(),
        (name, session) => format!("{name} ({session})"),
    }
}

/// The words of the messages a turn begins with, as its tool is given them: one alone as it is,
/// unless the user sent it before the last reply was finished (`before_reply`).
pub(super) fn prompt_of(messages: &[&Message], before_reply: bool) -> String {
    let theirs = |message: &&&Message| matches!(message.origin, Origin::Agent { .. });
    if messages.iter().filter(theirs).count() > 1 {
        let from: Vec<(String, &str)> = messages
            .iter()
            .map(|message| (sender_label(message), message.text.as_str()))
            .collect();
        return told::together_from_agents(&from);
    }
    let texts: Vec<&str> = messages.iter().map(|one| one.text.as_str()).collect();
    if before_reply {
        told::together_before_reply(&texts)
    } else {
        told::together(&texts)
    }
}

impl Actor {
    /// Whether the user sent every one of these messages, which the live turn begins with,
    /// before the agent had finished its last reply to them. Not so when that turn was cut short
    /// or answered another agent, whose reply the user is not shown. A spoken reply they did not
    /// hear, and a fluid call, are told of in words of their own ([`told::unheard`],
    /// `clarp_kernel::fluid`): nothing here may say that such a reply is not to be repeated.
    pub(super) fn sent_before_reply(
        &self,
        turn: TurnId,
        messages: &[&Message],
    ) -> Result<bool, ActorError> {
        let agent = self.recorder.agent();
        let (Some(Turn::Starting(starting)), Some(last)) = (agent.live(), agent.last()) else {
            return Ok(false);
        };
        let gathered = agent.gathered(turn);
        let in_time = |accepted_at_ms: i64| accepted_at_ms < last.ended_at_ms;
        Ok(starting.id == turn
            && last.outcome == Outcome::Completed
            && last.origin.is_user_send()
            // Words steered into an earlier attempt came after that reply.
            && messages.len() == gathered.len() + 1
            && in_time(starting.accepted_at_ms)
            && gathered.iter().all(|one| in_time(one.accepted_at_ms))
            && messages.iter().all(|one| {
                one.origin.is_user_send() && !one.unheard && one.fluid.is_none()
            })
            && self.mark(turn.0)?.is_none()
            && self.mark(last.id.0)?.is_none())
    }

    /// The messages a turn's prompt holds after its own, in the order they were sent.
    /// At the start of the turn's first attempt (`gather`) those that wait directly behind its
    /// message are taken into it first; a later attempt is given what the first took.
    pub(super) fn together(
        &mut self,
        turn: TurnId,
        carrier: Option<&Message>,
        out: &mut Outputs,
        now_ms: i64,
    ) -> Result<Vec<Message>, ActorError> {
        if let Some(carrier) = carrier {
            self.gather(turn, carrier, out, now_ms)?;
        }
        self.recorder
            .agent()
            .gathered(turn)
            .iter()
            .map(|gathered| self.message_at(gathered.message_seq))
            .collect()
    }

    fn gather(
        &mut self,
        turn: TurnId,
        carrier: &Message,
        out: &mut Outputs,
        now_ms: i64,
    ) -> Result<(), ActorError> {
        let agent = self.recorder.agent();
        let from_agent = matches!(carrier.origin, Origin::Agent { .. });
        let same_readers = self
            .turn_settings
            .as_ref()
            .filter(|_| from_agent)
            .and_then(|settings| settings().same_readers);
        // The agents whose messages the prompt holds so far.
        let mut senders: Vec<String> = match &carrier.origin {
            Origin::Agent { agent_id } => vec![agent_id.clone()],
            _ => Vec::new(),
        };
        let mut taken = Vec::new();
        for next in agent.waiting_together() {
            let Some(queued) = agent.waiting().find(|queued| queued.id == next) else {
                break;
            };
            // A message that cannot be read here is left to its own turn, which says so: the
            // turn that starts now is not held back by it.
            let Ok(message) = self.message_at(queued.message_seq) else {
                break;
            };
            let Ok(mark) = self.mark(next.0) else {
                break;
            };
            // What cannot share the prompt keeps its own turn. Stop at that boundary to
            // preserve the order of the words. A message that is to take a turn's place keeps
            // its own too, but in a fluid call: the words of two that came while one turn was
            // on its way out are answered as one, or the newest would wait for the other's turn.
            let fluid = carrier.fluid.is_some() && message.fluid.is_some();
            let goes = if queued.admission == Admission::Direct && !fluid {
                false
            } else if from_agent {
                plain_from_agent(&message, mark.as_deref()).is_some_and(|by| {
                    let shares = senders.iter().all(|other| {
                        other == by || same_readers.as_ref().is_some_and(|same| same(other, by))
                    });
                    if shares {
                        senders.push(by.to_owned());
                    }
                    shares
                })
            } else {
                // A different call, legacy call header or carried message.
                message.can_be_read_together()
                    && message.voice_call == carrier.voice_call
                    && mark.is_none()
            };
            if !goes {
                break;
            }
            taken.push((next, message));
        }
        if taken.is_empty() {
            return Ok(());
        }
        let mut batch = self.recorder.batch();
        // What the queue is told waits for the write: a batch that is not written told nothing.
        let mut told = Outputs::default();
        for (next, message) in taken {
            let uuid = clarp_kernel::takeover::attempt_prompt_uuid(
                &self.profile.agent_id,
                next.0,
                message.trace_id.as_deref(),
                TOGETHER_ATTEMPT,
            );
            let join = Join {
                into: turn,
                uuid,
                recovery: None,
                together: true,
            };
            if batch
                .command(Command::Join { turn: next, join }, now_ms)
                .is_err()
            {
                // What was taken before this one stands, and the rest waits for its own turn.
                break;
            }
            if batch
                .command(Command::JoinRead { turn: next }, now_ms)
                .is_err()
            {
                // A reservation is never written without its read: nothing of this batch is,
                // and every message waits for its own turn.
                return Ok(());
            }
            steering::queue_started(&batch, &mut told, next, &message);
        }
        if told.joined_reads.is_empty() {
            return Ok(());
        }
        batch.commit()?;
        out.joined_reads.extend(told.joined_reads);
        out.changed.conversation = true;
        out.changed.queue = true;
        Ok(())
    }

    /// Whether this is the agent's running turn and its owner sent in person whatever it was given
    /// to read until now ([`Message::in_person`]): the message that began it, and each that came
    /// into it since. One that anybody else began is not theirs because they say something in it, and
    /// one of theirs is not any more once it was given another agent's words.
    pub fn owners_turn(&self, turn: u64) -> Result<bool, ActorError> {
        if self.running_trace(turn)?.is_none() {
            return Ok(false);
        }
        let (agent, turn) = (self.recorder.agent(), TurnId(turn));
        // One that its tool has not said it read yet may be what it acts on already.
        let given = agent.joins().values().filter(|one| one.join.into == turn);
        let given = given.map(|one| one.message_seq);
        for seq in Self::cut_short_seqs(agent, turn).into_iter().chain(given) {
            if !self.message_at(seq)?.in_person {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
