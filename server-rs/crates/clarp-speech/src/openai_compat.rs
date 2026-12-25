//! Generic OpenAI-compatible `/v1/audio/transcriptions` multipart speech-to-text adapter.
//!
//! One [`Listener`] implementation covers every cloud and local engine speaking the
//! `/v1/audio/transcriptions` multipart contract: OpenAI (`gpt-4o-transcribe` / `whisper-1`),
//! Groq (`whisper-large-v3-turbo`), Fireworks Whisper, Mistral Voxtral, OpenRouter
//! (`microsoft/mai-transcribe-2.5`, `elevenlabs/scribe-v3`), Speaches, `whisper.cpp` server,
//! and LocalAI.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde_json::Value;

use crate::listen::{
    Asked, Clip, Deaf, Heard, Listener, Observation, Segment, file_name, shared_http_agent, terms,
};
use crate::scribe::{Key, form};

/// Default OpenAI audio transcriptions endpoint.
pub const OPENAI_ENDPOINT: &str = "https://api.openai.com/v1/audio/transcriptions";
/// Default Groq OpenAI-compatible audio transcriptions endpoint.
pub const GROQ_ENDPOINT: &str = "https://api.groq.com/openai/v1/audio/transcriptions";
/// Default Fireworks OpenAI-compatible Whisper Turbo endpoint.
pub const FIREWORKS_ENDPOINT: &str =
    "https://audio-turbo.us-virginia-1.direct.fireworks.ai/v1/audio/transcriptions";
/// Default Mistral Voxtral audio transcriptions endpoint.
pub const MISTRAL_ENDPOINT: &str = "https://api.mistral.ai/v1/audio/transcriptions";
/// OpenRouter's audio transcriptions endpoint, one key for engines of several makers.
pub const OPENROUTER_ENDPOINT: &str = "https://openrouter.ai/api/v1/audio/transcriptions";
/// The engine OpenRouter hears with unless another is named.
pub const OPENROUTER_MODEL: &str = "microsoft/mai-transcribe-2.5";
/// What OpenRouter is told of the makers it may route a clip to: none that keeps what it
/// hears to train on.
const OPENROUTER_PROVIDER: &str = r#"{"data_collection":"deny"}"#;
/// How many words to listen for one OpenRouter request carries, and how long each may be.
const OPENROUTER_TERMS: usize = 100;
const OPENROUTER_TERM_CHARS: usize = 49;

/// Maximum characters of comma-joined vocabulary prompt forwarded to the provider.
const MAX_PROMPT_CHARS: usize = 800;

/// Which fields a request carries beside the model and the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldStyle {
    /// OpenAI's own: `response_format`, a single `language`, and the words as a `prompt`.
    OpenAi,
    /// OpenRouter's: each word as a `keyterms[]` field and the `provider` routing preference.
    /// No `language` (a maker that does not know a code answers 400; every engine listed
    /// finds the language by itself), no `prompt` and no `response_format`.
    OpenRouter,
}

/// One [`Listener`] supporting any OpenAI-compatible `/v1/audio/transcriptions` endpoint.
pub struct OpenAiCompatibleListener {
    provider_name: String,
    endpoint: String,
    model: String,
    response_format: String,
    key: Key,
    requires_api_key: bool,
    style: FieldStyle,
    timeout: Duration,
    forms: AtomicU64,
}

impl OpenAiCompatibleListener {
    /// Creates an OpenAI-compatible listener with explicit configuration.
    pub fn new(
        provider_name: impl Into<String>,
        endpoint: impl Into<String>,
        model: impl Into<String>,
        key: Key,
        requires_api_key: bool,
    ) -> Self {
        Self {
            provider_name: provider_name.into(),
            endpoint: endpoint.into(),
            model: model.into(),
            response_format: "json".to_string(),
            key,
            requires_api_key,
            style: FieldStyle::OpenAi,
            timeout: Duration::from_secs(60),
            forms: AtomicU64::new(0),
        }
    }

    /// OpenAI preset (`gpt-4o-transcribe`, reads `OPENAI_API_KEY` unless overridden via [`Self::with_key`]).
    pub fn openai() -> Self {
        Self::new(
            "OpenAI",
            OPENAI_ENDPOINT,
            "gpt-4o-transcribe",
            env_key("OPENAI_API_KEY"),
            true,
        )
    }

    /// Groq preset (`whisper-large-v3-turbo`, reads `GROQ_API_KEY` unless overridden via [`Self::with_key`]).
    pub fn groq() -> Self {
        Self::new(
            "Groq",
            GROQ_ENDPOINT,
            "whisper-large-v3-turbo",
            env_key("GROQ_API_KEY"),
            true,
        )
    }

    /// Fireworks Whisper preset (`whisper-v3-turbo`, reads `FIREWORKS_API_KEY` unless overridden).
    pub fn fireworks() -> Self {
        Self::new(
            "Fireworks",
            FIREWORKS_ENDPOINT,
            "whisper-v3-turbo",
            env_key("FIREWORKS_API_KEY"),
            true,
        )
    }

    /// Mistral Voxtral preset (`voxtral-mini-latest`, reads `MISTRAL_API_KEY` unless overridden).
    pub fn mistral_voxtral() -> Self {
        Self::new(
            "Mistral Voxtral",
            MISTRAL_ENDPOINT,
            "voxtral-mini-latest",
            env_key("MISTRAL_API_KEY"),
            true,
        )
    }

    /// OpenRouter preset (`microsoft/mai-transcribe-2.5`, reads `OPENROUTER_API_KEY` unless
    /// overridden via [`Self::with_key`]). Another of its engines is named with
    /// [`Self::with_model`] (`elevenlabs/scribe-v3`).
    pub fn openrouter() -> Self {
        let mut listener = Self::new(
            "OpenRouter",
            OPENROUTER_ENDPOINT,
            OPENROUTER_MODEL,
            env_key("OPENROUTER_API_KEY"),
            true,
        );
        listener.style = FieldStyle::OpenRouter;
        listener.response_format.clear();
        listener
    }

    /// Local OpenAI-compatible server preset (Speaches, `whisper.cpp` server, LocalAI).
    ///
    /// Normalizes `base_url` to end with `/v1/audio/transcriptions` unless it already ends with
    /// `/audio/transcriptions` or `/inference`. No API key is required by default, though an
    /// optional bearer key can still be attached via [`Self::with_key`].
    pub fn local_openai_compat(base_url: impl AsRef<str>, model: impl Into<String>) -> Self {
        Self::new(
            "Local OpenAI-compatible",
            normalize_transcription_endpoint(base_url.as_ref()),
            model,
            Box::new(|| None),
            false,
        )
    }

    /// Overrides the dynamic API key lookup closure.
    pub fn with_key(mut self, key: Key) -> Self {
        self.key = key;
        self
    }

    /// Overrides the target model name (for example `"whisper-1"` on the OpenAI preset).
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = model.into();
        self
    }

    /// Overrides the full HTTP endpoint URL (useful for proxies or local loopback stand-ins).
    pub fn at(mut self, endpoint: impl Into<String>) -> Self {
        self.endpoint = endpoint.into();
        self
    }

    /// Overrides the `response_format` multipart field (for example `"verbose_json"`).
    pub fn with_response_format(mut self, format: impl Into<String>) -> Self {
        self.response_format = format.into();
        self
    }

    /// Overrides the per-request HTTP timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Overrides the display provider label used in diagnostics.
    pub fn with_provider_name(mut self, name: impl Into<String>) -> Self {
        self.provider_name = name.into();
        self
    }

    pub fn provider_name(&self) -> &str {
        &self.provider_name
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    pub fn model(&self) -> &str {
        &self.model
    }

    pub fn response_format(&self) -> &str {
        &self.response_format
    }

    pub fn requires_api_key(&self) -> bool {
        self.requires_api_key
    }

    pub fn style(&self) -> FieldStyle {
        self.style
    }

    /// Builds the multipart text fields preceding the `file` part.
    ///
    /// Multi-language sets (`"en,nb"`) are omitted so the engine auto-detects the spoken language.
    pub fn fields(&self, asked: &Asked<'_>) -> Vec<(&'static str, String)> {
        let mut fields = vec![("model", self.model.clone())];
        if self.style == FieldStyle::OpenRouter {
            fields.extend(
                terms(asked.listen_for)
                    .into_iter()
                    .take(OPENROUTER_TERMS)
                    .map(|term| {
                        (
                            "keyterms[]",
                            term.chars().take(OPENROUTER_TERM_CHARS).collect(),
                        )
                    }),
            );
            fields.push(("provider", OPENROUTER_PROVIDER.to_string()));
            return fields;
        }
        if !self.response_format.is_empty() {
            fields.push(("response_format", self.response_format.clone()));
        }
        let single_language = |lang: &&str| {
            let trimmed = lang.trim();
            !trimmed.is_empty() && !trimmed.contains(',')
        };
        if let Some(language) = asked.language.filter(single_language) {
            fields.push(("language", language.trim().to_string()));
        }
        if let Some(prompt) = build_prompt(asked.listen_for) {
            fields.push(("prompt", prompt));
        }
        fields
    }
}

impl Listener for OpenAiCompatibleListener {
    fn hear_observed(
        &self,
        clip: Clip<'_>,
        asked: Asked<'_>,
        observed: &mut Observation,
    ) -> Result<Heard, Deaf> {
        observed.note_handed(asked.language);
        let key = (self.key)()
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty());
        if self.requires_api_key && key.is_none() {
            return Err(Deaf::Failed(format!(
                "{} API key is not configured",
                self.provider_name
            )));
        }

        let content_type = if clip.content_type.is_empty() {
            "audio/webm"
        } else {
            clip.content_type
        };
        let number = self.forms.fetch_add(1, Ordering::Relaxed);
        let boundary = format!("----clarp{:016x}{number:08x}", clip.audio.len());
        let body = form(
            &boundary,
            &self.fields(&asked),
            ("file", file_name(content_type)),
            content_type,
            clip.audio,
        );

        let mut request = shared_http_agent()
            .post(&self.endpoint)
            .config()
            .timeout_global(Some(self.timeout))
            .build()
            .header(
                "Content-Type",
                format!("multipart/form-data; boundary={boundary}"),
            );
        if let Some(token) = key.as_deref() {
            request = request.header("Authorization", format!("Bearer {token}"));
        }

        let mut response = observed
            .send_http(|| request.send(&body[..]))
            .map_err(|error| {
                Deaf::Failed(format!("{} request failed: {error}", self.provider_name))
            })?;

        let status = response.status().as_u16();
        let said = response.body_mut().read_to_string().unwrap_or_default();
        if !(200..300).contains(&status) {
            return Err(Deaf::Failed(refused(&self.provider_name, status, &said)));
        }
        let answer: Value = serde_json::from_str(&said).map_err(|error| {
            Deaf::Failed(format!(
                "{} response was not valid JSON: {error}",
                self.provider_name
            ))
        })?;
        parse_response(&self.provider_name, &answer)
    }
}

/// Normalizes a local base URL into a `/v1/audio/transcriptions` endpoint.
pub fn normalize_transcription_endpoint(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.ends_with("/audio/transcriptions") || trimmed.ends_with("/inference") {
        trimmed.to_string()
    } else if trimmed.ends_with("/v1") {
        format!("{trimmed}/audio/transcriptions")
    } else {
        format!("{trimmed}/v1/audio/transcriptions")
    }
}

/// Joins non-empty comma-separated vocabulary terms into an OpenAI `prompt` hint, bounded to
/// [`MAX_PROMPT_CHARS`] characters.
fn build_prompt(listen_for: &str) -> Option<String> {
    let words = terms(listen_for);
    if words.is_empty() {
        return None;
    }
    let mut prompt = String::new();
    let mut chars = 0usize;
    for word in words {
        let word_len = word.chars().count();
        let sep_len = if prompt.is_empty() { 0 } else { 2 };
        if chars + sep_len + word_len > MAX_PROMPT_CHARS {
            break;
        }
        if !prompt.is_empty() {
            prompt.push_str(", ");
        }
        prompt.push_str(&word);
        chars += sep_len + word_len;
    }
    (!prompt.is_empty()).then_some(prompt)
}

fn env_key(var_name: &'static str) -> Key {
    Box::new(move || {
        std::env::var(var_name)
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    })
}

fn refused(provider_name: &str, status: u16, said: &str) -> String {
    let detail: String = said.chars().take(200).collect();
    let detail = if detail.is_empty() {
        "no reason given"
    } else {
        detail.as_str()
    };
    format!("{provider_name} HTTP {status}: {detail}")
}

/// Parses both compact OpenAI `json` (`{"text": "..."}`) and `verbose_json`
/// (`{"text": "...", "duration": ..., "segments": [{"text": "...", "no_speech_prob": ...}]}`)
/// responses into [`Heard`].
pub(crate) fn parse_response(provider_name: &str, answer: &Value) -> Result<Heard, Deaf> {
    let duration = answer["duration"]
        .as_f64()
        .or_else(|| answer["duration"].as_str()?.trim().parse().ok())
        .or_else(|| answer["segments"].as_array()?.last()?.get("end")?.as_f64())
        // OpenRouter says how long the clip was in what it bills.
        .or_else(|| answer["usage"]["seconds"].as_f64())
        .unwrap_or(0.0);

    if let Some(raw_segments) = answer["segments"].as_array() {
        let segments: Vec<Segment> = raw_segments
            .iter()
            .filter_map(|item| {
                let text = item["text"].as_str()?;
                let no_speech_prob = item["no_speech_prob"].as_f64().unwrap_or(0.0);
                Some(Segment {
                    text: text.to_string(),
                    no_speech_prob,
                })
            })
            .collect();
        if !segments.is_empty() {
            return Ok(Heard {
                segments,
                seconds: duration,
            });
        }
    }

    let Some(text) = answer["text"].as_str() else {
        return Err(Deaf::Failed(format!(
            "{provider_name} response had no text"
        )));
    };
    Ok(Heard::text(text, duration))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "openai_compat_tests.rs"]
mod tests;
