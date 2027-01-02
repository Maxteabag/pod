//! Inspecting what an organization room/subscription turn said in the agent's own conversation
//! before any other message entered or interrupted that turn.

use super::*;

const PAGE: usize = 128;

impl Actor {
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
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use clarp_backend::claude::Claude;
    use clarp_kernel::conversation::{Message, Reply, TurnEnd};
    use clarp_kernel::recovery;
    use clarp_kernel::steering::Join;
    use clarp_kernel::turn::{Admission, Origin};
    use clarp_ports::log::{LogEngine, NewItem};
    use serde_json::json;

    use super::*;
    use crate::{Actor, Profile};

    fn test_actor(tag: &str) -> Actor {
        let dir = std::env::temp_dir().join(format!(
            "clarp-room-reply-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log = clarp_store_mem::MemEngine::new()
            .open(
                Path::new("/agents/room-reply"),
                clarp_codec::standard_set("zstd").unwrap(),
            )
            .unwrap();
        let profile = Profile {
            agent_id: "a1".to_string(),
            session: "agent-alice".to_string(),
            conversation_id: "conv-1".to_string(),
            dir: dir.clone(),
            run_dir: dir.join("run"),
            cwd: dir,
            model: None,
            effort: None,
            told: None,
            tool_env: Vec::new(),
            stop_grace_ms: 1_000,
            keep_spools: false,
            accounts: recovery::Accounts::default(),
            epoch: "e1".to_string(),
            hides_coordination: false,
        };
        let (actor, _) = Actor::open(profile, Arc::new(Claude::new()), log, 1_000).unwrap();
        actor
    }

    fn turn_end(turn: u64, status: &str, closes: &str, ended_at_ms: i64) -> Entry {
        let end: TurnEnd = serde_json::from_value(json!({
            "id": format!("t-{turn}"),
            "turn": turn,
            "closes": closes,
            "status": status,
            "ended_at_ms": ended_at_ms,
            "tool_count": 0,
        }))
        .unwrap();
        Entry::TurnEnd(end)
    }

    fn room_msg(id: &str) -> Message {
        Message {
            id: id.to_string(),
            text: "Bob asks something".to_string(),
            origin: Origin::Trigger {
                name: "automation".to_string(),
            },
            unminted: true,
            ..Message::default()
        }
    }

    fn append_entry(actor: &mut Actor, entry: &Entry, at: i64) {
        let item = entry.to_item(at).unwrap();
        let mut batch = actor.recorder.batch();
        batch.item(item);
        batch.commit().unwrap();
    }

    fn append_joined(actor: &mut Actor, joined_turn: TurnId, into: TurnId, at: i64) {
        let event = AgentEvent::Joined {
            turn: joined_turn,
            join: Join {
                into,
                uuid: format!("uuid-{}", joined_turn.0),
                recovery: None,
                together: false,
            },
        };
        let item = NewItem::new(kind::AGENT_EVENT, at, serde_json::to_vec(&event).unwrap())
            .in_turn(joined_turn.0);
        let mut batch = actor.recorder.batch();
        batch.item(item);
        batch.commit().unwrap();
    }

    #[test]
    fn clean_completed_turn_returns_clean_reply() {
        let mut actor = test_actor("clean");
        let (sent, _) = actor
            .send(&room_msg("u-room-1"), Admission::Background, 10)
            .unwrap();
        let turn = sent.turn.unwrap().0;
        let reply = Entry::Reply(Reply {
            id: "r-1".to_string(),
            turn,
            text: "Answer for Bob".to_string(),
            ..Reply::default()
        });
        append_entry(&mut actor, &reply, 20);
        let end = turn_end(turn, "completed", "r-1", 30);
        append_entry(&mut actor, &end, 30);

        assert_eq!(
            actor.room_reply("u-room-1").unwrap(),
            RoomReply::Clean("Answer for Bob".to_string())
        );
    }

    #[test]
    fn steered_owner_message_never_leaks_private_answer_into_room() {
        let mut actor = test_actor("steer-no-reply");
        let (sent, _) = actor
            .send(&room_msg("u-room-2"), Admission::Background, 10)
            .unwrap();
        let turn = sent.turn.unwrap();

        // Commentary with a tool call before the owner wrote: must NOT be treated as a clean answer.
        let tool_reply = Entry::Reply(Reply {
            id: "r-tool".to_string(),
            turn: turn.0,
            text: "Checking files...".to_string(),
            tools: vec!["tc-1".to_string()],
            ..Reply::default()
        });
        append_entry(&mut actor, &tool_reply, 15);

        // Owner's private message joins the running room turn.
        append_joined(&mut actor, TurnId(2), turn, 25);

        // Final reply answers the owner's private question.
        let private_reply = Entry::Reply(Reply {
            id: "r-private".to_string(),
            turn: turn.0,
            text: "Your doctor wrote your lab results are private.".to_string(),
            ..Reply::default()
        });
        append_entry(&mut actor, &private_reply, 30);
        let end = turn_end(turn.0, "completed", "r-private", 40);
        append_entry(&mut actor, &end, 40);

        assert_eq!(
            actor.room_reply("u-room-2").unwrap(),
            RoomReply::Joined { before_other: None }
        );
    }

    #[test]
    fn steered_owner_message_preserves_clean_reply_written_before_join() {
        let mut actor = test_actor("steer-prior-reply");
        let (sent, _) = actor
            .send(&room_msg("u-room-3"), Admission::Background, 10)
            .unwrap();
        let turn = sent.turn.unwrap();

        let pre_reply = Entry::Reply(Reply {
            id: "r-bob".to_string(),
            turn: turn.0,
            text: "Safe answer for Bob".to_string(),
            ..Reply::default()
        });
        append_entry(&mut actor, &pre_reply, 15);

        append_joined(&mut actor, TurnId(2), turn, 25);

        let private_reply = Entry::Reply(Reply {
            id: "r-private-2".to_string(),
            turn: turn.0,
            text: "Doctor note secret".to_string(),
            ..Reply::default()
        });
        append_entry(&mut actor, &private_reply, 30);
        let end = turn_end(turn.0, "completed", "r-private-2", 40);
        append_entry(&mut actor, &end, 40);

        assert_eq!(
            actor.room_reply("u-room-3").unwrap(),
            RoomReply::Joined {
                before_other: Some("Safe answer for Bob".to_string()),
            }
        );
    }

    #[test]
    fn interrupted_and_waiting_turns_report_status_and_turn_id() {
        let mut actor = test_actor("interrupted");
        let (first, _) = actor
            .send(&room_msg("u-room-4"), Admission::Background, 10)
            .unwrap();
        let turn1 = first.turn.unwrap();
        // Second message queues behind turn1.
        let (second, _) = actor
            .send(&room_msg("u-room-5"), Admission::Background, 15)
            .unwrap();
        let turn2 = second.turn.unwrap();
        assert_eq!(
            actor.room_reply("u-room-5").unwrap(),
            RoomReply::Waits(turn2)
        );
        // Mark turn1 interrupted/stopped (as when preempted by owner).
        let end = turn_end(turn1.0, "interrupted", "", 25);
        append_entry(&mut actor, &end, 25);
        assert_eq!(
            actor.room_reply("u-room-4").unwrap(),
            RoomReply::Interrupted {
                status: "interrupted".to_string(),
                detail: String::new(),
            }
        );
    }
}
