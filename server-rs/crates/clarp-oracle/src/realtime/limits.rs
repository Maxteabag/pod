//! Retire identities only when the corresponding authority is gone. Never
//! evict an old item, response or function ID to admit a new one.

use super::{Session, Value, audio_transcript};

// Per identity class, over four new turns per second for an hour. Deltas
// are scoped to one response (over ten minutes even at 100 frames/s).
pub(super) const IDS: usize = 16_384;
pub(super) const ID_BYTES: usize = 256;
pub(super) const DELTAS: usize = 65_536;
pub(super) const TEXT_BYTES: usize = 256 * 1024;
pub(super) const OUTSTANDING: usize = 128;
pub(super) const CONTEXT_BYTES: usize = 2 * 1024 * 1024;
pub(super) const CONTEXT_PARTS: usize = 1024;

fn too_long(value: &Value, max: usize) -> bool {
    value.as_str().is_some_and(|s| s.len() > max)
}

// Check sizes before copying data into effects or a pending tool. In
// particular, validate the entire final batch before the first delegation.
pub(super) fn accepts(event: &Value) -> bool {
    let response = &event["response"];
    if [
        &event["event_id"],
        &event["item_id"],
        &event["response_id"],
        &response["id"],
        &response["metadata"]["oracle_item_id"],
    ]
    .into_iter()
    .any(|id| too_long(id, ID_BYTES))
    {
        return false;
    }
    if event["type"] == "conversation.item.input_audio_transcription.completed" {
        return !too_long(&event["transcript"], TEXT_BYTES);
    }
    if event["type"] != "response.done" {
        return true;
    }
    audio_transcript(response).is_none_or(|t| t.len() <= TEXT_BYTES)
        && response["output"].as_array().is_none_or(|items| {
            items.len() <= OUTSTANDING
                && items.iter().all(|item| {
                    !too_long(&item["call_id"], ID_BYTES)
                        && !too_long(&item["arguments"], TEXT_BYTES)
                })
        })
}

impl Session {
    // All three adapter entry points finish through reply before the caller
    // sees any effects. One bounded event may cross a limit, never escape it.
    pub(super) fn within_limits(&self) -> bool {
        self.seen_items.len() <= IDS
            && self.seen_responses.len() <= IDS
            && self.seen_calls.len() <= IDS
            && self.handed.len() <= OUTSTANDING
            && self.cancels.len() <= OUTSTANDING
    }
}
