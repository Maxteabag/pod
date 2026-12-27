//! The connected Host's Proactive Audit, read when its dialog asks
//! (feature `proactive_audit_log`; `clarp_core::proactive_audit`).

use clarp_core::json::Object;
use clarp_core::proactive_audit::{self as audit, Entry};

use crate::{Change, Engine};

const READ_PREFIX: &str = "proactive-audit-read:";

#[derive(Default)]
pub(super) struct Audit {
    pub(super) offered: bool,
    /// The read under way; an answer to an earlier one is dropped.
    pending: Option<String>,
    /// None until the Host has answered, and after a read that failed.
    entries: Option<Vec<Entry>>,
}

impl Audit {
    /// Another connection: what was read or asked for is not its Host's.
    pub(super) fn reset(&mut self) {
        self.pending = None;
        self.entries = None;
    }
}

impl Engine {
    /// The connected Host keeps an audit that can be read.
    pub fn proactive_audit_offered(&self) -> bool {
        self.proactive.audit.offered
    }

    pub fn proactive_audit_loading(&self) -> bool {
        self.proactive.audit.pending.is_some()
    }

    /// The entries last read, the newest first; None when none could be.
    pub fn proactive_audit(&self) -> Option<&[Entry]> {
        self.proactive.audit.entries.as_deref()
    }

    /// Reads the audit again.
    pub fn read_proactive_audit(&mut self) {
        if !self.proactive.audit.offered {
            return;
        }
        let tag = format!("{READ_PREFIX}{}", uuid::Uuid::new_v4());
        self.api.get(&tag, audit::PATH, &[("limit", audit::LIMIT)]);
        self.proactive.audit.pending = Some(tag);
        self.changes.push(Change::Preferences);
    }

    /// An answer, or None for a read that failed; false for another's tag.
    pub(super) fn audit_reply(&mut self, tag: &str, answer: Option<&Object>) -> bool {
        if !tag.starts_with(READ_PREFIX) {
            return false;
        }
        if self.proactive.audit.pending.as_deref() == Some(tag) {
            self.proactive.audit.pending = None;
            self.proactive.audit.entries = answer.and_then(audit::read);
            self.changes.push(Change::Preferences);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{engine, obj};
    use super::*;
    use serde_json::json;

    #[test]
    fn the_audit_is_read_only_where_offered_and_the_latest_read_wins() {
        let mut engine = engine();
        engine.proactive_server_info(&obj(json!({"capabilities": {"features": ["proactive_thinking"]}})));
        engine.read_proactive_audit();
        assert!(!engine.proactive_audit_offered() && !engine.proactive_audit_loading());

        engine.proactive_server_info(&obj(json!({"capabilities": {"features": ["proactive_thinking", audit::FEATURE]}})));
        engine.read_proactive_audit();
        let slow = engine.proactive.audit.pending.clone().unwrap();
        engine.read_proactive_audit();
        let latest = engine.proactive.audit.pending.clone().unwrap();
        engine.handle_json(&slow, &obj(json!({"entries": []})));
        assert!(engine.proactive_audit_loading() && engine.proactive_audit().is_none(), "the slow answer is dropped");
        engine.handle_json(&latest, &obj(json!({"audit_log": true, "entries": [{"id": "a", "track": "deep_research", "outcome": "edited_unseen"}]})));
        assert_eq!(engine.proactive_audit().map(|e| (e.len(), e[0].outcome.as_str())), Some((1, "edited_unseen")));

        engine.read_proactive_audit();
        let failing = engine.proactive.audit.pending.clone().unwrap();
        assert!(engine.proactive_failure(&failing, "timed out", 0));
        assert!(engine.proactive_audit().is_none() && !engine.proactive_audit_loading(), "a failed read is no empty audit");
    }

    #[test]
    fn another_connection_starts_without_the_last_ones_entries() {
        let mut engine = engine();
        engine.proactive_server_info(&obj(json!({"capabilities": {"features": ["proactive_thinking", audit::FEATURE]}})));
        engine.read_proactive_audit();
        let tag = engine.proactive.audit.pending.clone().unwrap();
        engine.handle_json(&tag, &obj(json!({"entries": [{"id": "a"}]})));
        engine.reset_proactive_requests();
        assert!(engine.proactive_audit().is_none());
    }
}
