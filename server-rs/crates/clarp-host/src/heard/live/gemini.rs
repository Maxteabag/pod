//! Gemini Transcribe Live 1 (`models/gemini-transcribe-live-1`) on `/transcribe/live`.
//!
//! The socket opens while the chat's words are compiled; the setup frame carries them. Audio
//! goes as `realtimeInput.audio`; every `serverContent.inputTranscription` segment is kept
//! across mid-clip pauses, and the client's `end` becomes `audioStreamEnd`, after which the
//! stream ends at the next `turnComplete` or `generationComplete`.

use clarp_heard::GEMINI_TRANSCRIBE_LIVE;
use clarp_speech::gemini_transcribe::{encode_base64, language_codes};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Map, Value, json};
use tokio_tungstenite::tungstenite::Message as WsMessage;

use super::dial::dial_upstream;
use super::{
    Early, Engine, LiveHooks, Next, Open, Opening, StartFrame, Step, UPSTREAM_CLOSE_TIMEOUT,
    Unopened, key_for, wait_open,
};
use crate::line::Line;

/// Gemini Live's BidiGenerateContent WebSocket endpoint.
pub(super) const ENDPOINT: &str = "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";

const MODEL_RESOURCE: &str = "models/gemini-transcribe-live-1";

/// Builds the Gemini Live setup frame.
/// CRITICAL: `customVocabulary` and `languageCodes` MUST live inside
/// `setup.inputAudioTranscription`, never under `generationConfig`.
pub(super) fn build_setup_frame(vocab: &[String], language: &str) -> Value {
    let mut input_transcription = Map::new();
    if !vocab.is_empty() {
        input_transcription.insert("customVocabulary".to_string(), json!(vocab));
    }
    if let Some(codes) = language_codes(Some(language)) {
        input_transcription.insert("languageCodes".to_string(), json!(codes));
    }
    json!({
        "setup": {
            "model": MODEL_RESOURCE,
            "generationConfig": { "responseModalities": ["TEXT"] },
            "inputAudioTranscription": Value::Object(input_transcription),
        }
    })
}

/// Opens Gemini Live for a stream: the socket and the chat's words at once, then the setup,
/// then its `setupComplete`.
pub(super) async fn open(
    line: &mut Line,
    hooks: &LiveHooks,
    start: &StartFrame,
    trace_id: &str,
    early: &mut Early,
) -> Result<Open<Gemini>, Unopened> {
    let key = key_for(hooks, "gemini", "Gemini API key is not configured")?;
    // Opening the socket to Google and compiling the chat's words wait on different things:
    // neither waits for the other.
    let (dialed, listening) = tokio::join!(
        dial_upstream(
            &hooks.gemini_url,
            "x-goog-api-key",
            &key,
            hooks.handshake_timeout
        ),
        (hooks.vocabulary)(
            GEMINI_TRANSCRIBE_LIVE,
            start.session.clone(),
            trace_id.to_string(),
            start.hands_free
        ),
    );
    let socket = dialed.map_err(|why| Unopened::Failed("upstream_connect_failed", why))?;
    let (mut up, mut down) = socket.split();
    let setup = build_setup_frame(&listening.terms, &start.language);
    if up
        .send(WsMessage::Text(setup.to_string().into()))
        .await
        .is_err()
    {
        let why = "Failed to send Gemini Live setup frame".to_string();
        return Err(Unopened::Failed("upstream_setup_failed", why));
    }
    let opened = wait_open(
        line,
        &mut down,
        hooks.handshake_timeout,
        early,
        Gemini::NAME,
        |said| {
            if said.get("setupComplete").is_some() {
                Opening::Open
            } else if said.get("error").is_some() {
                Opening::Refused(String::new())
            } else {
                Opening::Wait
            }
        },
    )
    .await;
    if let Err(why) = opened {
        let _ = tokio::time::timeout(UPSTREAM_CLOSE_TIMEOUT, up.close()).await;
        return Err(why);
    }
    let engine = Gemini {
        mime_type: format!("audio/pcm;rate={}", start.sample_rate),
        finals: String::new(),
        language: String::new(),
    };
    Ok(Open {
        up,
        down,
        engine,
        listening,
    })
}

/// Gemini's side of a stream: the audio's type, the segments so far and the language.
pub(super) struct Gemini {
    mime_type: String,
    finals: String,
    language: String,
}

impl Engine for Gemini {
    const ID: &'static str = GEMINI_TRANSCRIBE_LIVE;
    const NAME: &'static str = "Gemini Live";

    fn audio(&self, pcm: &[u8]) -> WsMessage {
        let frame = json!({
            "realtimeInput": {
                "audio": { "mimeType": self.mime_type, "data": encode_base64(pcm) }
            }
        });
        WsMessage::Text(frame.to_string().into())
    }

    fn end(&self) -> WsMessage {
        let frame = json!({ "realtimeInput": { "audioStreamEnd": true } });
        WsMessage::Text(frame.to_string().into())
    }

    fn read(&mut self, message: &Value, ended: bool) -> Step {
        if message.get("error").is_some() {
            let why = "Gemini Live returned an upstream error".to_string();
            return Step::failed("upstream_error", why);
        }
        let Some(content) = message.get("serverContent") else {
            return Step::go(Vec::new());
        };
        let text_of = |part: Option<&Value>| {
            part.and_then(|it| it["text"].as_str())
                .unwrap_or("")
                .trim()
                .to_string()
        };
        let mut tell = Vec::new();
        if let Some(it) = content.get("inputTranscription") {
            let lang = it
                .get("languageCode")
                .or_else(|| it.get("language"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if !lang.is_empty() {
                self.language = lang.to_string();
            }
            let segment = text_of(Some(it));
            if !segment.is_empty() {
                if !self.finals.is_empty() {
                    self.finals.push(' ');
                }
                self.finals.push_str(&segment);
                tell.push(json!({
                    "type": "segment",
                    "text": segment,
                    "full_text": self.finals,
                    "language": self.language,
                }));
            }
        }
        let delta = text_of(content.get("interimInputTranscription"));
        if !delta.is_empty() {
            let combined = if self.finals.is_empty() {
                delta.clone()
            } else {
                format!("{} {delta}", self.finals)
            };
            tell.push(json!({ "type": "interim", "text": combined, "delta": delta }));
        }
        let done = |key: &str| content[key].as_bool().unwrap_or(false);
        let next = if ended && (done("generationComplete") || done("turnComplete")) {
            Next::Done
        } else {
            Next::Go
        };
        Step { tell, next }
    }

    fn heard(&self) -> (String, String) {
        (self.finals.clone(), self.language.clone())
    }
}
