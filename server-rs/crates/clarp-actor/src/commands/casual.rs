//! Chatter shares the durable chat, without starting a provider turn.
use super::super::*;
use clarp_kernel::chat_view::Action;

impl Actor {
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
        let id = format!("casual-{}", message.id);
        let mut out = Outputs::default();
        if self.named_trace_taken(&message)? {
            return Ok((false, out));
        }
        let chat = matches!(action, Action::Answer | Action::Cancel);
        if self.has_message(&id)? || self.has_message(&message.id)? == chat {
            return Ok((true, out));
        }
        if action == Action::Cancel {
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
        let note = Entry::Note(AgentNote {
            id,
            text: reply,
            trace_id: message.trace_id.clone(),
            // Zero is outside the numbering of worker turns. A chatter
            // reply must never suppress a worker's final via its note count.
            turn: 0,
        });
        let mut batch = self.recorder.batch();
        if chat {
            if let Some(trace) = &message.trace_id {
                let body = serde_json::to_vec(&trace_owner_of(&message))
                    .map_err(|e| ActorError::Corrupt(e.to_string()))?;
                batch.item(NewItem::new(kind::TRACE, now, body).keyed(trace_key(trace)));
            }
            batch.item(written(&Entry::Message(message), now)?);
        }
        batch.item(written(&note, now)?);
        batch.commit()?;
        out.changed.conversation = true;
        Ok((true, out))
    }
}
