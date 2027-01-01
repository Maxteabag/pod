//! What the front desk does at the agent in one step: it says how the work
//! goes only while that is still true, and it takes the user's requests back only while they
//! wait. What either depends on is read where it is written, so nothing comes in between.

use clarp_kernel::front_desk::{self, Became};

use super::super::front_desk as front_desk_book;
use super::super::*;

const ROWS_AT_A_TIME: usize = 64;
/// Why a message that a turn gave back to the queue is not taken out of it.
const BEGUN_BEFORE: &str = "a turn began on it before, and it waits to run again";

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

/// What the front desk says to the user in the agent's name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeskReply {
    pub id: String,
    pub text: String,
    pub trace_id: Option<String>,
    /// It is read aloud, as the user listens to this chat.
    pub speak: bool,
    /// The user's messages that are dealt with once this is said.
    pub decides: Vec<String>,
    /// It is an answer beside this turn: said only while the turn runs and the user has written
    /// nothing after the messages it decides. Else it would cross the turn's own answer, or
    /// answer half of what they said.
    pub beside: Option<TurnId>,
    /// How far the conversation had got when it was composed ([`Status::head_revision`]). Where
    /// the user was told something in the agent's name since, it is not said: it knows nothing
    /// of that.
    pub seen: Option<u64>,
    /// It is about the worker's start on these messages of the user's, and is said while that is
    /// still to come or at work: not below its answer, nor once it was stopped or failed.
    pub ahead_of: Vec<String>,
}

/// What became of requests the user took back.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TookBack {
    /// Those that left the queue now.
    pub out: Vec<Waiting>,
    /// The running turn, where it has one of them: it took it up, or was given it to read.
    pub in_work: Option<TurnId>,
    /// One of them was finished already.
    pub too_late: bool,
    /// One of them could not be taken out and still waits, and why.
    pub refused: Option<String>,
}

/// Who said something in the chat, as its user reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SaidBy {
    User,
    FrontDesk,
    /// The worker, to the user in the middle of its turn.
    Worker,
}

/// Which waiting message takes the running turn's place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TakesOver {
    This(TurnId),
    /// The first of the user's, and only from this turn: one that began since is not stopped.
    TheFirstFrom(TurnId),
}

impl Actor {
    /// Writes what the front desk says as a reply of the agent's, of no turn (`turn: 0`), so
    /// that every reader of the chat has it as the agent's word. What it decides is settled in
    /// the same append.
    pub fn desk_reply(
        &mut self,
        said: &DeskReply,
        now_ms: i64,
    ) -> Result<(Progress, Outputs), ActorError> {
        let quiet = |progress| Ok((progress, Outputs::default()));
        if let Some(turn) = said.beside {
            if self.live_turn() != Some(turn) || self.lingering_turn() == Some(turn) {
                return quiet(Progress::Stale("turn_ended"));
            }
            let decided = |id: &String| said.decides.contains(id);
            match self.undecided.iter().rposition(decided) {
                Some(at) if at + 1 < self.undecided.len() => {
                    return quiet(Progress::Stale("newer_visible_message"));
                }
                None if !said.decides.is_empty() => {
                    return quiet(Progress::Stale("handed_over_meanwhile"));
                }
                _ => {}
            }
        }
        if let Some(seen) = said.seen
            && self.chat_went_on_after(seen, |by| by != SaidBy::User)?
        {
            return quiet(Progress::Stale("newer_visible_reply"));
        }
        let mut is_over = !said.ahead_of.is_empty();
        for id in &said.ahead_of {
            let became = self.became_of(id)?;
            is_over &= !matches!(became, None | Some(Became::Waiting | Became::InWork));
        }
        if is_over {
            return quiet(Progress::Stale("over_meanwhile"));
        }
        if said.id.is_empty() || said.text.trim().is_empty() || self.row(&said.id)?.is_some() {
            self.now_undecided(self.undecided_without(&said.decides), now_ms)?;
            return quiet(Progress::IdTaken);
        }
        let trace_id = said.trace_id.clone().filter(|trace| !trace.is_empty());
        let lines = if said.speak {
            lines_of_written(&said.id, 0, &said.text, trace_id.as_deref(), now_ms)
        } else {
            Vec::new()
        };
        let reply = Entry::Reply(Reply {
            id: said.id.clone(),
            turn: 0,
            text: said.text.clone(),
            trace_id,
            origin: Origin::User,
            tools: Vec::new(),
            backend_session: None,
        });
        let left = self.undecided_without(&said.decides);
        let mut batch = self.recorder.batch();
        let mut row = written(&reply, now_ms)?;
        front_desk_book::attach_questions(&mut row, &said.decides)?;
        batch.item(row);
        for line in &lines {
            batch.item(record_item(kind::LINE, line.id.clone(), line, now_ms)?);
        }
        if left.len() != self.undecided.len() {
            let epoch = &self.profile.epoch;
            batch.item(front_desk_book::undecided_item(epoch, &left, now_ms)?);
        }
        batch.commit()?;
        self.undecided = left;
        self.unstored_changes = 0;
        for line in &lines {
            self.speech.apply(line);
        }
        let out = Outputs {
            changed: Changed {
                conversation: true,
                speech: !lines.is_empty(),
                ..Changed::default()
            },
            ..Outputs::default()
        };
        Ok((Progress::Said, out))
    }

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
        let said = DeskReply {
            id: id.to_owned(),
            text: text.to_owned(),
            trace_id: trace_id.map(str::to_owned),
            ..DeskReply::default()
        };
        self.desk_reply(&said, now_ms)
    }

    fn moved_on(&self, seen: &AsSeen) -> Result<Option<&'static str>, ActorError> {
        if self.lingering_turn() == Some(seen.turn) {
            return Ok(Some("turn_lingering"));
        }
        if self.live_turn() != Some(seen.turn) {
            return Ok(Some("turn_ended"));
        }
        if self.recorder.agent().stopping().is_some() {
            return Ok(Some("turn_stopping"));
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
            .chat_went_on_after(seen.head_revision, |_| true)?
            .then_some("newer_visible_message"))
    }

    /// Whether somebody who `counts` said something in the chat after this revision.
    pub(super) fn chat_went_on_after(
        &self,
        revision: u64,
        counts: impl Fn(SaidBy) -> bool,
    ) -> Result<bool, ActorError> {
        let mut after = revision / REVISION_STEP;
        loop {
            let rows = self.recorder.log().read_after(
                after,
                Kinds::range(kind::MESSAGE, kind::AGENT_NOTE),
                ROWS_AT_A_TIME,
            )?;
            for row in &rows {
                let entry = Entry::from_item(row).map_err(|error| {
                    ActorError::Corrupt(format!("log item {}: {error}", row.seq))
                })?;
                let by = match entry {
                    Some(Entry::Message(message)) if message.origin.is_users_words() => {
                        SaidBy::User
                    }
                    Some(Entry::Reply(reply))
                        if reply.turn == 0 && front_desk::is_reply(&reply.id) =>
                    {
                        SaidBy::FrontDesk
                    }
                    Some(Entry::Note(_)) => SaidBy::Worker,
                    _ => continue,
                };
                if counts(by) {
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
    /// says of the others what they are at.
    pub fn take_back(
        &mut self,
        message_ids: &[String],
        by: &str,
        now_ms: i64,
    ) -> Result<(TookBack, Outputs), ActorError> {
        let mut waiting: Vec<Waiting> = Vec::new();
        for id in message_ids {
            if let Some(turn) = self.turn_of_request(id)?
                && let Some(item) = self.queue_item(turn)?
                && !waiting.contains(&item)
            {
                waiting.push(item);
            }
        }
        let mut took = TookBack::default();
        let mut out = Outputs::default();
        let mut refusals = HashMap::new();
        let mut batch = self.recorder.batch();
        for item in waiting {
            let command = Command::Withdraw {
                turn: item.turn,
                by: by.to_string(),
            };
            match batch.command(command, now_ms) {
                Ok(()) => took.out.push(item),
                Err(why) => {
                    refusals.insert(item.turn, why.to_string());
                }
            }
        }
        if !took.out.is_empty() {
            let effects = batch.commit()?.effects;
            out = self.after_command(effects, now_ms)?;
        }
        for id in message_ids {
            match self.became_of(id)? {
                Some(Became::InWork) => took.in_work = self.live_turn(),
                Some(Became::Finished) => took.too_late = true,
                Some(Became::Waiting) => {
                    let turn = self.turn_of_request(id)?;
                    let why = turn.and_then(|turn| refusals.remove(&turn));
                    took.refused = Some(why.unwrap_or_else(|| BEGUN_BEFORE.to_owned()));
                }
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

    /// The first of the user's waiting messages takes the place of the turn `running`, if that
    /// is what runs. One that was given to that turn to read cannot cut it, so it is passed over.
    pub fn take_over_first(
        &mut self,
        running: TurnId,
        by: &str,
        now_ms: i64,
    ) -> Result<(TakenOver, Option<GoesFirst>, Outputs), ActorError> {
        if self.live_turn() != Some(running) {
            return Ok((TakenOver::NoTurn, None, Outputs::default()));
        }
        let agent = self.recorder.agent();
        let first = agent
            .waiting()
            .find(|one| one.origin.is_user_send() && !agent.joins().contains_key(&one.id))
            .map(|one| one.id);
        match first {
            Some(first) => self.take_over(first, by, now_ms),
            None => Ok((TakenOver::NotWaiting, None, Outputs::default())),
        }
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
}
