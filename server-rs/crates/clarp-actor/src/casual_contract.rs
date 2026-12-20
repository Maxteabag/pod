//! Pending document questions belong to a particular worker trace, but
//! are answered on their own user trace. No checkout data goes to a model.
use super::*;

pub(crate) const UNVERIFIED: &str =
    "I couldn’t verify the current revision and rounding rule from the contract.";

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Pending {
    pub turn: u64,
    pub question: String,
    pub trace: String,
    owner: String,
    directory: [u8; 32],
    #[serde(skip)]
    pub after: Seq,
}

impl Actor {
    pub(super) fn pending_contract(
        &self,
        turn: u64,
        directory: [u8; 32],
        message: &Message,
    ) -> Result<Option<Pending>, ActorError> {
        if self.live_turn() != Some(TurnId(turn))
            || self.mark(turn)?.is_some()
            || !message.origin.is_user_send()
            || !message.text_chat
            || message.in_call()
            || message.sender.is_some()
            || self.recorder.agent().stopping().is_some()
        {
            return Ok(None);
        }
        let Some(owner) = self.running_trace(turn)?.filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        let Some(trace) = message
            .trace_id
            .as_ref()
            .filter(|s| !s.is_empty() && s.as_str() != owner)
        else {
            return Ok(None);
        };
        Ok(Some(Pending {
            turn,
            question: message.id.clone(),
            trace: trace.clone(),
            owner,
            directory,
            after: 0,
        }))
    }

    /// Reattach unfinished questions only to the exact original task.
    pub(super) fn recover_contracts(
        &mut self,
        turn: TurnId,
        mut after: Seq,
    ) -> Result<(), ActorError> {
        let log = self.recorder.log();
        loop {
            let page = log.read_after(after, Kinds::only(kind::AGENT_NOTE), 64)?;
            let Some(last) = page.last() else { break };
            after = last.seq;
            for item in page {
                let Some(id) = item
                    .key
                    .as_deref()
                    .and_then(|s| s.strip_prefix("casual-await-"))
                else {
                    continue;
                };
                if log.find(&format!("casual-reply-{id}"))?.is_some() {
                    continue;
                }
                let Some(ask) = log.find(id)? else { continue };
                #[derive(serde::Deserialize)]
                struct Metadata {
                    _casual_contract: Pending,
                }
                let Ok(Metadata {
                    _casual_contract: mut pending,
                }) = serde_json::from_slice(&ask.body)
                else {
                    continue;
                };
                let question = self.message_at(ask.seq)?;
                if pending.question == id
                    && pending.turn == turn.0
                    && ask.seq + 1 == item.seq
                    && question.trace_id.as_ref() == Some(&pending.trace)
                    && self.running_trace(turn.0)?.as_ref() == Some(&pending.owner)
                {
                    pending.after = item.seq;
                    self.contracts.push(pending);
                }
            }
        }
        Ok(())
    }

    pub fn has_contract_questions(&self) -> bool {
        !self.contracts.is_empty()
    }

    /// The Host independently checks that the tool read the current contract
    /// and returned its actual contents. The journal closes each question once.
    pub fn answer_contracts(
        &mut self,
        now: i64,
        mut verify: impl FnMut([u8; 32], &ToolCall) -> Option<String>,
    ) -> Result<bool, ActorError> {
        let mut keep = Vec::new();
        let mut answers = Vec::new();
        for mut pending in self.contracts.iter().cloned() {
            let log = self.recorder.log();
            let id = format!("casual-reply-{}", pending.question);
            if log.find(&id)?.is_some() {
                continue;
            }
            let current = self.live_turn() == Some(TurnId(pending.turn));
            let active = current
                && self.recorder.agent().stopping().is_none()
                && self.running_trace(pending.turn)?.as_ref() == Some(&pending.owner);
            let finished = self
                .recorder
                .agent()
                .last()
                .is_some_and(|last| last.id.0 == pending.turn);
            let mut answer = None;
            if (active || finished) && self.mark(pending.turn)?.is_none() {
                'read: loop {
                    let page = log.read_after(
                        pending.after,
                        Kinds::range(kind::TOOL, kind::TOOL_USE),
                        64,
                    )?;
                    if page.is_empty() {
                        break;
                    }
                    for item in page {
                        pending.after = item.seq;
                        if !matches!(item.kind, kind::TOOL | kind::TOOL_USE) {
                            continue;
                        }
                        if let Ok(Some(Entry::Tool(call))) = Entry::from_item(&item)
                            && call.turn == pending.turn
                            && call.origin.is_user_send()
                            && call.trace_id.as_ref() == Some(&pending.owner)
                            && call.status == ToolStatus::Ok
                            && call.ended_at_ms.is_some()
                            && call.input["background"] != true
                            && call.input["run_in_background"] != true
                            && let Some(text) = verify(pending.directory, &call)
                        {
                            answer = Some(text);
                            break 'read;
                        }
                    }
                }
            }
            if answer.is_none() && current {
                keep.push(pending);
                continue;
            }
            answers.push(written(
                &Entry::Note(AgentNote {
                    id,
                    turn: 0,
                    trace_id: Some(pending.trace),
                    text: answer.unwrap_or_else(|| UNVERIFIED.to_owned()),
                }),
                now,
            )?);
        }
        let changed = !answers.is_empty();
        if changed {
            let mut batch = self.recorder.batch();
            for answer in answers {
                batch.item(answer);
            }
            batch.commit()?;
        }
        self.contracts = keep;
        Ok(changed)
    }
}
