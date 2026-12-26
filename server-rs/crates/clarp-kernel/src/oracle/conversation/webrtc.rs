//! Text context submitted alongside a WebRTC conversation.
use super::*;

impl Conversation {
    pub(super) fn webrtc_context(&mut self, event: Value, wire: &mut dyn Wire, now: Now) {
        let id = &event["context_id"];
        let known = self
            .contexts
            .iter()
            .position(|row| &row["context_id"] == id);
        if event["type"] == "oracle_v2.context.remove" {
            if let Some(index) = known {
                self.contexts.remove(index);
                self.append(
                    "instructions",
                    &format!("The caller removed context {id}. Disregard it in future replies."),
                    wire,
                );
            }
        } else if known.is_none() {
            if self.contexts.len() >= 24 {
                wire.phone(json!({
                    "type":"oracle_v2.context_error", "context_id":id,
                    "message":"Oracle text context is full",
                }));
                return;
            }
            let text = said(&event["text"]);
            let submit = event["submit"] == true;
            self.mind_reads(&text, now);
            self.contexts.push(json!({
                "context_id":id, "kind":"text", "text":text,
                "added_at":now.wall_ms, "content_hash":digest(&text),
            }));
            let action = if submit {
                "Reply to the caller's typed message."
            } else {
                "Use as reference only."
            };
            self.append(
                "thinking",
                &format!(
                    "Caller context {id}. {action}
{}",
                    json!(text)
                ),
                wire,
            );
        }
        self.checkpoint(now);
        wire.phone(json!({
            "type":"oracle_v2.context", "thread_id":self.thread_id,
            "items":self.contexts, "revision":self.revision, "context_id":id,
        }));
    }
}
