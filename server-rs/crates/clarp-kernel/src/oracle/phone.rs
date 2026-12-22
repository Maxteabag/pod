//! What a phone may send into a call of the Oracle.
//!
//! A phone sends sound, and a few words of its own: that it ends the call (and, after it was
//! put through to an agent, which handoff that was), that the voice is to stop speaking, and
//! what its user prefers. Nothing else is taken: the socket of a call is not a way to the
//! voice model or the router with the owner's key.
//!
//! The Python Host's `oracle_live_stable.client_event`, held to it by
//! `tests/fixtures/oracle-conversation-vectors.json`.

use serde_json::{Map, Value, json};

use crate::python;

/// The longest piece of sound a phone sends, as it is written.
pub const SOUND_SIGNS: usize = 262_144;
const VIDEO_SIGNS: usize = 512 * 1024;
pub const VIDEO_APPEND: &str = "session.input_video.append";

pub(super) fn video(fields: &Value) -> Option<(&str, &str)> {
    let image = fields["image"].as_str()?;
    let mime = fields
        .get("mime_type")
        .map_or(Some("image/jpeg"), Value::as_str)?;
    if image.is_empty()
        || image.len() > VIDEO_SIGNS
        || !matches!(mime, "image/jpeg" | "image/png" | "image/webp")
        || python::b64decode(image)?.is_empty()
    {
        return None;
    }
    Some((image, mime))
}

/// Whether this is the name of a handoff: `hof_` and 32 digits of a hexadecimal number in
/// small letters.
pub fn handoff_id(text: &str) -> bool {
    let hex = |sign: u8| sign.is_ascii_digit() || (b'a'..=b'f').contains(&sign);
    text.strip_prefix("hof_")
        .is_some_and(|rest| rest.len() == 32 && rest.bytes().all(hex))
}

/// How often a phone may ask to be told how work is going: never, or every ten seconds to
/// two minutes. A whole number.
pub fn interval(value: &Value) -> Option<i64> {
    let seconds = value.as_i64()?;
    (seconds == 0 || (10..=120).contains(&seconds)).then_some(seconds)
}

/// What a phone sent, as the Host takes it: its kind and what belongs to that kind, and
/// nothing else of what was written. `None`: nothing the Host takes.
pub fn event(raw: &str) -> Option<Value> {
    let value: Value = serde_json::from_str(raw).ok()?;
    event_value(&value)
}

pub(super) fn event_value(value: &Value) -> Option<Value> {
    let fields = value.as_object()?;
    let kind = fields.get("type")?.as_str()?;
    match kind {
        "session.input_audio.append" => {
            let sound = fields.get("audio")?.as_str()?;
            if sound.chars().count() > SOUND_SIGNS {
                return None;
            }
            let bytes = python::b64decode(sound)?;
            (!bytes.is_empty() && bytes.len().is_multiple_of(2))
                .then(|| json!({ "type": kind, "audio": sound }))
        }
        VIDEO_APPEND => {
            let (image, mime_type) = video(value)?;
            Some(json!({ "type": kind, "image": image, "mime_type": mime_type }))
        }
        "session.close" => match fields.get("handoff_id") {
            None | Some(Value::Null) => Some(json!({ "type": kind })),
            Some(Value::String(id)) if handoff_id(id) => {
                Some(json!({ "type": kind, "handoff_id": id }))
            }
            Some(_) => None,
        },
        "oracle_v2.interrupt" => {
            // An optional UUID correlates the local replay with its flush.
            // Even a malformed tag must not prevent an interruption.
            let id = fields
                .get("interrupt_id")
                .and_then(Value::as_str)
                .filter(|id| {
                    id.len() == 36
                        && id.bytes().enumerate().all(|(i, b)| {
                            if matches!(i, 8 | 13 | 18 | 23) {
                                b == b'-'
                            } else {
                                b.is_ascii_hexdigit()
                            }
                        })
                });
            Some(match id {
                Some(id) => json!({"type":kind,"interrupt_id":id}),
                None => json!({"type":kind}),
            })
        }
        "oracle_v2.input_ended" => Some(json!({ "type": kind })),
        "oracle_v2.preferences" => {
            let mut event = Map::new();
            event.insert("type".to_string(), json!(kind));
            if let Some(seconds) = fields.get("progress_interval_seconds") {
                interval(seconds)?;
                event.insert("progress_interval_seconds".to_string(), seconds.clone());
            }
            if let Some(narration) = fields.get("narration") {
                if narration != "on" && narration != "off" {
                    return None;
                }
                event.insert("narration".to_string(), narration.clone());
            }
            if let Some(earcons) = fields.get("earcons") {
                earcons.as_bool()?;
                event.insert("earcons".to_string(), earcons.clone());
            }
            (event.len() > 1).then_some(Value::Object(event))
        }
        _ => None,
    }
}

/// Commands for a GPT-Live WebRTC call. Media is owned by the peer connection.
pub fn webrtc_event(value: &Value) -> Option<Value> {
    let kind = value["type"].as_str()?;
    match kind {
        "session.input_audio.mute" | "session.input_audio.unmute" => Some(json!({"type":kind})),
        "session.thinking.append" => {
            let text = webrtc_text(&value["content"])?;
            Some(json!({"type":kind, "content":text, "delegation_id":null}))
        }
        "oracle_v2.context.add" | "oracle_v2.context.remove" => {
            let id = value["context_id"].as_str()?;
            if !(1..=80).contains(&id.len())
                || !id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            {
                return None;
            }
            if kind == "oracle_v2.context.remove" {
                return Some(json!({"type":kind,"context_id":id}));
            }
            if !value["image_base64"].is_null() {
                return None;
            }
            Some(
                json!({"type":kind, "context_id":id, "text":webrtc_text(&value["text"])?,
                "submit":value["submit"].as_bool().unwrap_or(false)}),
            )
        }
        "session.close" | "oracle_v2.preferences" | "oracle_v2.interrupt" => event_value(value),
        _ => None,
    }
}

fn webrtc_text(value: &Value) -> Option<&str> {
    let text = value.as_str()?.trim();
    // Bound typed input before copying it into provider context.
    (!text.is_empty() && text.len() <= 1200).then_some(text)
}
