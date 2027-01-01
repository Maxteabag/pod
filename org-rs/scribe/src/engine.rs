//! The engine that makes text of speech: any server that takes `POST /v1/audio/transcriptions` the
//! way that Whisper's do. It is the one that the operator chose, and no other is ever asked.
use crate::language;
use crate::server::{EngineAt, Segment};
use crate::speech::Clip;
use crate::RATE;
use reqwest::multipart::{Form, Part};
use reqwest::{Client, Url};
use serde::Deserialize;
use std::time::Duration;

/// How long it may take, whatever was said, and for each second of speech. A large model on a small
/// machine needs minutes for a single word, and slow is not broken.
const PATIENCE_S: u64 = 600;
const PATIENCE_PER_S: u64 = 20;

/// Why there is no text. The words of `why` are for the operator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// It does not answer, or not now.
    Unreachable(String),
    /// It does not do this for us.
    Refused(String),
}

impl Failure {
    /// What the organization server calls it.
    pub fn reason(&self) -> &'static str {
        match self {
            Self::Unreachable(_) => "engine_unreachable",
            Self::Refused(_) => "engine_refused",
        }
    }

    pub fn why(&self) -> &str {
        let (Self::Unreachable(why) | Self::Refused(why)) = self;
        why
    }
}

#[derive(Deserialize)]
struct Piece {
    /// In seconds since the clip began.
    start: f64,
    end: f64,
    text: String,
}

#[derive(Deserialize)]
struct Answer {
    language: Option<String>,
    text: String,
    segments: Option<Vec<Piece>>,
}

pub struct Engine {
    client: Client,
    url: Url,
    model: String,
    key: Option<String>,
}

impl Engine {
    /// `key` is for an engine that wants to know who asks.
    pub fn new(at: &EngineAt, key: Option<&str>) -> Result<Self, String> {
        let url = Url::parse(&at.url)
            .and_then(|url| url.join("v1/audio/transcriptions"))
            .map_err(|err| format!("the address of the engine: {err}"))?;
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|err| err.to_string())?;
        Ok(Self {
            client,
            url,
            model: at.model.clone(),
            key: key.map(str::to_string),
        })
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    /// What `who` said in this clip.
    pub async fn hear(&self, who: &str, clip: &Clip) -> Result<Vec<Segment>, Failure> {
        let unreachable = |err: reqwest::Error| Failure::Unreachable(err.without_url().to_string());
        let sound = Part::bytes(wav(&clip.samples)).file_name("speech.wav");
        let sound = sound.mime_str("audio/wav").map_err(unreachable)?;
        let form = Form::new()
            .part("file", sound)
            .text("model", self.model.clone())
            .text("response_format", "verbose_json")
            .text("timestamp_granularities[]", "segment")
            .text("temperature", "0");
        let seconds = clip.samples.len() as u64 / u64::from(RATE);
        let patience = Duration::from_secs(PATIENCE_S + PATIENCE_PER_S * seconds);
        let mut request = self.client.post(self.url.clone()).timeout(patience);
        if let Some(key) = &self.key {
            request = request.bearer_auth(key);
        }
        let answer = request.multipart(form).send().await.map_err(unreachable)?;
        let status = answer.status();
        if !status.is_success() {
            // What it says of it may repeat what it was sent.
            let why = format!("the engine answers {status}");
            let later = status.is_server_error() || matches!(status.as_u16(), 408 | 425 | 429);
            return Err(if later {
                Failure::Unreachable(why)
            } else {
                Failure::Refused(why)
            });
        }
        let answer = answer.bytes().await.map_err(unreachable)?;
        let answer: Answer = serde_json::from_slice(&answer).map_err(|err| {
            // Neither the answer nor what serde quotes of it goes into a log.
            let place = (err.line(), err.column());
            Failure::Refused(format!("the engine answers something else, at {place:?}"))
        })?;
        Ok(answer.segments(who, clip))
    }
}

impl Answer {
    fn segments(self, who: &str, clip: &Clip) -> Vec<Segment> {
        let language = self.language.as_deref().and_then(language::code);
        let whole = Piece {
            start: 0.0,
            end: f64::INFINITY,
            text: self.text,
        };
        let pieces = self.segments.filter(|pieces| !pieces.is_empty());
        let pieces = whole_words(pieces.unwrap_or_else(|| vec![whole]));
        let place = |seconds: f64| {
            let ms = clip.start_ms as f64 + seconds.max(0.0) * 1000.0;
            // It may be a little past the end, and nobody spoke there.
            (ms.min(clip.end_ms() as f64).round() as i64).max(clip.start_ms)
        };
        let said = pieces.into_iter().map(|piece| Segment {
            speaker: who.to_string(),
            start_ms: place(piece.start),
            end_ms: place(piece.end.max(piece.start)),
            language: language.clone(),
            text: piece.text.trim().to_string(),
        });
        said.filter(|said| !said.text.is_empty()).collect()
    }
}

/// Puts pieces together that are one word. A model may set a mark of time in the middle of it, and
/// what comes after that has no space before it. An engine that sends no such spaces at all does
/// not say so, and each of its pieces stays alone.
fn whole_words(pieces: Vec<Piece>) -> Vec<Piece> {
    let is_new = |piece: &Piece| piece.text.starts_with(char::is_whitespace);
    let has_spaces = pieces.iter().any(is_new);
    let mut whole: Vec<Piece> = Vec::with_capacity(pieces.len());
    for piece in pieces {
        match whole.last_mut() {
            Some(last) if has_spaces && !is_new(&piece) => {
                last.text.push_str(&piece.text);
                last.end = piece.end;
            }
            _ => whole.push(piece),
        }
    }
    whole
}

/// The samples as a file that every engine reads.
fn wav(samples: &[i16]) -> Vec<u8> {
    const HEAD: u32 = 36;
    let bytes = u32::try_from(samples.len() * 2).unwrap_or(u32::MAX - HEAD);
    let mut file = Vec::with_capacity(44 + samples.len() * 2);
    file.extend(b"RIFF");
    file.extend((HEAD + bytes).to_le_bytes());
    file.extend(b"WAVEfmt ");
    file.extend(16_u32.to_le_bytes());
    // Whole numbers, one voice.
    file.extend(1_u16.to_le_bytes());
    file.extend(1_u16.to_le_bytes());
    file.extend(RATE.to_le_bytes());
    file.extend((RATE * 2).to_le_bytes());
    file.extend(2_u16.to_le_bytes());
    file.extend(16_u16.to_le_bytes());
    file.extend(b"data");
    file.extend(bytes.to_le_bytes());
    file.extend(samples.iter().flat_map(|one| one.to_le_bytes()));
    file
}

#[cfg(test)]
mod tests;
