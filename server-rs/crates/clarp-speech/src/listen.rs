//! The port to what listens: an engine that turns a clip of speech into text.
//!
//! A Host can have several: one of its own on the machine ([`crate::whisper`]) and others it
//! reaches over the network ([`crate::scribe`]). Each is asked the same way and answers the
//! same way, so which one hears a clip is a setting, and another engine is another file here.
//! What is done with what an engine heard (which pieces are kept, what is thrown away as
//! invented) is not an engine's business: the Host does that the same for all of them.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

pub(crate) mod google;
mod provider;
mod upload;
pub(crate) use provider::shared_http_agent;
pub use provider::speech_agent;

/// The first byte of a batch answer can come long after the upload.
/// Size is available even for compressed clips without duration metadata.
/// Allow 30 s for a short note, then one second per additional 16 KiB,
/// up to the phones' ten-minute wait for a long recording.
pub fn response_wait(bytes: usize) -> Duration {
    let extra = bytes
        .saturating_sub(128 * 1024)
        .div_ceil(16 * 1024)
        .min(570);
    Duration::from_secs(30 + extra as u64)
}

/// Bound an abandoned phase without limiting the total time of a moving upload.
/// Keep the caller's HTTP agent, including its resolver, proxy and redirect policy.
pub fn batch_request(
    request: ureq::RequestBuilder<ureq::typestate::WithBody>,
    wait: Duration,
) -> ureq::RequestBuilder<ureq::typestate::WithBody> {
    request
        .config()
        .timeout_global(None)
        .timeout_resolve(Some(Duration::from_secs(10)))
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_send_request(Some(upload::STALL))
        .timeout_per_write(Some(upload::STALL))
        // The speech transport starts this allowance only once the
        // final buffered bytes have drained. ureq starts recv_response
        // as soon as the local socket accepts the last write.
        .timeout_recv_response(None)
        .timeout_per_read(Some(wait))
        .timeout_recv_body(Some(Duration::from_secs(60)))
        .build()
}

/// A clip of speech as an app recorded it.
#[derive(Debug, Clone, Copy)]
pub struct Clip<'a> {
    pub audio: &'a [u8],
    /// What the app says the clip is (`audio/mp4`).
    pub content_type: &'a str,
}

/// What an engine is asked besides the clip.
#[derive(Debug, Clone, Copy)]
pub struct Asked<'a> {
    /// Words to listen for, in one line, set apart by commas: names, the words of a trade.
    /// An engine that takes none ignores them.
    pub listen_for: &'a str,
    /// The language that is spoken (`en`), when it is known. `None` leaves it to the engine.
    pub language: Option<&'a str>,
    /// How long to wait for an engine that hears one clip at a time and is hearing another.
    pub wait: Duration,
}

/// One piece of what an engine heard.
#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    pub text: String,
    /// How likely it is that nobody spoke in this piece. 0 from an engine that does not say.
    pub no_speech_prob: f64,
}

/// What an engine heard in a clip.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Heard {
    pub segments: Vec<Segment>,
    /// How long the clip is, where the engine says so, or how long the engine took: for the
    /// record of the clip, never for the answer.
    pub seconds: f64,
}

impl Heard {
    /// What an engine heard that answers with one text.
    pub fn text(text: impl Into<String>, seconds: f64) -> Self {
        Self {
            segments: vec![Segment {
                text: text.into(),
                no_speech_prob: 0.0,
            }],
            seconds,
        }
    }
}

/// Why an engine heard nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Deaf {
    /// The engine is still getting ready: its model is being loaded.
    Loading,
    /// The engine hears one clip at a time and did not come free in time.
    Busy,
    /// It failed. These words are private to the Host log and may contain provider text.
    Failed(String),
}

/// What happened at an adapter boundary. The language a provider was asked to use and
/// whether it got any of the recording are independent facts.
#[derive(Default)]
pub struct Observation {
    /// Only a saved, complete recording requests anonymous speaker groups.
    pub request_speakers: bool,
    /// The provider refused this batch for its size or duration.
    pub retry_smaller: bool,
    pub handed: Option<String>,
    /// Anonymous labels returned by the selected adapter. Never a speaker identity.
    pub speaker_segments: Vec<(usize, String)>,
    /// Provider times in seconds. Gaps remain gaps, including long pauses.
    pub timed_segments: Vec<(f64, f64, String)>,
    // A multi-piece Google request and an adapter's retries share this count.
    sends: AtomicUsize,
    // Scoped to one clip. No audio, session or provider identifiers in the journal.
    upload_timeout: std::sync::atomic::AtomicBool,
}

impl Observation {
    pub(crate) fn segments(&mut self, words: &serde_json::Value, label: &str, text: &str) {
        let Some(words) = words.as_array() else {
            return;
        };
        self.timed_segments = words
            .iter()
            .filter_map(|word| {
                let spoken = word[text].as_str()?;
                let start = word["start"].as_f64()?;
                let end = word["end"].as_f64()?;
                (start >= 0.0 && end >= start && !spoken.trim().is_empty())
                    .then(|| (start, end, spoken.to_owned()))
            })
            .collect();
        // Keep the provider's grouping, including non-contiguous returns
        // to an earlier voice. Never use a provider string as a person's name.
        let mut labels = std::collections::HashMap::new();
        let mut segments = Vec::new();
        for word in words {
            let Some(spoken) = word[text].as_str().filter(|s| !s.trim().is_empty()) else {
                continue;
            };
            let id = &word[label];
            let number = if id.is_u64() || id.as_str().is_some_and(|s| !s.trim().is_empty()) {
                let next = labels.len() + 1;
                *labels.entry(id.to_string()).or_insert(next)
            } else {
                0
            };
            segments.push((number, spoken.to_owned()));
        }
        if !labels.is_empty() {
            self.speaker_segments = segments;
        }
    }

    pub fn sent(&self) -> bool {
        self.sends.load(Ordering::Relaxed) != 0
    }

    pub(crate) fn note_handed(&mut self, language: Option<&str>) {
        self.handed = Some(language.unwrap_or("auto").into());
    }

    fn sending_audio<T, E>(
        &self,
        send: impl FnOnce() -> Result<T, E>,
        never_left: impl FnOnce(&E) -> bool,
    ) -> Result<T, E> {
        self.sends.fetch_add(1, Ordering::Relaxed);
        let result = send();
        if result.as_ref().is_err_and(never_left) {
            // A refusal can take back only this request's count.
            self.sends.fetch_sub(1, Ordering::Relaxed);
        }
        result
    }
}

/// An engine that turns speech into text.
pub trait Listener: Send + Sync {
    /// Turns a clip into text. It may take as long as the clip is long, so it is never
    /// called where nothing may wait.
    fn hear(&self, clip: Clip<'_>, asked: Asked<'_>) -> Result<Heard, Deaf> {
        self.hear_observed(clip, asked, &mut Observation::default())
    }

    /// Records the language at the adapter boundary and sending evidence at the request.
    fn hear_observed(
        &self,
        clip: Clip<'_>,
        asked: Asked<'_>,
        observed: &mut Observation,
    ) -> Result<Heard, Deaf>;

    /// Whether the engine could hear a clip now.
    fn ready(&self) -> bool {
        true
    }
}

/// Whether Python's `str.strip()` would take this sign off an end: what `str.isspace()`
/// calls space. The rules of speech are the Python Host's, and are held to its answers.
pub fn is_space(sign: char) -> bool {
    sign.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&sign)
}

/// A text without the space around it, as Python's `str.strip()` leaves it.
pub fn strip(text: &str) -> &str {
    text.trim_matches(is_space)
}

/// The words an engine is asked to listen for, from the one line they are handed over in.
pub fn terms(listen_for: &str) -> Vec<String> {
    listen_for
        .split(',')
        .map(strip)
        .filter(|term| !term.is_empty())
        .map(str::to_string)
        .collect()
}

/// What a clip is called when it is handed to an engine over the network, by what it says
/// it is.
pub fn file_name(content_type: &str) -> &'static str {
    let kind = content_type.to_lowercase();
    if kind.contains("mp4") || kind.contains("m4a") {
        "audio.m4a"
    } else if kind.contains("wav") {
        "audio.wav"
    } else if kind.contains("ogg") {
        "audio.ogg"
    } else if kind.contains("mpeg") || kind.contains("mp3") {
        "audio.mp3"
    } else {
        "audio.webm"
    }
}

/// The ending of the file a clip is written to for an engine that reads what a clip is off
/// its name.
pub fn suffix(content_type: &str) -> &'static str {
    if content_type.contains("mp4") || content_type.contains("m4a") {
        ".m4a"
    } else if content_type.contains("wav") {
        ".wav"
    } else if content_type.contains("ogg") {
        ".ogg"
    } else {
        ".webm"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_times_are_independent_of_speaker_labels() {
        let mut observation = Observation::default();
        let words = serde_json::json!([
            {"text":"one","start":0.0,"end":0.4},
            {"text":"unknown"},
            {"text":"reversed","start":12.0,"end":1.0},
            {"text":"two","start":1654.0,"end":1654.5}
        ]);
        observation.segments(&words, "speaker_id", "text");
        assert!(observation.speaker_segments.is_empty());
        assert_eq!(
            observation.timed_segments,
            vec![
                (0.0, 0.4, "one".to_owned()),
                (1654.0, 1654.5, "two".to_owned())
            ]
        );
    }

    #[test]
    fn the_small_rules_of_a_clip() {
        assert_eq!(terms(" Clarp , Maximus,, "), ["Clarp", "Maximus"]);
        assert!(terms(" , ").is_empty());
        assert_eq!(file_name("Audio/MP4"), "audio.m4a");
        assert_eq!(file_name(""), "audio.webm");
        assert_eq!(suffix("audio/mp4"), ".m4a");
        assert_eq!(
            suffix("AUDIO/WAV"),
            ".webm",
            "as it is written, like the Python Host"
        );
        assert_eq!(strip("\u{1c} a \u{a0}"), "a");
        let heard = Heard::text("Open the log.", 1.5);
        assert_eq!(heard.segments.len(), 1);
        assert!(heard.segments[0].no_speech_prob < 0.6);
    }
}
