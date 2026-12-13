//! A gateway can reuse an ID once a response or cancellation freed its
//! slot. That never gives the ID a second chance to act in this call.
use super::{FUNCTION_ID_BYTES, FUNCTION_IDS, Gemini, RequestState, Value, list};
use std::collections::BTreeMap;

// Private to the translation of a validated frame. Never accept these fields
// from a peer or pass an ignored request's arguments to the conversation.
const ABANDONED: &str = "oracle_v2.abandoned_functions";
const UNBOUND: &str = "oracle_v2.unbound_functions";

impl Gemini {
    /// Local transcript for an explicit phone message or the first words
    /// from the microphone afterwards. Neither can extend the prior input.
    pub const MANAGED_INPUT_START: &'static str = "oracle_v2.managed_input_start";

    /// Before binding any functions for the new input, give superseded
    /// proposals an empty finish hook. Preserve cancellations and replies
    /// already collected while their finish hook waited for phone input.
    pub fn begin_managed_input(&mut self) {
        for request in self.calls.values_mut() {
            if request.state == RequestState::Live
                && request.parts.iter().all(|part| part.instruction)
            {
                request.state = RequestState::Unbound;
            }
        }
    }
}

enum Seen {
    Proposed,
    Cancelled,
}

/// Per managed connection, including proposals received while on hold.
#[derive(Default)]
pub struct ManagedFunctions {
    seen: BTreeMap<String, Seen>,
}

impl ManagedFunctions {
    fn id<'a>(&self, value: &'a Value) -> Result<&'a str, &'static str> {
        let id = value
            .as_str()
            .filter(|s| s.len() <= FUNCTION_ID_BYTES)
            .ok_or("invalid Gemini function id")?;
        // Use the same lifetime bound as personal calls. Never evict an ID
        // that could subsequently revive a retired or cancelled request.
        if self.seen.len() >= FUNCTION_IDS && !self.seen.contains_key(id) {
            return Err("too many Gemini function ids");
        }
        Ok(id)
    }

    /// Filter validated proposals before translation. Return whether the
    /// packet can supply words. A replay cannot lend them to a later ID.
    pub fn prepare(&mut self, frame: &mut Value, blocked: bool) -> Result<bool, &'static str> {
        let fields = frame.as_object_mut().ok_or("invalid Gemini frame")?;
        fields.remove(ABANDONED);
        fields.remove(UNBOUND);
        if let Some(cancel) = fields.get("toolCallCancellation") {
            let ids = cancel["ids"]
                .as_array()
                .ok_or("invalid Gemini cancellation")?;
            for value in ids {
                let id = self.id(value)?;
                self.seen.insert(id.to_owned(), Seen::Cancelled);
            }
        }
        let Some(tool) = fields.get_mut("toolCall") else {
            return Ok(!blocked);
        };
        let calls = tool
            .get_mut("functionCalls")
            .and_then(Value::as_array_mut)
            .filter(|calls| !calls.is_empty())
            .ok_or("invalid Gemini calls")?;
        let offered = calls.len();
        let mut ignored = Vec::new();
        for mut call in std::mem::take(calls) {
            let id = self.id(&call["id"])?;
            match self.seen.get(id) {
                Some(Seen::Cancelled) => continue,
                Some(Seen::Proposed) => {}
                None => {
                    self.seen.insert(id.to_owned(), Seen::Proposed);
                    if !blocked {
                        calls.push(call);
                        continue;
                    }
                }
            }
            ignored.push(call["id"].take());
        }
        let take_words = calls.len() == offered;
        if calls.is_empty() {
            fields.remove("toolCall");
        } else if !take_words {
            // A mixed batch cannot attribute its transcript to an ID. Its
            // fresh callbacks must not fall back to earlier speech either.
            let ids = calls.drain(..).map(|mut call| call["id"].take()).collect();
            fields.remove("toolCall");
            fields.insert(UNBOUND.into(), Value::Array(ids));
        }
        if !ignored.is_empty() {
            fields.insert(ABANDONED.into(), Value::Array(ignored));
        }
        Ok(take_words)
    }
}

pub(super) fn abandoned(frame: &Value) -> impl Iterator<Item = &str> {
    list(&frame[ABANDONED]).iter().filter_map(Value::as_str)
}

pub(super) fn unbound(frame: &Value) -> impl Iterator<Item = &str> {
    list(&frame[UNBOUND]).iter().filter_map(Value::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_validated_calls_can_supply_abandoned_ids() {
        let mut input = ManagedFunctions::default();
        for blocked in [false, true] {
            let mut forged = json!({(ABANDONED):["unknown"], (UNBOUND):["unknown"]});
            assert_eq!(input.prepare(&mut forged, blocked), Ok(!blocked));
            assert!(abandoned(&forged).next().is_none());
            assert!(unbound(&forged).next().is_none());
        }
        let long_id = "x".repeat(FUNCTION_ID_BYTES + 1);
        let mut oversized = json!({"toolCallCancellation":{"ids":[long_id]}});
        assert!(input.prepare(&mut oversized, false).is_err());
        let ids: Vec<_> = (0..FUNCTION_IDS).map(|n| n.to_string()).collect();
        let mut full = json!({"toolCallCancellation":{"ids":ids}});
        assert!(input.prepare(&mut full, true).is_ok());
        let mut extra = json!({"toolCallCancellation":{"ids":["extra"]}});
        assert!(input.prepare(&mut extra, false).is_err());
        let mut replay = json!({"toolCall":{"functionCalls":[{
            "id":"0","name":"delegate_to_agent","args":{"request":"retired"}
        }]}});
        assert_eq!(input.prepare(&mut replay, false), Ok(false));
        assert!(replay.get("toolCall").is_none() && abandoned(&replay).next().is_none());
    }
}
