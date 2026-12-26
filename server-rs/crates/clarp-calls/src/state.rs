//! How long a ring is waited for, and the handles that wait.

use std::collections::HashMap;

/// How long a waiting ring tool handle is retained before automatic eviction (5 minutes).
pub const WAIT_KEPT_MS: i64 = 5 * 60 * 1000;

/// Polling cadence while `clarp-admin call ring --wait` waits for ring resolution.
pub const RING_ASKED_EVERY_MS: u64 = 2_000;

/// Maximum time `clarp-admin call ring --wait` waits before returning current state.
pub const RING_WAITED_MS: i64 = 90_000;

/// Tracks waiting `clarp-admin call ring --wait` handles with bounded TTL eviction.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WaitTracker {
    entries: HashMap<String, (String, i64)>,
}

impl WaitTracker {
    /// Looks up the ring id remembered for a tool invocation key.
    pub fn get(&self, tool_call: &str) -> Option<String> {
        self.entries
            .get(tool_call)
            .map(|(ring_id, _)| ring_id.clone())
    }

    /// Remembers a ring id for `tool_call` and evicts stale entries older than [`WAIT_KEPT_MS`].
    pub fn insert(&mut self, tool_call: String, ring_id: String, now_ms: i64) {
        self.entries
            .retain(|_, (_, recorded_at)| now_ms.saturating_sub(*recorded_at) < WAIT_KEPT_MS);
        self.entries.insert(tool_call, (ring_id, now_ms));
    }

    /// Clears a finished waiting handle.
    pub fn remove(&mut self, tool_call: &str) {
        self.entries.remove(tool_call);
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}
