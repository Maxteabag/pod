//! ElevenLabs Scribe v3 Live: the streaming engine of `/transcribe/live` beside Gemini Live.
//!
//! What is said on its socket, as the Host speaks it (checked against the service on
//! 25 Dec 2026). This module only builds and reads the messages; the Host owns the socket.
//!
//! - The socket opens at [`ENDPOINT`] with the key in `xi-api-key`, and in its address the
//!   model, `audio_format=pcm_<rate>`, `commit_strategy=vad` (the service commits a segment at
//!   each pause it hears) and each word to listen for as a `keyterms` parameter of its own.
//! - The service says `session_started` first. Audio goes as `input_audio_chunk` messages,
//!   each carrying base64 PCM16 mono at the rate the address named.
//! - It answers `partial_transcript`, the text not yet committed (each replaces the one
//!   before), and `committed_transcript`, a finished segment.
//! - The client ends with an empty chunk that carries `commit: true`; the service commits
//!   what it has not, and that `committed_transcript` is the last of the stream.

use serde_json::{Value, json};

use crate::gemini_transcribe::encode_base64;
use crate::listen::strip;
use crate::nova::in_an_address;

/// Where ElevenLabs takes a live stream.
pub const ENDPOINT: &str = "wss://api.elevenlabs.io/v1/speech-to-text/realtime";
/// The model, by ElevenLabs' own name.
pub const MODEL: &str = "scribe_v3_live";
/// The most words one stream may be told to listen for.
pub const MOST_TERMS: usize = 100;
/// The most characters of one word; a longer one is cut, as the batch engine's are.
pub const MOST_TERM_CHARS: usize = 49;
/// The most characters of all words together.
pub const MOST_CHARS: usize = 1000;
/// The rates of PCM16 the service takes (`audio_format=pcm_<rate>`).
const RATES: [u32; 6] = [8_000, 16_000, 22_050, 24_000, 44_100, 48_000];

/// The words a stream is told to listen for, from `words` in their order: each cut to
/// [`MOST_TERM_CHARS`], each once (whatever its case), no more than [`MOST_TERMS`] and no more
/// than [`MOST_CHARS`] together. A word that would go over the characters left is passed
/// over, and a shorter one after it may still fit.
pub fn keyterms(words: &[String]) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut chars = 0;
    for word in words {
        if kept.len() == MOST_TERMS {
            break;
        }
        let word: String = strip(word).chars().take(MOST_TERM_CHARS).collect();
        let length = word.chars().count();
        if length == 0 || chars + length > MOST_CHARS || !seen.insert(word.to_lowercase()) {
            continue;
        }
        chars += length;
        kept.push(word);
    }
    kept
}

/// Whether the service takes PCM16 at `rate`.
pub fn takes_rate(rate: u32) -> bool {
    RATES.contains(&rate)
}

/// The address a stream opens: `endpoint` (the service's, or a stand-in's) with the model,
/// the audio's rate, commits at the pauses the service hears, and each of `keyterms` (as
/// [`keyterms`] chose them) under a name of its own.
pub fn address(endpoint: &str, rate: u32, keyterms: &[String]) -> String {
    let mut named = vec![
        ("model_id", MODEL.to_string()),
        ("audio_format", format!("pcm_{rate}")),
        ("commit_strategy", "vad".to_string()),
    ];
    named.extend(keyterms.iter().map(|term| ("keyterms", term.clone())));
    let query: Vec<String> = named
        .iter()
        .map(|(name, value)| format!("{name}={}", in_an_address(value)))
        .collect();
    let joint = if endpoint.contains('?') { '&' } else { '?' };
    format!("{endpoint}{joint}{}", query.join("&"))
}

/// One piece of audio, PCM16 mono at `rate`, as it goes on the socket.
pub fn audio_chunk(pcm: &[u8], rate: u32) -> String {
    json!({
        "message_type": "input_audio_chunk",
        "audio_base_64": encode_base64(pcm),
        "commit": false,
        "sample_rate": rate,
    })
    .to_string()
}

/// The end of the audio: an empty piece that commits what the service has not.
pub fn commit(rate: u32) -> String {
    json!({
        "message_type": "input_audio_chunk",
        "audio_base_64": "",
        "commit": true,
        "sample_rate": rate,
    })
    .to_string()
}

/// What one message of the service says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The session is open; audio may go.
    Started,
    /// The text not yet committed, whole.
    Partial(String),
    /// A finished segment (empty: a commit with nothing heard).
    Committed(String),
    /// The language the service heard, from a message that carries nothing else for the Host.
    Language(String),
    /// Something the service refused that does not end the stream: a commit with too little
    /// audio to hear, or one asked for too soon after another.
    Note(String),
    /// A failure that ends the stream, by its kind (`auth_error`, `quota_exceeded`, ...).
    Failed(String),
    /// A message the Host has no use for.
    Other,
}

/// Reads one message of the service.
pub fn read(message: &Value) -> Event {
    let kind = message["message_type"].as_str().unwrap_or("");
    let text = || strip(message["text"].as_str().unwrap_or("")).to_string();
    match kind {
        "session_started" => Event::Started,
        "partial_transcript" => Event::Partial(text()),
        "committed_transcript" => Event::Committed(text()),
        "committed_transcript_with_timestamps" => match language(message) {
            Some(code) => Event::Language(code),
            None => Event::Other,
        },
        "commit_throttled" | "insufficient_audio_activity" => Event::Note(kind.to_string()),
        "error"
        | "quota_exceeded"
        | "rate_limited"
        | "resource_exhausted"
        | "session_time_limit_exceeded"
        | "unaccepted_terms"
        | "queue_overflow"
        | "chunk_size_exceeded" => Event::Failed(kind.to_string()),
        other if other.ends_with("_error") => Event::Failed(other.to_string()),
        _ => Event::Other,
    }
}

fn language(message: &Value) -> Option<String> {
    let code = message["language_code"].as_str().map(strip)?;
    (!code.is_empty()).then(|| code.to_string())
}

/// What the client is told after a message of the service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Update {
    /// Words not yet final: everything committed with the partial after it, and the partial.
    Interim { text: String, delta: String },
    /// A finished segment, and everything committed so far.
    Segment { text: String, full_text: String },
    /// Nothing to tell.
    Nothing,
}

/// What a stream has heard: its committed segments, the partial after them, how many commits
/// came, and the language the service named last.
#[derive(Debug, Default, Clone)]
pub struct Transcript {
    pub committed: String,
    pub partial: String,
    pub commits: usize,
    pub language: String,
}

impl Transcript {
    /// Takes in what one message said and what the client is to be told of it.
    pub fn take(&mut self, event: &Event) -> Update {
        match event {
            Event::Partial(text) => {
                self.partial.clone_from(text);
                if text.is_empty() {
                    return Update::Nothing;
                }
                let whole = if self.committed.is_empty() {
                    text.clone()
                } else {
                    format!("{} {text}", self.committed)
                };
                Update::Interim {
                    text: whole,
                    delta: text.clone(),
                }
            }
            Event::Committed(text) => {
                self.partial.clear();
                self.commits += 1;
                if text.is_empty() {
                    return Update::Nothing;
                }
                if !self.committed.is_empty() {
                    self.committed.push(' ');
                }
                self.committed.push_str(text);
                Update::Segment {
                    text: text.clone(),
                    full_text: self.committed.clone(),
                }
            }
            Event::Language(code) => {
                self.language.clone_from(code);
                Update::Nothing
            }
            _ => Update::Nothing,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
#[path = "scribe_live_tests.rs"]
mod tests;
