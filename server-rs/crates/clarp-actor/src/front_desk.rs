//! What a turn is told of the words said in the agent's name while its tool worked, read from
//! the log ([`clarp_kernel::front_desk`]).

use std::collections::BTreeSet;

use clarp_kernel::chat_view::{View, prompt_with_reminder};
use clarp_kernel::conversation::{Entry, Message};
use clarp_kernel::front_desk::{self, Became, Line, Said};
use clarp_kernel::journal::kind;
use clarp_kernel::turn::TurnId;
use clarp_ports::log::{Item, Kinds, Seq};

use serde::{Deserialize, Serialize};

use super::{Actor, ActorError, Admission, Marks, NewItem, Outputs, conversation, record_item};

const ROWS_AT_A_TIME: usize = 64;

/// Where the prompt goes that the thread is told with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Told {
    /// It opens a turn.
    AtTheStart,
    /// It is read into the turn that runs, which knows what its own prompt told.
    MidTurn,
}

/// The user's messages the front desk has not decided about, oldest first, and the run of the
/// Host whose front desk has them.
#[derive(Debug, Serialize, Deserialize)]
struct Undecided {
    epoch: String,
    messages: Vec<String>,
}

pub(super) fn undecided_item(
    epoch: &str,
    messages: &[String],
    now_ms: i64,
) -> Result<NewItem, ActorError> {
    let record = Undecided {
        epoch: epoch.to_owned(),
        messages: messages.to_vec(),
    };
    record_item(
        kind::UNDECIDED,
        kind::UNDECIDED_KEY.to_owned(),
        &record,
        now_ms,
    )
}

/// Store the full set of questions beside a grouped answer. Older readers
/// ignore this extra journal field and continue to render the same reply.
pub(crate) fn attach_questions(item: &mut NewItem, ids: &[String]) -> Result<(), ActorError> {
    if ids.is_empty() {
        return Ok(());
    }
    let invalid = |e: serde_json::Error| ActorError::Corrupt(e.to_string());
    let mut body: serde_json::Value = serde_json::from_slice(&item.body).map_err(invalid)?;
    body["answered_messages"] = serde_json::json!(ids);
    item.body = serde_json::to_vec(&body).map_err(invalid)?;
    Ok(())
}

impl Actor {
    /// What is still undecided once these messages are dealt with.
    pub(super) fn undecided_without(&self, decided: &[String]) -> Vec<String> {
        let mut left = self.undecided.clone();
        left.retain(|id| !decided.contains(id));
        left
    }

    /// The user's messages the front desk has not decided about, oldest first.
    pub fn undecided(&self) -> &[String] {
        &self.undecided
    }

    pub(super) fn now_undecided(
        &mut self,
        left: Vec<String>,
        now_ms: i64,
    ) -> Result<(), ActorError> {
        if left == self.undecided {
            return Ok(());
        }
        let mut batch = self.recorder.batch();
        batch.item(undecided_item(&self.profile.epoch, &left, now_ms)?);
        batch.commit()?;
        self.undecided = left;
        Ok(())
    }

    /// The messages a front desk went away from, with the Host it ran in, are the worker's. What
    /// the front desk had said of them stands in the note they come with.
    pub(super) fn take_up_undecided(
        &mut self,
        out: &mut Outputs,
        now_ms: i64,
    ) -> Result<(), ActorError> {
        let Some(item) = self.recorder.log().find(kind::UNDECIDED_KEY)? else {
            return Ok(());
        };
        let record: Undecided = serde_json::from_slice(&item.body)
            .map_err(|error| ActorError::Corrupt(format!("log item {}: {error}", item.seq)))?;
        self.undecided = record.messages;
        // The agent was opened again under a Host whose front desk still has them.
        if record.epoch == self.profile.epoch || self.require_here().is_err() {
            return Ok(());
        }
        out.absorb(self.hand_over_undecided(now_ms)?);
        Ok(())
    }

    /// Nobody decides about the messages that are undecided: the worker gets all of them.
    pub(super) fn hand_over_undecided(&mut self, now_ms: i64) -> Result<Outputs, ActorError> {
        let mut messages = Vec::new();
        for id in &self.undecided {
            if let Some(row) = self.recorder.log().find(id)?
                && let Some(Entry::Message(message)) = entry_of(&row)?
            {
                messages.push(message);
            }
        }
        let out = self.queue_together(&messages, now_ms)?;
        self.now_undecided(Vec::new(), now_ms)?;
        Ok(out)
    }

    /// Hands the worker, which does nothing, those of these messages of the user's that are still
    /// undecided: one turn reads them all. `false`: a turn runs, and nothing was done.
    pub fn hand_over_together(
        &mut self,
        messages: &[Message],
        now_ms: i64,
    ) -> Result<(bool, Outputs), ActorError> {
        if self.recorder.agent().live().is_some() {
            return Ok((false, Outputs::default()));
        }
        let mut left = messages.to_vec();
        left.retain(|message| self.undecided.contains(&message.id));
        Ok((true, self.queue_together(&left, now_ms)?))
    }

    /// Queues messages of the user's word for word, in the order they were sent, before a turn
    /// starts on the first of them. One that was handed over before is one message.
    pub(super) fn queue_together(
        &mut self,
        messages: &[Message],
        now_ms: i64,
    ) -> Result<Outputs, ActorError> {
        let marks = Marks {
            user_word: true,
            wait_for_turn: true,
            ..Marks::default()
        };
        let mut out = Outputs::default();
        let mut effects = Vec::new();
        for message in messages {
            let work = front_desk::handover(message);
            let taken = self.accept(&work, Admission::Queue, Vec::new(), None, &marks, now_ms)?;
            if !taken.duplicate {
                out.changed.conversation |= taken.entered;
                out.changed.status |= !taken.effects.is_empty();
                out.changed.queue = true;
                effects.extend(taken.effects);
            }
        }
        self.unstored_changes = 0;
        self.carry_out(effects, &mut out, now_ms)?;
        Ok(out)
    }

    /// The user's messages that are still undecided belong to the conversation that begins now.
    pub(super) fn keep_undecided_rows(&mut self) -> Result<(), ActorError> {
        let mut rows = Vec::new();
        for id in &self.undecided {
            rows.extend(self.recorder.log().find(id)?);
        }
        if rows.is_empty() {
            return Ok(());
        }
        let mut batch = self.recorder.batch();
        for row in rows {
            let mut item = NewItem::new(row.kind, row.ts_ms, row.body);
            item.key = row.key;
            batch.item(item);
        }
        batch.commit()?;
        Ok(())
    }

    /// The prompt for these messages of the user's, after what was said in the chat since the
    /// tool last knew all of it.
    pub(super) fn with_the_thread(
        &self,
        prompt: String,
        asked: &[&Message],
        told: Told,
        now_ms: i64,
    ) -> Result<String, ActorError> {
        let most = self.backend.message_most();
        let most = most.map(|most| most.saturating_sub(prompt.len()));
        let casual = self
            .turn_settings
            .as_ref()
            .is_some_and(|settings| settings().chat_view == View::Casual);
        let lines = self.thread_since_known(asked, told)?;
        Ok(match front_desk::note(lines, casual, most, now_ms) {
            Some(note) => prompt_with_reminder(&prompt, &note),
            None => prompt,
        })
    }

    fn thread_since_known(&self, asked: &[&Message], told: Told) -> Result<Vec<Line>, ActorError> {
        let log = self.recorder.log();
        let floor = self.recorder.floor();
        let (mut lines, mut users, mut replies) = (Vec::new(), BTreeSet::new(), Vec::new());
        let mut before = Seq::MAX;
        'back: loop {
            let rows = log.read_before(
                before,
                Kinds::range(kind::MESSAGE, kind::REPLY),
                ROWS_AT_A_TIME,
            )?;
            let Some(oldest) = rows.first() else { break };
            before = oldest.seq;
            for row in rows.iter().rev() {
                if row.seq <= floor {
                    break 'back;
                }
                match entry_of(row)? {
                    Some(Entry::Reply(reply))
                        if reply.turn == 0 && front_desk::is_reply(&reply.id) =>
                    {
                        lines.push(Line {
                            id: reply.id.clone(),
                            at_ms: row.ts_ms,
                            said: Said::FrontDesk,
                            text: reply.text,
                        });
                        replies.push(reply.id);
                    }
                    Some(Entry::Message(message))
                        if message.origin.is_user_send() && message.sender.is_none() =>
                    {
                        // What an older Host's fork answered, the session was told, or is now.
                        if self.a_fork_read(row)? {
                            let told = row.turn.and_then(|turn| self.untold_forks.get(&turn));
                            if let Some(answered) = told {
                                if !answered.is_empty() {
                                    lines.push(Line {
                                        id: message.id.clone(),
                                        at_ms: row.ts_ms,
                                        said: Said::FrontDesk,
                                        text: answered.clone(),
                                    });
                                }
                                lines.push(self.users_line(row, message, asked)?);
                            }
                            continue;
                        }
                        let turn = self.turn_that_read(row)?;
                        let end = turn.map(|turn| self.turn_end(turn)).transpose()?.flatten();
                        if let Some(end) = end.filter(|end| end.status == "completed") {
                            lines.push(Line {
                                id: message.id,
                                at_ms: end.ended_at_ms,
                                said: Said::Finished,
                                text: message.text,
                            });
                            break 'back;
                        }
                        if told == Told::MidTurn && turn.is_some() && turn == self.live_number() {
                            break 'back;
                        }
                        // A handover is the user's own message, which has its own row.
                        if !message.origin.is_front_desk() {
                            users.insert(message.id.clone());
                            lines.push(self.users_line(row, message, asked)?);
                        }
                    }
                    _ => {}
                }
            }
        }
        // A reply can come after the turn began that the message it answers was sent before.
        for id in replies.iter().filter_map(|id| front_desk::answers(id)) {
            if !users.contains(id)
                && let Some(row) = log.find(id)?.filter(|row| row.seq > floor)
                && let Some(Entry::Message(message)) = entry_of(&row)?
            {
                lines.push(self.users_line(&row, message, asked)?);
            }
        }
        // Read from the newest back: words of one moment keep the order they were written in.
        lines.reverse();
        Ok(lines)
    }

    fn users_line(
        &self,
        row: &Item,
        message: Message,
        asked: &[&Message],
    ) -> Result<Line, ActorError> {
        let work = front_desk::work_id(&message.id);
        let said = if asked
            .iter()
            .any(|one| one.id == message.id || one.id == work)
        {
            Said::AskedNow
        } else {
            Said::User(self.became_of(&message.id)?)
        };
        Ok(Line {
            id: message.id,
            at_ms: message.sent_at_ms.unwrap_or(row.ts_ms),
            said,
            text: message.text,
        })
    }

    /// What became of a message of the user's at the worker, whether it went there itself or the
    /// front desk handed it over. `None`: it never went there.
    pub fn became_of(&self, message_id: &str) -> Result<Option<Became>, ActorError> {
        let log = self.recorder.log();
        let row = match log.find(message_id)?.filter(|row| row.turn.is_some()) {
            Some(row) => Some(row),
            None => log.find(&front_desk::work_id(message_id))?,
        };
        let Some(row) = row else { return Ok(None) };
        let Some(own) = row.turn else { return Ok(None) };
        let agent = self.recorder.agent();
        // One the running turn was given to read is that turn's, before its tool says it read it.
        if agent.joins().contains_key(&TurnId(own)) {
            return Ok(Some(Became::InWork));
        }
        if agent.waiting().any(|waiting| waiting.id.0 == own) {
            return Ok(Some(Became::Waiting));
        }
        if row.kind == kind::WAITING {
            return Ok(Some(Became::TakenBack));
        }
        let turn = self.turn_that_read(&row)?;
        if turn.is_some() && turn == self.live_number() {
            return Ok(Some(Became::InWork));
        }
        let end = turn.map(|turn| self.turn_end(turn)).transpose()?.flatten();
        Ok(end.map(|end| match end.status.as_str() {
            "interrupted" => Became::StoppedBeforeAnAnswer,
            "failed" => Became::FailedBeforeAnAnswer,
            _ => Became::Finished,
        }))
    }

    fn live_number(&self) -> Option<u64> {
        self.live_turn().map(|turn| turn.0)
    }

    fn a_fork_read(&self, row: &Item) -> Result<bool, ActorError> {
        let Some(turn) = row.turn else {
            return Ok(false);
        };
        let record = self.recorder.log().find(&crate::fork::turn_key(turn))?;
        Ok(record.is_some_and(|record| record.kind == kind::FORK))
    }

    /// The turn whose tool read this message: its own, or the one it was read into, whose own
    /// message stands before it.
    fn turn_that_read(&self, row: &Item) -> Result<Option<u64>, ActorError> {
        let log = self.recorder.log();
        if row.turn.is_none() || !conversation::joined_read(log, row)? {
            return Ok(row.turn);
        }
        let earlier = log.read_before(row.seq, Kinds::only(kind::MESSAGE), ROWS_AT_A_TIME)?;
        for carrier in earlier.iter().rev().filter(|one| one.turn.is_some()) {
            if !conversation::joined_read(log, carrier)? {
                return Ok(carrier.turn);
            }
        }
        Ok(row.turn)
    }
}

fn entry_of(row: &Item) -> Result<Option<Entry>, ActorError> {
    Entry::from_item(row)
        .map_err(|error| ActorError::Corrupt(format!("log item {}: {error}", row.seq)))
}
