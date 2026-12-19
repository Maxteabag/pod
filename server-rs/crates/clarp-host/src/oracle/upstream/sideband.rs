//! Adapt a GPT-Live sideband to the existing provider socket driver.
use super::*;
use crate::oracle::call::webrtc::provider::{self, Provider};
use tokio::time::Instant;

pub(super) const WRITE: Duration = Duration::from_secs(2);

pub(super) struct Attached {
    id: String,
    provider: Provider,
    muted: bool,
    recording_voice: Option<String>,
    finalized: bool,
    pub(super) video: bool,
    pub(super) close_at: Option<Instant>,
}

impl Attached {
    pub(super) fn accepts(&mut self, event: &Value) -> bool {
        // The HTTP exchange started the provider session. WebRTC carries
        // primary media and has no input PCM append on the sideband.
        match event["type"].as_str() {
            Some("session.close") if self.close_at.is_none() => {
                let wait = if self.recording_voice.is_some() {
                    Duration::from_secs(8)
                } else {
                    provider::FINALIZE
                };
                self.close_at = Some(Instant::now() + wait);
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
                recording_voice: None,
                finalized: false,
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

    pub(in crate::oracle) fn live_1_2(&self, app: &App) -> bool {
        self.sideband()
            || matches!(self.protocol, Protocol::GptLive(None))
                && app.config.live_model == "gpt-live-1.2"
    }

    pub(in crate::oracle) fn store_recording(&mut self, voice: Option<String>) {
        if let Protocol::GptLive(Some(attached)) = &mut self.protocol {
            attached.recording_voice = voice;
        }
    }

    pub(in crate::oracle) fn finalized_recording(&self) -> Option<(String, String)> {
        let Protocol::GptLive(Some(attached)) = &self.protocol else {
            return None;
        };
        Some((
            attached.finalized.then(|| attached.id.clone())?,
            attached.recording_voice.clone()?,
        ))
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
        match tokio::time::timeout_at(deadline, provider::final_event(&mut self.socket)).await {
            Ok(Ok(Some(mut event))) => {
                if let Protocol::GptLive(Some(attached)) = &mut self.protocol {
                    attached.receive(&mut event);
                }
                return Some(event);
            }
            Ok(Err(())) => return None,
            Ok(Ok(None)) | Err(_) => {}
        }
        let Protocol::GptLive(Some(attached)) = &mut self.protocol else {
            return None;
        };
        // A broken or timed-out attachment is no longer our receiver.
        let _ = tokio::time::timeout(WRITE, self.socket.close(None)).await;
        let mut event = attached.provider.cleanup(&attached.id).await?;
        attached.receive(&mut event);
        Some(event)
    }
}

impl Attached {
    pub(super) fn receive(&mut self, event: &mut Value) -> bool {
        match event["type"].as_str() {
            Some("conversation.delegation.created") => {
                event["type"] = json!("session.delegation.created");
            }
            Some("error")
                if self.close_at.is_some()
                    || event["error"]["code"]
                        .as_str()
                        .is_some_and(|code| code.contains("finaliz")) =>
            {
                self.recording_voice = None;
            }
            Some("session.closed") => {
                self.finalized = event["error"].is_null()
                    && event["finalization_error"].is_null()
                    && event["session"]["store"] != false
                    && !event["reason"].as_str().is_some_and(|reason| {
                        reason.contains("error") || reason.contains("failed")
                    })
                    && event["session"]["id"]
                        .as_str()
                        .is_none_or(|id| id == self.id);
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
