//! Diagnostic transcription audio-clip validation, binary framing, and retention eviction policies.

use std::time::{Duration, SystemTime};

use serde_json::{Value, json};

pub const CLIP_MAX_AGE: Duration = Duration::from_secs(14 * 86_400);
pub const CLIP_MAX_COUNT: usize = 500;
pub const MAX_CLIP_META_BYTES: usize = 128 * 1024;
pub const RETAIN_AUDIO_SETTING: &str = "transcription.retain_audio";

/// Returns `true` when `trace` is a valid lowercase hex trace ID (8..=64 characters).
pub fn valid_trace_id(trace: &str) -> bool {
    (8..=64).contains(&trace.len())
        && trace
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Metadata header attached to a retained diagnostic audio clip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipMeta<'a> {
    pub trace_id: &'a str,
    pub content_type: &'a str,
    pub session: &'a str,
    pub run_id: i64,
    pub model: &'a str,
    pub bytes: usize,
    pub created_at: i64,
    pub utterance_id: Option<&'a str>,
    pub job_id: Option<&'a str>,
}

impl ClipMeta<'_> {
    pub fn to_json(&self) -> Value {
        let mut obj = serde_json::Map::new();
        obj.insert("trace_id".into(), json!(self.trace_id));
        obj.insert("content_type".into(), json!(self.content_type));
        obj.insert("session".into(), json!(self.session));
        obj.insert("run_id".into(), json!(self.run_id));
        obj.insert("model".into(), json!(self.model));
        obj.insert("bytes".into(), json!(self.bytes));
        obj.insert("created_at".into(), json!(self.created_at));
        if let Some(uid) = self.utterance_id.filter(|s| !s.is_empty()) {
            obj.insert("utterance_id".into(), json!(uid));
        }
        if let Some(job) = self.job_id.filter(|s| !s.is_empty()) {
            obj.insert("job_id".into(), json!(job));
        }
        Value::Object(obj)
    }
}

/// Encodes a diagnostic clip as `[u32_le meta_len][meta_json][raw_audio_bytes]`.
pub fn encode_clip_frame(meta: &ClipMeta<'_>, audio: &[u8]) -> Option<Vec<u8>> {
    let meta_json = meta.to_json().to_string();
    if meta_json.len() > MAX_CLIP_META_BYTES {
        return None;
    }
    let meta_len = u32::try_from(meta_json.len()).ok()?;
    let mut out = Vec::with_capacity(4 + meta_json.len() + audio.len());
    out.extend_from_slice(&meta_len.to_le_bytes());
    out.extend_from_slice(meta_json.as_bytes());
    out.extend_from_slice(audio);
    Some(out)
}

/// Decodes a framed diagnostic clip buffer, validating metadata length and declared payload size.
pub fn decode_clip_frame(bytes: &[u8]) -> Option<(Value, Vec<u8>)> {
    let header: [u8; 4] = bytes.get(..4)?.try_into().ok()?;
    let meta_len = u32::from_le_bytes(header) as usize;
    if meta_len > MAX_CLIP_META_BYTES {
        return None;
    }
    let meta_end = 4usize.checked_add(meta_len)?;
    let meta_slice = bytes.get(4..meta_end)?;
    let meta: Value = serde_json::from_slice(meta_slice).ok()?;
    let declared_size = usize::try_from(meta["bytes"].as_u64()?).ok()?;
    let audio = bytes.get(meta_end..)?;
    if audio.len() != declared_size {
        return None;
    }
    Some((meta, audio.to_vec()))
}

/// Selects items that should be evicted under the `(max_count, max_age)` retention policy.
/// Keeps up to `max_count` newest entries whose age at `now` does not exceed `max_age`.
pub fn select_expired_clips<T: Ord>(
    mut items: Vec<(SystemTime, T)>,
    now: SystemTime,
    max_count: usize,
    max_age: Duration,
) -> Vec<T> {
    items.sort_unstable_by(|a, b| b.cmp(a));
    items
        .into_iter()
        .enumerate()
        .filter_map(|(idx, (when, id))| {
            let too_many = idx >= max_count;
            let too_old = now.duration_since(when).unwrap_or_default() > max_age;
            (too_many || too_old).then_some(id)
        })
        .collect()
}

const SAFE_AUDIO_CONTENT_TYPES: &[&str] = &[
    "audio/webm",
    "audio/mp4",
    "audio/m4a",
    "audio/x-m4a",
    "audio/mpeg",
    "audio/mp3",
    "audio/wav",
    "audio/x-wav",
    "audio/wave",
    "audio/ogg",
    "audio/opus",
    "audio/flac",
    "audio/x-flac",
    "audio/aac",
    "audio/caf",
    "audio/x-caf",
    "audio/l16",
    "audio/pcm",
    "audio/3gpp",
    "audio/3gpp2",
    "audio/amr",
];

/// Validates a MIME type against an allowlist of safe `audio/*` primary types, returning
/// `"application/octet-stream"` for anything else (such as `text/html` or `image/svg+xml`).
pub fn safe_audio_content_type(raw: &str) -> &'static str {
    let primary = raw
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    SAFE_AUDIO_CONTENT_TYPES
        .iter()
        .copied()
        .find(|allowed| *allowed == primary)
        .unwrap_or("application/octet-stream")
}

/// Extracts a safe allowlisted `audio/*` `Content-Type` from clip metadata, falling back to
/// `"application/octet-stream"` so untrusted uploads can never be served as HTML or SVG.
pub fn clip_content_type(meta: &Value) -> &'static str {
    meta["content_type"]
        .as_str()
        .map(safe_audio_content_type)
        .unwrap_or("application/octet-stream")
}
