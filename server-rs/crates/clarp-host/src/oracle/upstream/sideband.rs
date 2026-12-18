//! Adapt a GPT-Live sideband to the existing provider socket driver.
use super::*;
use crate::oracle::call::webrtc::provider::{self, Provider};
use tokio::time::Instant;

pub(super) const WRITE: Duration = Duration::from_secs(2);

pub(super) struct Attached {
    id: String,
    provider: Provider,
    muted: bool,
    pub(super) video: bool,
    pub(super) close_at: Option<Instant>,
}

impl Attached {
    pub(super) fn accepts(&mut self, event: &Value) -> bool {
        // The HTTP exchange started the provider session. WebRTC carries
        // primary media and has no input PCM append on the sideband.
        match event["type"].as_str() {
            Some("session.close") if self.close_at.is_none() => {
                self.close_at = Some(Instant::now() + provider::FINALIZE);
                true
            }
            Some("session.input_audio.mute") if self.close_at.is_none() => {
                self.muted = true;
                true
            }
            Some("session.start" | "session.input_audio.append" | "session.input_video.append") => {
                false
            }
            Some(_) => self.close_at.is_none(),
            None => false,
        }
    }
}

impl Upstream {
    pub(in crate::oracle) fn attached(
        socket: Voice,
        key: String,
        id: String,
        provider: Provider,
        video: bool,
    ) -> Self {
        Self {
            socket,
            protocol: Protocol::GptLive(Some(Box::new(Attached {
                id,
                provider,
                muted: false,
                video,
                close_at: None,
            }))),
            events: VecDeque::new(),
            failures: Vec::new(),
            secrets: vec![key],
        }
    }

    pub(in crate::oracle) fn sideband(&self) -> bool {
        matches!(&self.protocol, Protocol::GptLive(Some(_)))
    }

    pub(in crate::oracle) fn video(&self) -> bool {
        matches!(&self.protocol, Protocol::GptLive(Some(attached)) if attached.video)
    }

    pub(in crate::oracle) async fn finalize_sideband(&mut self, app: &App) -> Option<Value> {
        let Protocol::GptLive(Some(attached)) = &self.protocol else {
            return None;
        };
        let close_at = attached.close_at;
        if close_at.is_none() {
            let _ = self.send(app, json!({"type":"session.close"})).await;
        }
        let deadline = self.close_at().unwrap_or_else(Instant::now);
        if let Ok(Some(event)) =
            tokio::time::timeout_at(deadline, provider::final_event(&mut self.socket)).await
        {
            return Some(event);
        }
        let Protocol::GptLive(Some(attached)) = &self.protocol else {
            return None;
        };
        // A broken or timed-out attachment is no longer our receiver.
        let _ = tokio::time::timeout(WRITE, self.socket.close(None)).await;
        attached.provider.cleanup(&attached.id).await
    }
}

impl Attached {
    pub(super) fn receive(&mut self, event: &mut Value) -> bool {
        match event["type"].as_str() {
            Some("conversation.delegation.created") => {
                event["type"] = json!("session.delegation.created");
            }
            Some("session.input_audio.muted") => self.muted = true,
            Some("session.input_audio.unmuted") => self.muted = false,
            // OpenAI reflects microphone samples received before its
            // mute gate. They have no input authority while muted.
            Some("session.input_audio.append") if self.muted => return false,
            _ => {}
        }
        true
    }
}
