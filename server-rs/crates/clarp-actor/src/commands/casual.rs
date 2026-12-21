//! Chatter shares the durable chat, without starting a provider turn.
use super::super::*;
use clarp_kernel::chat_view::Action;

// These are receipts, never evidence of a lookup, decision or outcome.
// Match complete messages only. A real answer can start with the same words.
fn filler(text: &str) -> Option<&'static str> {
    match text
        .trim()
        .trim_end_matches(['.', '!'])
        .to_ascii_lowercase()
        .replace('’', "'")
        .as_str()
    {
        "let me check" => Some("check"),
        "i'll take that into account" => Some("ack"),
        "got it, i'll change course" => Some("steer"),
        "i'll check that without stopping the current work" => Some("lookup"),
        _ => None,
    }
}

fn duplicate_receipt(recorder: &Recorder, action: &Action, text: &str) -> Result<bool, ActorError> {
    if !matches!(action, Action::Work | Action::Steer) {
        return Ok(false);
    }
    let Some(key) = filler(text) else {
        return Ok(false);
    };
    // Check at commit time. Rapid sends can have taken the same mirror
    // snapshot before either decision was published. A new conversation
    // starts a separate sequence, even when it reuses this actor.
    let prior = recorder
        .log()
        .read_before(Seq::MAX, Kinds::only(kind::AGENT_NOTE), 1)?;
    let Some(item) = prior.last().filter(|item| item.seq > recorder.floor()) else {
        return Ok(false);
    };
    Ok(matches!(Entry::from_item(item), Ok(Some(Entry::Note(note)))
        if note.turn == 0 && note.id.starts_with("casual-u-") && filler(&note.text)==Some(key)))
}

impl Actor {
    /// Recover the original receipt for an identical owner retry. An
    /// unrelated row sharing a client key must never disclose its trace.
    pub fn casual_retry_trace(&self, message: &Message) -> Result<Option<String>, ActorError> {
        let Some(item) = self.recorder.log().find(&message.id)? else {
            return Ok(None);
        };
        if !matches!(item.kind, kind::MESSAGE | kind::WAITING)
            || !message.origin.is_user()
            || message.sender.is_some()
            || message.in_call()
            || !message.text_chat
            || item
                .turn
                .map(|n| self.mark(n))
                .transpose()?
                .flatten()
                .is_some()
        {
            return Ok(None);
        }
        let original = self.message_at(item.seq)?;
        if original.text != message.text
            || !original.text_chat
            || original.in_call()
            || original.sender.is_some()
            || trace_owner_of(&original) != trace_owner_of(message)
            || self.trace_owner(original.trace_id.as_deref())? != Some(trace_owner_of(message))
        {
            return Ok(None);
        }
        Ok(original.trace_id)
    }

    /// False means another message owns the trace. Retried cancels must never
    /// stop whatever happened to start after the original stop.
    pub fn casual(
        &mut self,
        message: Message,
        mut reply: String,
        action: Action,
        now: i64,
    ) -> Result<(bool, Outputs), ActorError> {
        self.require_here()?;
        let pending = if let Action::AwaitContract { turn, directory } = action {
            self.pending_contract(turn, directory, &message)?
        } else {
            None
        };
        let id = if pending.is_some() {
            format!("casual-await-{}", message.id)
        } else if matches!(action, Action::AwaitContract { .. }) {
            reply = casual_contract::UNVERIFIED.into();
            format!("casual-reply-{}", message.id)
        } else if matches!(
            action,
            Action::Citation | Action::Inventory { .. } | Action::Progress { .. }
        ) {
            format!("casual-reply-{}", message.id)
        } else {
            format!("casual-{}", message.id)
        };
        let mut out = Outputs::default();
        if self.named_trace_taken(&message)? {
            return Ok((false, out));
        }
        let chat = matches!(
            action,
            Action::Answer
                | Action::ReportReminder
                | Action::AwaitContract { .. }
                | Action::Citation
                | Action::Inventory { .. }
                | Action::Progress { .. }
                | Action::CancelCheck { .. }
                | Action::Cancel
        );
        if self.has_message(&id)? || self.has_message(&message.id)? == chat {
            return Ok((true, out));
        }
        // Work has already been accepted. Coalesce only its optional
        // receipt, leaving both original messages and queue entries intact.
        if duplicate_receipt(&self.recorder, &action, &reply)? {
            return Ok((true, out));
        }
        // Admission captured the previous command before interrupting it.
        // The replacement may own the live view by the time we get here.
        if matches!(action, Action::Replace { .. })
            && let Some(item) = self.recorder.log().find(&message.id)?
            && matches!(item.kind, kind::MESSAGE | kind::WAITING)
            && let Some(receipt) = casual_updates::replacement::read(self.recorder.log(), item.seq)?
        {
            let original = self.message_at(item.seq)?;
            if original.trace_id.is_some()
                && original.trace_id == message.trace_id
                && original.text == message.text
            {
                receipt.acknowledge(&mut reply);
            }
        }
        if let Action::Progress {
            turn,
            replay_status,
        } = action
        {
            reply = self
                .casual_progress(TurnId(turn), &message.text, replay_status)?
                .unwrap_or_else(|| {
                    if replay_status {
                        "I don’t have a confirmed replay result or a fresh sign that it’s running."
                            .into()
                    } else {
                        casual_updates::observation::UNKNOWN.into()
                    }
                });
        }
        let cancel = if let Action::CancelCheck { turn } = action {
            let mut matches = false;
            if let Some(live) = self
                .recorder
                .agent()
                .live()
                .filter(|live| live.id().0 == turn)
                && self.mark(turn)?.is_none()
                && self.recorder.agent().casual_writer().is_none()
            {
                let original = self.message_at(live.message_seq())?;
                matches = original.origin.is_user_send()
                    && original.sender.is_none()
                    && !original.in_call()
                    && casual_results::stops_check(&original.text, &message.text);
            }
            if !matches {
                reply =
                    "That check is no longer the active request. I left the current work alone."
                        .into();
            }
            matches
        } else {
            action == Action::Cancel
        };
        if cancel {
            if self.live_turn().is_some() || !self.status().waiting.is_empty() {
                let (told, stopped) = self.stop("user", now)?;
                out = stopped;
                reply = if told > 0 {
                    "I'm stopping it now."
                } else {
                    "I've put that on hold."
                }
                .into();
            } else {
                reply = "Nothing's running now.".into();
            }
        }
        let direct = matches!(
            action,
            Action::AwaitContract { .. }
                | Action::Citation
                | Action::Progress { .. }
                | Action::Inventory { .. }
        );
        let report_only = action == Action::ReportReminder;
        let batch_owner = match &action {
            Action::Progress {
                turn,
                replay_status: false,
            } => Some(*turn),
            _ => None,
        };
        let inventory = match action {
            Action::Inventory { turn, snapshot } => {
                self.inventory_item(turn, *snapshot, &reply, now)?
            }
            _ => None,
        };
        let note = Entry::Note(AgentNote {
            id,
            text: reply,
            trace_id: message.trace_id.clone(),
            // Zero is outside the numbering of worker turns. A chatter
            // reply must never suppress a worker's final via its note count.
            turn: 0,
        });
        let mut batch = self.recorder.batch();
        if let Some(item) = inventory {
            batch.item(item);
        }
        if chat {
            if let Some(trace) = &message.trace_id {
                let body = serde_json::to_vec(&trace_owner_of(&message))
                    .map_err(|e| ActorError::Corrupt(e.to_string()))?;
                batch.item(NewItem::new(kind::TRACE, now, body).keyed(trace_key(trace)));
            }
            // This is elapsed time for a direct answer. It must not look
            // like a pending or delayed worker message in other views.
            let mut message = message;
            if direct && let Some(received) = message.sent_at_ms.take() {
                let body = serde_json::to_value(&message)
                    .and_then(|mut body| {
                        body["_casual_received_ms"] = received.into();
                        if let Some(record) = &pending {
                            body["_casual_contract"] = serde_json::to_value(record)?;
                        } else {
                            body["_casual_answered_ms"] = now.into();
                        }
                        serde_json::to_vec(&body)
                    })
                    .map_err(|why| ActorError::Corrupt(why.to_string()))?;
                batch.item(NewItem::new(kind::MESSAGE, now, body).keyed(message.id));
            } else {
                batch.item(written(&Entry::Message(message), now)?);
            }
        }
        if !report_only {
            let mut item = written(&note, now)?;
            if let Some(turn) = batch_owner {
                casual_updates::observation::mark(&mut item, turn)?;
            }
            batch.item(item);
        }
        batch.commit()?;
        if let Some(mut question) = pending
            && let Some(item) = self.recorder.log().find(note.id())?
        {
            question.after = item.seq;
            self.contracts.push(question);
        }
        out.changed.conversation = true;
        Ok((true, out))
    }
}

#[test]
fn casual_duplicate_receipts_are_local_to_the_conversation_and_preserve_answers() {
    use clarp_ports::log::LogEngine;
    let log = clarp_store_mem::MemEngine::new()
        .open(
            Path::new("/agents/receipts"),
            clarp_codec::standard_set("zstd").unwrap(),
        )
        .unwrap();
    let mut recorder = Recorder::open(log).unwrap();
    let mut count = 0;
    for index in 0..52 {
        if !duplicate_receipt(&recorder, &Action::Work, "Let me check.").unwrap() {
            count += 1;
            let note = Entry::Note(AgentNote {
                turn: 0,
                id: format!("casual-u-{index}"),
                trace_id: Some(format!("trace-{index}")),
                text: "Let me check.".into(),
            });
            let mut batch = recorder.batch();
            batch.item(written(&note, index).unwrap());
            batch.commit().unwrap();
        }
    }
    assert_eq!(count, 1);
    for (action, text) in [
        (Action::Work, "Let me check. The rollback image is missing."),
        (Action::Work, "I’ll keep the public API unchanged."),
        (Action::Answer, "Let me check."),
        (Action::Citation, "Let me check."),
        (Action::Steer, "Keep exports offline."),
        (Action::Cancel, "Let me check."),
    ] {
        assert!(!duplicate_receipt(&recorder, &action, text).unwrap());
    }
    assert_eq!(
        filler("I’ll take that into account."),
        filler("I'll take that into account!")
    );
    recorder.start_again(100).unwrap();
    assert!(!duplicate_receipt(&recorder, &Action::Work, "Let me check.").unwrap());
}

/// A closed question after an ordered repair must not become a competing
/// instruction when the worker resumes. Keep the complete exchange in
/// history for future turns, especially if a correction refers back to it.
fn repair_context(lines: &mut Vec<(&str, &str)>) -> bool {
    let Some(start) = lines.iter().position(|row| row.0 == "current") else {
        return false;
    };
    let later = &lines[start + 1..];
    if later.iter().any(|row| matches!(row.0, "user" | "current"))
        || !later.iter().any(|row| row.0 == "answered")
    {
        return false;
    }
    let mut past_request = false;
    lines.retain(|(role, _)| {
        past_request |= *role == "current";
        !past_request || *role != "answered"
    });
    true
}

#[test]
fn casual_only_closes_verified_questions_during_a_repair() {
    let mut history = vec![
        ("answered", "Earlier decision?"),
        ("current", "1"),
        ("answered", "Where is the error?"),
        ("answered", "Quick calculation?"),
    ];
    for pending in [("current", "2"), ("user", "Actually stop.")] {
        let mut updated = history.clone();
        updated.push(pending);
        let original = updated.clone();
        assert!(!repair_context(&mut updated));
        assert_eq!(updated, original);
    }
    assert!(repair_context(&mut history));
    assert_eq!(
        history,
        [("answered", "Earlier decision?"), ("current", "1")]
    );
    assert!(!repair_context(&mut history));
}

impl Actor {
    /// A standalone chat exchange has no provider history. Bring the user's
    /// actual words along on the next tool request, even across a restart.
    pub(crate) fn casual_context(
        &self,
        current: &[&str],
        repair: bool,
        advice_only: bool,
    ) -> Result<String, ActorError> {
        let page = self.tail_of(
            160,
            Which::chat(false)
                .hide_coordination()
                .conversation_view(true)
                .by_send(),
        )?;
        // A direct reply closes its own question, not the work around it.
        // Use the reader's verified message/reply pair. A generic note,
        // failed lookup or pending answer cannot satisfy this condition.
        let answered: std::collections::HashSet<_> = page
            .entries
            .iter()
            .filter_map(|row| {
                let Entry::Note(note) = &row.entry else {
                    return None;
                };
                let end = row.turn.as_ref()?;
                let trace = note.trace_id.as_deref()?;
                if row.live
                    || row.coordination.is_some()
                    || note.turn != 0
                    || end.turn != 0
                    || end.status != "completed"
                    || end.closes != note.id
                    || end.trace_id.as_deref() != Some(trace)
                    || trace.is_empty()
                {
                    return None;
                }
                Some((note.id.strip_prefix("casual-reply-")?, trace))
            })
            .collect();
        // The resumed model already has its own past recommendations.
        // Avoid adding their requests again to every subsequent short
        // question. Preserve constraints and Host-only answers, and use
        // the complete mirror again for a plan, handoff or recovery.
        let delivered: std::collections::HashSet<_> = page
            .entries
            .iter()
            .filter(|row| advice_only && !row.live && row.coordination.is_none())
            .filter_map(|row| {
                let Entry::Reply(reply) = &row.entry else {
                    return None;
                };
                let end = row.turn.as_ref()?;
                let trace = reply.trace_id.as_deref().filter(|t| !t.is_empty())?;
                (reply.origin.is_user()
                    && end.turn == reply.turn
                    && end.trace_id.as_deref() == Some(trace)
                    && end.status == "completed"
                    && end.closes == reply.id)
                    .then_some(trace)
            })
            .collect();
        let mut lines = Vec::new();
        // Preserve where delayed inputs were sent without repeating their
        // text. The ordinal matches told::together's execution payload.
        let positions: Vec<_> = (1..=current.len()).map(|n| n.to_string()).collect();
        for row in &page.entries {
            let id = row.entry.id();
            if row.coordination.is_some()
                || row.live
                || id
                    .strip_prefix("casual-")
                    .is_some_and(|key| current.contains(&key))
            {
                continue;
            }
            match &row.entry {
                Entry::Message(m) if m.origin.is_user() => {
                    if let Some(index) = current.iter().position(|key| *key == id) {
                        lines.push(("current", positions[index].as_str()));
                    } else if advice_only
                        && m.text_chat
                        && m.sender.is_none()
                        && !m.in_call()
                        && m.trace_id
                            .as_deref()
                            .is_some_and(|trace| delivered.contains(trace))
                        && crate::casual_brief::advice_only(&m.text)
                    {
                        continue;
                    } else if m
                        .trace_id
                        .as_deref()
                        .is_some_and(|trace| answered.contains(&(id, trace)))
                    {
                        // Preserve the topic without copying file excerpts
                        // or presenting it as a later unfinished request.
                        lines.push(("answered", m.text.as_str()));
                    } else {
                        lines.push(("user", m.text.as_str()));
                    }
                }
                Entry::Note(n)
                    if n.id.starts_with("casual-u-")
                        && !crate::casual_brief::is_interface_baseline(&n.text) =>
                {
                    lines.push(("assistant", n.text.as_str()))
                }
                _ => {}
            }
        }
        let continuing = repair && current.len() == 1 && repair_context(&mut lines);
        let mut history = clarp_kernel::chat_view::context(&lines);
        if continuing {
            history.push_str(
                "\nThe later side questions have already been answered. The original assignment below remains active. Verify the prerequisite and finish the requested work within its original scope. If fixes were requested, carry them out and verify them, then report the changes and actual results or the specific blocker and unfinished work. Do not stop at a diagnosis or ask again for permission already given.",
            );
        }
        Ok(format!(
            "\nA new constraint updates the matching unfinished assignment. Preserve its authorization and prerequisites. Check what already happened, then finish the authorized work without asking for another go-ahead. Never resume stopped or revoked work, repeat an uncertain write or expand a planning request into edits. Distinguish observations from actions you performed. A requested step is not proof it ran.{history}"
        ))
    }
}
