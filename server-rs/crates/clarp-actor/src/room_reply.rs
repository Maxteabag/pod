//! Inspecting what an organization room/subscription turn said in the agent's own conversation
//! before any other message entered or interrupted that turn, cancelling queued or non-running
//! live full-access turns without pausing the owner's mailbox, and retiring orphaned full-access
//! room/subscription turns when an agent reopens after a Host restart.

use super::*;

const PAGE: usize = 128;
const ROOM_PREFIX: &str = "u-org-room-";
const FOLLOW_ROOM_PREFIX: &str = "u-org-follow-room-";
const FOLLOW_OWN_PREFIX: &str = "u-org-follow-own-";
const FOLLOW_LEGACY_PREFIX: &str = "u-org-follow-";

#[derive(Clone, Copy)]
enum RestartedState {
    NotRunning,
    StoppedMidway,
    Running,
}

pub(crate) fn is_org_room_message(message: &Message) -> bool {
    matches!(&message.origin, Origin::Trigger { name } if name == "automation")
        && (message.id.starts_with(ROOM_PREFIX)
            || message.id.starts_with(FOLLOW_ROOM_PREFIX)
            || message.id.starts_with(FOLLOW_OWN_PREFIX)
            || message.id.starts_with(FOLLOW_LEGACY_PREFIX))
}

fn is_orphaned_org_room_message(message: &Message, current_epoch: &str) -> bool {
    is_org_room_message(message) && message.host_epoch.as_deref() != Some(current_epoch)
}

fn is_non_room_subscription(message: &Message) -> bool {
    message.id.starts_with(FOLLOW_OWN_PREFIX)
}

impl Actor {
    /// Returns the waiting [`TurnId`] for `message_id`, if it is still queued in the mailbox.
    pub fn waiting_turn_for(&self, message_id: &str) -> Result<Option<TurnId>, ActorError> {
        let Some(message) = self.recorder.log().find(message_id)? else {
            return Ok(None);
        };
        let Some(turn) = message.turn else {
            return Ok(None);
        };
        Ok(self
            .recorder
            .agent()
            .waiting()
            .any(|queued| queued.id.0 == turn)
            .then_some(TurnId(turn)))
    }

    /// Withdraws a queued message by its filed `message_id`, or cancels it if it is the live
    /// turn without a running tool process (`Parked`, or `Starting` deferred / held before launch)
    /// without pausing the owner's mailbox. A turn whose process already runs is left alone.
    pub fn withdraw_message(
        &mut self,
        message_id: &str,
        held_turn: Option<TurnId>,
        by: &str,
        now_ms: i64,
    ) -> Result<(bool, Outputs), ActorError> {
        if let Some(turn) = self.waiting_turn_for(message_id)? {
            return self.withdraw(turn, by, now_ms);
        }
        let Some(item) = self.recorder.log().find(message_id)? else {
            return Ok((false, Outputs::default()));
        };
        let Some(turn_num) = item.turn else {
            return Ok((false, Outputs::default()));
        };
        let cancel = match self.recorder.agent().live() {
            Some(Turn::Parked(parked)) if parked.id.0 == turn_num => {
                Some((parked.id, parked.message_seq))
            }
            Some(Turn::Starting(starting))
                if starting.id.0 == turn_num
                    && (self.deferred.is_some_and(|(t, ..)| t == starting.id)
                        || held_turn == Some(starting.id)
                        || self.held_for_an_account) =>
            {
                Some((starting.id, starting.message_seq))
            }
            _ => None,
        };
        match cancel {
            Some((turn, message_seq)) => self.cancel_unstarted(turn, message_seq, by, now_ms),
            None => Ok((false, Outputs::default())),
        }
    }

    /// Settles one live `Parked` or unlaunched `Starting` turn without pausing the mailbox.
    /// Any owner messages that had already been steered into an earlier attempt (`carried_joins`
    /// or read `joins`) are re-queued atomically as their own clean turn without the cancelled
    /// turn's prompt so they are never silently dropped.
    fn cancel_unstarted(
        &mut self,
        turn: TurnId,
        message_seq: Seq,
        by: &str,
        now_ms: i64,
    ) -> Result<(bool, Outputs), ActorError> {
        let message = self.message_at(message_seq)?;
        let owner_seqs = {
            let agent = self.recorder.agent();
            let mut seqs = Vec::new();
            let mut push = |seq: u64| {
                if seq != message_seq && !seqs.contains(&seq) {
                    seqs.push(seq);
                }
            };
            for &seq in agent.carried_joins() {
                push(seq);
            }
            for follow in agent.joins().values() {
                if follow.join.into == turn
                    && matches!(
                        follow.stage,
                        clarp_kernel::steering::Stage::Read { .. }
                            | clarp_kernel::steering::Stage::Settled
                    )
                {
                    push(follow.message_seq);
                }
            }
            seqs
        };
        let mut owner_carry: Vec<(Seq, Origin)> = Vec::new();
        for seq in owner_seqs {
            let joined = self.message_at(seq)?;
            if joined.origin.is_user_send() {
                owner_carry.push((seq, joined.origin));
            }
        }
        let mut facts = self
            .live
            .as_ref()
            .filter(|live| live.turn == turn)
            .map(LiveTurn::facts)
            .unwrap_or_default();
        if facts.trace_id.is_none() {
            facts.trace_id = message.trace_id;
        }
        facts.notes = notes_of(self.turn_notes, turn);
        let closes = self
            .live
            .as_ref()
            .filter(|live| live.turn == turn)
            .map_or_else(|| message.id.clone(), |live| live.last_row.clone());

        let was_held = self.recorder.transit_held();
        let should_requeue = !owner_carry.is_empty() && self.recorder.agent().moved().is_none();
        if should_requeue && !was_held {
            self.recorder.hold_for_transit(true);
        }
        let committed = self.commit_cancel_unstarted(
            turn,
            (&closes, facts),
            by,
            if should_requeue { &owner_carry } else { &[] },
            now_ms,
        );
        if should_requeue && !was_held {
            self.recorder.hold_for_transit(was_held);
        }
        let Some(effects) = committed? else {
            return Ok((false, Outputs::default()));
        };
        self.network = None;
        self.unstored_changes = 0;
        self.held_for_an_account = false;
        if self.deferred.is_some_and(|(deferred, ..)| deferred == turn) {
            self.deferred = None;
        }
        self.forget_live();
        let mut out = Outputs {
            changed: Changed {
                conversation: true,
                status: true,
                queue: true,
                ..Changed::default()
            },
            ..Outputs::default()
        };
        self.say_owed_compaction()?;
        self.carry_out(effects, &mut out, now_ms)?;
        if should_requeue && !was_held {
            out.absorb(self.run_waiting(now_ms)?);
        }
        Ok((true, out))
    }

    fn commit_cancel_unstarted(
        &mut self,
        turn: TurnId,
        (closes, facts): (&str, Facts),
        by: &str,
        requeue: &[(Seq, Origin)],
        now_ms: i64,
    ) -> Result<Option<Vec<Effect>>, ActorError> {
        let mut batch = self.recorder.batch();
        if batch
            .command(
                Command::CancelUnstarted {
                    turn,
                    by: by.to_string(),
                },
                now_ms,
            )
            .is_err()
        {
            return Ok(None);
        }
        if let Some(end) = closing(&mut batch, turn, closes, facts) {
            if let Some(live) = self.live.as_mut().filter(|live| live.turn == turn) {
                cut_off(
                    &mut batch,
                    &mut live.calls,
                    &live.first_written,
                    &end,
                    now_ms,
                )?;
            }
            batch.item(written(&end, now_ms)?);
        }
        for (seq, origin) in requeue {
            batch
                .command(
                    Command::Accept {
                        message_seq: *seq,
                        origin: origin.clone(),
                        admission: Admission::Direct,
                        coordination: None,
                        user_word: true,
                    },
                    now_ms,
                )
                .map_err(JournalError::Refused)?;
        }
        Ok(Some(batch.commit()?.effects))
    }

    /// Withdraws queued full-access organization room/subscription turns and cancels parked or
    /// unlaunched starting ones when an agent opens under a new Host epoch (while dispatch is
    /// held so retiring never launches a following turn during opening), leaving a quiet note for
    /// the owner (also if a turn's process survived the restart).
    pub(super) fn retire_orphaned_org_room_turns(
        &mut self,
        out: &mut Outputs,
        now_ms: i64,
    ) -> Result<(), ActorError> {
        let waiting: Vec<(TurnId, Seq)> = self
            .recorder
            .agent()
            .waiting()
            .map(|queued| (queued.id, queued.message_seq))
            .collect();
        for (turn, seq) in waiting {
            let message = self.message_at(seq)?;
            if !is_orphaned_org_room_message(&message, &self.profile.epoch) {
                continue;
            }
            let (was, withdrew) = self.withdraw(turn, "org-room-restart", now_ms)?;
            out.absorb(withdrew);
            if was {
                let (_, noted) =
                    self.note_restarted_org_turn(&message, RestartedState::NotRunning, now_ms)?;
                out.absorb(noted);
            }
        }
        enum LiveCheck {
            Parked {
                turn: TurnId,
                seq: Seq,
                had_run: bool,
            },
            Starting {
                turn: TurnId,
                seq: Seq,
                attempt: u32,
                had_run: bool,
            },
            Running(TurnId, Seq, u32),
        }
        let live = match self.recorder.agent().live() {
            Some(Turn::Parked(turn)) => Some(LiveCheck::Parked {
                turn: turn.id,
                seq: turn.message_seq,
                had_run: turn.ran || turn.attempts > 0,
            }),
            Some(Turn::Starting(turn)) => Some(LiveCheck::Starting {
                turn: turn.id,
                seq: turn.message_seq,
                attempt: turn.attempt,
                had_run: turn.ran_before || turn.attempt > 1,
            }),
            Some(Turn::Running(turn)) => {
                Some(LiveCheck::Running(turn.id, turn.message_seq, turn.attempt))
            }
            _ => None,
        };
        match live {
            Some(LiveCheck::Parked { turn, seq, had_run }) => {
                let message = self.message_at(seq)?;
                if is_orphaned_org_room_message(&message, &self.profile.epoch) {
                    let (was, ended) =
                        self.cancel_unstarted(turn, seq, "org-room-restart", now_ms)?;
                    out.absorb(ended);
                    if was {
                        let state = if had_run {
                            RestartedState::StoppedMidway
                        } else {
                            RestartedState::NotRunning
                        };
                        let (_, noted) = self.note_restarted_org_turn(&message, state, now_ms)?;
                        out.absorb(noted);
                    }
                }
            }
            Some(LiveCheck::Starting {
                turn,
                seq,
                attempt,
                had_run,
            }) => {
                let message = self.message_at(seq)?;
                if is_orphaned_org_room_message(&message, &self.profile.epoch) {
                    let has_spool =
                        SpoolReader::new(self.profile.spool_path_of(turn, attempt)).exists();
                    if !has_spool {
                        let (was, ended) =
                            self.cancel_unstarted(turn, seq, "org-room-restart", now_ms)?;
                        out.absorb(ended);
                        if was {
                            let state = if had_run {
                                RestartedState::StoppedMidway
                            } else {
                                RestartedState::NotRunning
                            };
                            let (_, noted) =
                                self.note_restarted_org_turn(&message, state, now_ms)?;
                            out.absorb(noted);
                        }
                    } else {
                        let (_, noted) = self.note_restarted_org_turn(
                            &message,
                            RestartedState::Running,
                            now_ms,
                        )?;
                        out.absorb(noted);
                    }
                }
            }
            Some(LiveCheck::Running(turn, seq, attempt)) => {
                let message = self.message_at(seq)?;
                if is_orphaned_org_room_message(&message, &self.profile.epoch) {
                    let has_spool =
                        SpoolReader::new(self.profile.spool_path_of(turn, attempt)).exists();
                    let state = if has_spool {
                        RestartedState::Running
                    } else {
                        RestartedState::StoppedMidway
                    };
                    let (_, noted) = self.note_restarted_org_turn(&message, state, now_ms)?;
                    out.absorb(noted);
                }
            }
            None => {}
        }
        Ok(())
    }

    fn note_restarted_org_turn(
        &mut self,
        message: &Message,
        state: RestartedState,
        now_ms: i64,
    ) -> Result<(bool, Outputs), ActorError> {
        let note_id = format!("said:{}", message.client_id());
        let (text_en, said) = if is_non_room_subscription(message) {
            let (en, nb) = match state {
                RestartedState::NotRunning => (
                    "Pod restarted while a subscription turn was waiting to run, so it did not \
                     run.",
                    "Pod startet på nytt mens en abonnementstur ventet på å kjøre, så den kjørte \
                     ikke.",
                ),
                RestartedState::StoppedMidway => (
                    "Pod restarted before a subscription turn could finish, so it did not go on.",
                    "Pod startet på nytt før en abonnementstur ble ferdig, så den fortsatte ikke.",
                ),
                RestartedState::Running => (
                    "Pod restarted while a subscription turn was running; it goes on here in your \
                     chat.",
                    "Pod startet på nytt mens en abonnementstur kjørte; den fortsetter her i \
                     chatten din.",
                ),
            };
            (
                en,
                serde_json::json!({
                    "key": "org.subscription_not_finished",
                    "params": { "reason": "restart" },
                    "text": { "en": en, "nb": nb },
                }),
            )
        } else {
            let (en, nb) = match state {
                RestartedState::NotRunning => (
                    "Pod restarted while the turn for an organization room was waiting to run, so \
                     it did not run and nothing was posted there.",
                    "Pod startet på nytt mens turen for et organisasjonsrom ventet på å kjøre, så \
                     den kjørte ikke og ingenting ble sendt dit.",
                ),
                RestartedState::StoppedMidway => (
                    "Pod restarted before the turn for an organization room could finish, so it \
                     did not go on and nothing was posted there.",
                    "Pod startet på nytt før turen for et organisasjonsrom ble ferdig, så den \
                     fortsatte ikke og ingenting ble sendt dit.",
                ),
                RestartedState::Running => (
                    "Pod restarted while the turn for an organization room was running; it goes on \
                     here, but nothing will be posted to the room.",
                    "Pod startet på nytt mens turen for et organisasjonsrom kjørte; den fortsetter \
                     her, men ingenting blir sendt til rommet.",
                ),
            };
            (
                en,
                serde_json::json!({
                    "key": "org.room_not_posted",
                    "params": { "room": "", "reason": "restart" },
                    "text": { "en": en, "nb": nb },
                }),
            )
        };
        self.note_said(&note_id, text_en, Some(said), now_ms)
    }

    /// Returns what became of the turn started for `message_id`, isolating anything written after
    /// another message (such as the owner's own chat message) joined or entered the turn.
    pub fn room_reply(&self, message_id: &str) -> Result<RoomReply, ActorError> {
        let log = self.recorder.log();
        let Some(message) = log.find(message_id)? else {
            return Ok(RoomReply::Gone);
        };
        let Some(turn) = message.turn else {
            return Ok(RoomReply::Gone);
        };
        if self.gathered_into(&message)?.is_some() {
            return Ok(RoomReply::Joined { before_other: None });
        }
        if let Some((end, end_seq)) = recorded_end(log, turn)? {
            if end.status != "completed" {
                let marker = log.find(&format!("marker-{message_id}"))?;
                let detail = marker
                    .as_ref()
                    .and_then(|item| match Entry::from_item(item) {
                        Ok(Some(Entry::Reply(reply))) => Some(reply.text),
                        Ok(Some(Entry::Notice(notice))) => Some(notice.text),
                        _ => None,
                    })
                    .unwrap_or_default();
                return Ok(RoomReply::Interrupted {
                    status: end.status,
                    detail,
                });
            }
            if let Some(cut) = first_other_in_turn(log, turn, message.seq, end_seq)? {
                let before_other = last_clean_reply_before(log, turn, message.seq, cut)?;
                return Ok(RoomReply::Joined { before_other });
            }
            let left = log.find(&end.closes)?;
            let text = match left.as_ref().map(Entry::from_item) {
                Some(Ok(Some(Entry::Reply(reply)))) => reply.text,
                Some(Ok(Some(Entry::Notice(notice)))) => notice.text,
                _ => String::new(),
            };
            return Ok(RoomReply::Clean(text));
        }
        let agent = self.recorder.agent();
        if agent.live().is_some_and(|live| live.id().0 == turn) {
            return Ok(RoomReply::Runs);
        }
        if agent.waiting().any(|queued| queued.id.0 == turn) {
            return Ok(RoomReply::Waits(TurnId(turn)));
        }
        Ok(RoomReply::Gone)
    }
}

fn recorded_end(log: &dyn AgentLog, turn: u64) -> Result<Option<(TurnEnd, Seq)>, ActorError> {
    let Some(stored) = log.find(&format!("t-{turn}"))? else {
        return Ok(None);
    };
    match Entry::from_item(&stored) {
        Ok(Some(Entry::TurnEnd(end))) => Ok(Some((end, stored.seq))),
        Ok(_) => Ok(None),
        Err(error) => Err(ActorError::Corrupt(format!(
            "the end of turn {turn} cannot be read: {error}"
        ))),
    }
}

/// Earliest log sequence strictly between `message_seq` and `end_seq` where another message
/// joined `turn` (`AgentEvent::Joined` with `join.into == turn`) or entered the conversation.
fn first_other_in_turn(
    log: &dyn AgentLog,
    turn: u64,
    message_seq: Seq,
    end_seq: Seq,
) -> Result<Option<Seq>, ActorError> {
    let mut earliest: Option<Seq> = None;

    let mut after = message_seq;
    'events: loop {
        let items = log.read_after(after, Kinds::only(kind::AGENT_EVENT), PAGE)?;
        let Some(last) = items.last() else { break };
        for item in &items {
            if item.seq >= end_seq {
                break 'events;
            }
            if let Ok(AgentEvent::Joined { join, .. }) =
                serde_json::from_slice::<AgentEvent>(&item.body)
                && join.into.0 == turn
            {
                earliest = Some(earliest.map_or(item.seq, |cur| cur.min(item.seq)));
                break 'events;
            }
        }
        after = last.seq;
        if items.len() < PAGE || after >= end_seq {
            break;
        }
    }

    let msgs = log.read_after(message_seq, Kinds::only(kind::MESSAGE), 1)?;
    if let Some(first_msg) = msgs.first()
        && first_msg.seq < end_seq
    {
        earliest = Some(earliest.map_or(first_msg.seq, |cur| cur.min(first_msg.seq)));
    }

    Ok(earliest)
}

/// Latest non-empty reply without tool calls written for `turn` strictly between `message_seq`
/// and `cut_seq`.
fn last_clean_reply_before(
    log: &dyn AgentLog,
    turn: u64,
    message_seq: Seq,
    cut_seq: Seq,
) -> Result<Option<String>, ActorError> {
    let mut after = message_seq;
    let mut found: Option<String> = None;
    loop {
        let items = log.read_after(after, Kinds::only(kind::REPLY), PAGE)?;
        let Some(last) = items.last() else { break };
        for item in &items {
            if item.seq >= cut_seq {
                return Ok(found);
            }
            if let Ok(Some(Entry::Reply(reply))) = Entry::from_item(item)
                && reply.turn == turn
                && reply.tools.is_empty()
                && !reply.text.trim().is_empty()
            {
                found = Some(reply.text);
            }
        }
        after = last.seq;
        if items.len() < PAGE || after >= cut_seq {
            break;
        }
    }
    Ok(found)
}

#[cfg(test)]
#[path = "room_reply_tests.rs"]
mod tests;
