//! What the front desk of a casual chat does at the agent in one step: it says how the work
//! goes only while that is still true, and it takes the user's requests back only while they
//! wait. What either depends on is read where it is written, so nothing comes in between.

use clarp_kernel::front_desk::{self, Became};

use super::super::*;

const ROWS_AT_A_TIME: usize = 64;

/// What an update on the running work was composed from: it is said while all of it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsSeen {
    pub turn: TurnId,
    /// The tools that ran, by their ids.
    pub tools: Vec<String>,
    /// How far the conversation had got ([`Status::head_revision`]).
    pub head_revision: u64,
}

/// What became of an update on the running work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    Said,
    /// It was no longer true, or no longer the next thing to say, and is not in the chat.
    Stale(&'static str),
    /// The chat has a row under its id: nothing was written.
    IdTaken,
}

/// What became of requests the user took back.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TookBack {
    /// Those that left the queue now.
    pub out: Vec<Waiting>,
    /// The running turn, where it has one of them.
    pub in_work: Option<TurnId>,
    /// One of them was done already, or waits on: it was not taken back, and nothing runs that
    /// could be stopped for it.
    pub too_late: bool,
}

impl Actor {
    /// Writes an update on the running work into the chat, unless the work or the chat has
    /// moved on since it was composed.
    pub fn casual_progress(
        &mut self,
        id: &str,
        text: &str,
        trace_id: Option<&str>,
        seen: &AsSeen,
        now_ms: i64,
    ) -> Result<(Progress, Outputs), ActorError> {
        if let Some(why) = self.moved_on(seen)? {
            return Ok((Progress::Stale(why), Outputs::default()));
        }
        let (written, out) = self.casual_reply(id, text, trace_id, now_ms)?;
        Ok((
            if written {
                Progress::Said
            } else {
                Progress::IdTaken
            },
            out,
        ))
    }

    fn moved_on(&self, seen: &AsSeen) -> Result<Option<&'static str>, ActorError> {
        if self.lingering_turn() == Some(seen.turn) {
            return Ok(Some("turn_lingering"));
        }
        if self.live_turn() != Some(seen.turn) {
            return Ok(Some("turn_ended"));
        }
        let runs = |id: &String| {
            self.live
                .as_ref()
                .is_some_and(|live| live.tools.iter().any(|tool| tool.id == *id))
        };
        if !seen.tools.iter().all(runs) {
            return Ok(Some("running_tool_exited"));
        }
        Ok(self
            .chat_went_on_after(seen.head_revision)?
            .then_some("newer_visible_message"))
    }

    /// Whether the user wrote, or the front desk said something, after this revision.
    fn chat_went_on_after(&self, revision: u64) -> Result<bool, ActorError> {
        let mut after = revision / REVISION_STEP;
        loop {
            let rows = self.recorder.log().read_after(
                after,
                Kinds::range(kind::MESSAGE, kind::REPLY),
                ROWS_AT_A_TIME,
            )?;
            for row in &rows {
                let entry = Entry::from_item(row).map_err(|error| {
                    ActorError::Corrupt(format!("log item {}: {error}", row.seq))
                })?;
                let said = match entry {
                    Some(Entry::Message(message)) => message.origin.is_users_words(),
                    Some(Entry::Reply(reply)) => reply.turn == 0 && front_desk::is_reply(&reply.id),
                    _ => false,
                };
                if said {
                    return Ok(true);
                }
            }
            match rows.last() {
                Some(last) if rows.len() == ROWS_AT_A_TIME => after = last.seq,
                _ => return Ok(false),
            }
        }
    }

    /// Takes the user's requests with these message ids out of the queue, all in one write, and
    /// says of the others whether the running turn has them.
    pub fn take_back(
        &mut self,
        message_ids: &[String],
        by: &str,
        now_ms: i64,
    ) -> Result<(TookBack, Outputs), ActorError> {
        let mut waiting = Vec::new();
        for id in message_ids {
            if let Some(turn) = self.turn_of_request(id)?
                && let Some(item) = self.queue_item(turn)?
            {
                waiting.push(item);
            }
        }
        let mut took = TookBack::default();
        let mut out = Outputs::default();
        let mut batch = self.recorder.batch();
        for item in waiting {
            let command = Command::Withdraw {
                turn: item.turn,
                by: by.to_string(),
            };
            // One that is being read into the running turn is refused, and stays as it is.
            if batch.command(command, now_ms).is_ok() {
                took.out.push(item);
            }
        }
        if !took.out.is_empty() {
            let effects = batch.commit()?.effects;
            out = self.after_command(effects, now_ms)?;
        }
        for id in message_ids {
            match self.became_of(id)? {
                Some(Became::InWork) => took.in_work = self.live_turn(),
                Some(Became::Waiting) if self.is_read_into_the_turn(id)? => {
                    took.in_work = self.live_turn();
                }
                Some(Became::Finished | Became::Waiting) => took.too_late = true,
                Some(
                    Became::TakenBack
                    | Became::StoppedBeforeAnAnswer
                    | Became::FailedBeforeAnAnswer,
                )
                | None => {}
            }
        }
        Ok((took, out))
    }

    /// The turn a request of the user's was given at the worker, whether it went there itself
    /// or the front desk handed it over.
    fn turn_of_request(&self, message_id: &str) -> Result<Option<TurnId>, ActorError> {
        for id in [message_id, &front_desk::work_id(message_id)] {
            if let Some(turn) = self.recorder.log().find(id)?.and_then(|row| row.turn) {
                return Ok(Some(TurnId(turn)));
            }
        }
        Ok(None)
    }

    fn is_read_into_the_turn(&self, message_id: &str) -> Result<bool, ActorError> {
        Ok(self
            .turn_of_request(message_id)?
            .is_some_and(|turn| self.recorder.agent().joins().contains_key(&turn)))
    }
}
