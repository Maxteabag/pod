//! What a turn is told of the words said in the agent's name while its tool worked, read from
//! the log ([`clarp_kernel::front_desk`]).

use std::collections::BTreeSet;

use clarp_kernel::chat_view::{View, prompt_with_reminder};
use clarp_kernel::conversation::{Entry, Message};
use clarp_kernel::front_desk::{self, Became, Line, Said};
use clarp_kernel::journal::kind;
use clarp_kernel::turn::TurnId;
use clarp_ports::log::{Item, Kinds, Seq};

use super::{Actor, ActorError, conversation};

const ROWS_AT_A_TIME: usize = 64;
/// How far back the thread is read when no turn of the user's ever finished.
const ROWS_MOST: usize = 640;

/// Where the prompt goes that the thread is told with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Told {
    /// It opens a turn.
    AtTheStart,
    /// It is read into the turn that runs, which knows what its own prompt told.
    MidTurn,
}

impl Actor {
    /// The prompt for these messages of the user's, after what was said in the chat since the
    /// tool last knew all of it.
    pub(super) fn with_the_thread(
        &self,
        prompt: String,
        asked: &[&Message],
        told: Told,
        now_ms: i64,
    ) -> Result<String, ActorError> {
        let casual = self
            .turn_settings
            .as_ref()
            .is_some_and(|settings| settings().chat_view == View::Casual);
        let lines = self.thread_since_known(asked, told)?;
        Ok(match front_desk::note(lines, casual, now_ms) {
            Some(note) => prompt_with_reminder(&prompt, &note),
            None => prompt,
        })
    }

    fn thread_since_known(&self, asked: &[&Message], told: Told) -> Result<Vec<Line>, ActorError> {
        let log = self.recorder.log();
        let floor = self.recorder.floor();
        let (mut lines, mut users, mut replies) = (Vec::new(), BTreeSet::new(), Vec::new());
        let mut before = Seq::MAX;
        let mut read = 0;
        'back: while read < ROWS_MOST {
            let rows = log.read_before(
                before,
                Kinds::range(kind::MESSAGE, kind::REPLY),
                ROWS_AT_A_TIME,
            )?;
            let Some(oldest) = rows.first() else { break };
            before = oldest.seq;
            read += rows.len();
            for row in rows.iter().rev() {
                if row.seq <= floor {
                    break 'back;
                }
                match entry_of(row)? {
                    Some(Entry::Reply(reply))
                        if reply.turn == 0 && front_desk::is_reply(&reply.id) =>
                    {
                        lines.push(Line {
                            at_ms: row.ts_ms,
                            said: Said::FrontDesk,
                            text: reply.text,
                        });
                        replies.push(reply.id);
                    }
                    Some(Entry::Message(message))
                        if message.origin.is_user_send() && message.sender.is_none() =>
                    {
                        // What a fork answered, its own note tells; the session has not heard of
                        // what was said before it for that.
                        if self.a_fork_read(row)? {
                            continue;
                        }
                        let turn = self.turn_that_read(row)?;
                        let end = turn.map(|turn| self.turn_end(turn)).transpose()?.flatten();
                        if let Some(end) = end.filter(|end| end.status == "completed") {
                            lines.push(Line {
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
