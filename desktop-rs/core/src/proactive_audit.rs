//! The Proactive Audit (feature `proactive_audit_log`, Host contract 309):
//! what each proactive check decided and why, kept by the Host only while its
//! `audit_log` setting is on. Read, never written, here.

use serde_json::Value;

use crate::json::{self, Object};

/// The Host's feature name in `/server-info`.
pub const FEATURE: &str = "proactive_audit_log";
/// `GET ?limit=N` answers `{audit_log, entries}`, the newest first.
pub const PATH: &str = "/proactive-audit";
/// How many entries one read asks for.
pub const LIMIT: &str = "100";

/// One check.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub timestamp_ms: i64,
    /// `second_thought`, `lingering` or `deep_research`.
    pub track: String,
    /// Empty for a sweep that was about no one chat.
    pub agent_name: String,
    /// `spoke`, `silent`, `edited_unseen`, `held`, `skipped`, `dropped` or `error`.
    pub outcome: String,
    /// The Host's words after the outcome (`skipped: quiet hours`).
    pub reason: String,
    /// The model's own account of its decision.
    pub private_note: String,
}

impl Entry {
    fn from_json(object: &Object) -> Self {
        let written = json::string(object, "outcome");
        let (outcome, reason) = written.split_once(':').unwrap_or((&written, ""));
        Self {
            id: json::string(object, "id"),
            timestamp_ms: json::integer(object, "timestamp_ms"),
            track: json::string(object, "track"),
            agent_name: json::string(object, "agent_name"),
            outcome: outcome.trim().to_owned(),
            reason: reason.trim().to_owned(),
            private_note: json::string(object, "private_note").trim().to_owned(),
        }
    }
}

/// The entries of an answer; None when it is not an audit.
pub fn read(answer: &Object) -> Option<Vec<Entry>> {
    let entries = answer.get("entries").and_then(Value::as_array)?;
    Some(entries.iter().filter_map(Value::as_object).map(Entry::from_json).collect())
}

/// Whether a `/server-info` answer offers the audit.
pub fn offered_by(info: &Object) -> bool {
    crate::host_mode::has_server_info_feature(info, FEATURE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_outcome_is_split_from_its_reason() {
        let answer = json!({"audit_log": true, "entries": [
            {"id": "c", "timestamp_ms": 30, "track": "deep_research", "agent_name": "Mike", "outcome": "edited_unseen", "private_note": " The rate changed. "},
            {"id": "b", "timestamp_ms": 20, "track": "lingering", "agent_name": null, "outcome": "skipped: quiet hours"},
            "not an entry",
            {"id": "a", "outcome": "error: timed out: 30 s"}]});
        let entries = read(answer.as_object().unwrap()).unwrap();
        let read_out: Vec<_> = entries.iter().map(|e| (e.id.as_str(), e.outcome.as_str(), e.reason.as_str())).collect();
        assert_eq!(read_out, [("c", "edited_unseen", ""), ("b", "skipped", "quiet hours"), ("a", "error", "timed out: 30 s")]);
        assert_eq!((entries[0].track.as_str(), entries[0].private_note.as_str()), ("deep_research", "The rate changed."));
        assert_eq!((entries[1].agent_name.as_str(), entries[2].timestamp_ms), ("", 0));
        assert_eq!(read(json!({"error": "no"}).as_object().unwrap()), None, "a refusal is no empty audit");
    }

    #[test]
    fn only_a_host_that_lists_the_audit_offers_it() {
        let info = |features: Value| json!({"capabilities": {"features": features}}).as_object().cloned().unwrap();
        assert!(offered_by(&info(json!(["proactive_thinking", FEATURE]))));
        assert!(!offered_by(&info(json!(["proactive_thinking"]))));
    }
}
