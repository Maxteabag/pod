//! The Host's two Janitor Defaults on the engine (feature
//! `janitor_default_tiers`; the wire is in `clarp_core::janitor_defaults`):
//! read on connecting and whenever a janitor or proactive thinking was
//! changed, and written one field at a time.

use clarp_core::janitor_defaults::{self as tiers, Defaults, Field, Tier};
use clarp_core::json::Object;
use clarp_core::tr;
use serde_json::Value;

use crate::{Change, Engine};

const WRITE_TAG: &str = "janitor-defaults-write";
const READ_PREFIX: &str = "janitor-defaults-read:";

#[derive(Default)]
pub(crate) struct JanitorDefaults {
    /// The Host lists the feature.
    feature: bool,
    /// The newest read; an earlier one's answer is not taken.
    pending_read: Option<String>,
    /// What the Host said last (or this desktop wrote), None before it said.
    now: Option<Defaults>,
    /// The values before this desktop's write, put back if the Host refuses it.
    before_write: Option<Defaults>,
}

impl Engine {
    /// The connected Host has the two tiers.
    pub fn janitor_tiers_offered(&self) -> bool {
        self.proactive.janitors.feature
    }

    /// What they are set to, None until the Host said.
    pub fn janitor_defaults(&self) -> Option<&Defaults> {
        self.proactive.janitors.now.as_ref()
    }

    /// Writes one field of a tier; it shows at once, and a refusal puts the
    /// old values back and says so.
    pub fn set_janitor_default(&mut self, tier: Tier, field: Field, value: &str) {
        let held = &mut self.proactive.janitors;
        if !held.feature || held.before_write.is_some() {
            return;
        }
        let Some(before) = held.now.clone() else { return };
        if before.tier(tier).get(field) == value {
            return;
        }
        let mut after = before.clone();
        after.set(tier, field, value);
        held.pending_read = None;
        held.before_write = Some(before);
        held.now = Some(after);
        self.changes.push(Change::Preferences);
        self.api.patch_json(WRITE_TAG, tiers::PATH, tiers::body(tier, field, value));
    }

    pub(crate) fn janitor_defaults_server_info(&mut self, info: &Object) {
        let feature = tiers::offered_by(info);
        if feature != self.proactive.janitors.feature {
            self.proactive.janitors = JanitorDefaults { feature, ..JanitorDefaults::default() };
            self.changes.push(Change::Preferences);
        }
        self.read_janitor_defaults();
    }

    fn read_janitor_defaults(&mut self) {
        self.proactive.janitors.pending_read = None;
        if self.proactive.janitors.feature && self.proactive.janitors.before_write.is_none() {
            let tag = format!("{READ_PREFIX}{}", uuid::Uuid::new_v4());
            self.api.get(&tag, tiers::PATH, &[]);
            self.proactive.janitors.pending_read = Some(tag);
        }
    }

    /// Endpoint replacement discards pending replies: an unanswered write
    /// must not block the new connection's read.
    pub(crate) fn reset_janitor_defaults_requests(&mut self) {
        self.proactive.janitors.pending_read = None;
        if let Some(before) = self.proactive.janitors.before_write.take() {
            self.proactive.janitors.now = Some(before);
            self.changes.push(Change::Preferences);
        }
    }

    /// A janitor or the Deep tier changed, here or on another device.
    pub(crate) fn janitor_defaults_event(&mut self, kind: &str, event: &Object) {
        let janitor = kind == "agent-roster" && event.get("kind").and_then(Value::as_str) == Some(tiers::ROSTER_KIND);
        if janitor || kind == clarp_core::proactive::EVENT {
            self.read_janitor_defaults();
        }
    }

    pub(crate) fn janitor_defaults_json(&mut self, tag: &str, object: &Object) -> bool {
        if tag == WRITE_TAG {
            self.proactive.janitors.before_write = None;
        } else if tag.starts_with(READ_PREFIX) {
            if self.proactive.janitors.pending_read.as_deref() != Some(tag) {
                return true;
            }
            self.proactive.janitors.pending_read = None;
        } else {
            return false;
        }
        if let Some(now) = Defaults::read(object)
            && self.proactive.janitors.now.as_ref() != Some(&now)
        {
            self.proactive.janitors.now = Some(now);
            self.changes.push(Change::Preferences);
        }
        true
    }

    pub(crate) fn janitor_defaults_failure(&mut self, tag: &str, detail: &str) -> bool {
        if tag.starts_with(READ_PREFIX) {
            if self.proactive.janitors.pending_read.as_deref() == Some(tag) {
                self.proactive.janitors.pending_read = None;
            }
            // Unread, the rows are not shown.
            return true;
        }
        if tag != WRITE_TAG {
            return false;
        }
        if let Some(before) = self.proactive.janitors.before_write.take() {
            self.proactive.janitors.now = Some(before);
            self.changes.push(Change::Preferences);
        }
        // i18n: error banner: a setting was not saved on the computer; {0} is the settings section's name, {1} the computer's reason
        self.set_error(&tr!("{0} not saved: {1}", tr!("Janitors"), detail));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn engine() -> Engine {
        Engine::new(
            crate::Config {
                base_url: "http://127.0.0.1:1".into(),
                token: String::new(),
                settings: clarp_core::settings::Settings::in_memory(),
                workspace_store: None,
                keyring: false,
                transcript_cache: None,
                form_events: None,
            },
            || {},
        )
        .unwrap()
    }

    fn obj(value: Value) -> Object {
        value.as_object().cloned().unwrap()
    }

    fn answer(deep_model: &str) -> Object {
        obj(json!({"fast": {"backend": "agy-acp", "model": "gemini-helium-medium", "effort": ""},
            "deep": {"backend": "claude", "model": deep_model, "effort": ""}, "deep_backends": ["claude", "codex", "agy-acp"]}))
    }

    fn offered(engine: &mut Engine) -> String {
        engine.janitor_defaults_server_info(&obj(json!({"capabilities": {"features": [tiers::FEATURE]}})));
        engine.proactive.janitors.pending_read.clone().unwrap()
    }

    fn deep(engine: &Engine) -> String {
        engine.janitor_defaults().unwrap().deep.model.clone()
    }

    #[test]
    fn an_older_host_is_neither_read_nor_written() {
        let mut engine = engine();
        engine.janitor_defaults_server_info(&obj(json!({"capabilities": {"features": ["janitor_defaults"]}})));
        assert!(!engine.janitor_tiers_offered());
        assert!(engine.proactive.janitors.pending_read.is_none());
        engine.set_janitor_default(Tier::Deep, Field::Model, "claude-fable-5-2");
        assert!(engine.proactive.janitors.before_write.is_none());
    }

    #[test]
    fn a_write_shows_at_once_and_a_refusal_puts_the_old_value_back() {
        let mut engine = engine();
        let read = offered(&mut engine);
        assert!(engine.janitor_defaults().is_none(), "nothing is shown before the Host said");
        assert!(engine.janitor_defaults_json(&read, &answer("claude-opus-5-6")));
        engine.set_janitor_default(Tier::Deep, Field::Model, "claude-fable-5-2");
        assert_eq!(deep(&engine), "claude-fable-5-2");
        assert!(engine.janitor_defaults_failure(WRITE_TAG, "no"));
        assert_eq!(deep(&engine), "claude-opus-5-6");
        assert!(engine.error().contains("no"), "{}", engine.error());
    }

    #[test]
    fn a_change_elsewhere_is_read_again_and_a_slow_read_is_not_taken() {
        let mut engine = engine();
        let first = offered(&mut engine);
        let event = obj(json!({"type": "agent-roster", "kind": tiers::ROSTER_KIND}));
        engine.janitor_defaults_event("agent-roster", &event);
        let second = engine.proactive.janitors.pending_read.clone().unwrap();
        assert_ne!(first, second);
        engine.janitor_defaults_json(&second, &answer("new"));
        engine.janitor_defaults_json(&first, &answer("old"));
        assert_eq!(deep(&engine), "new");
        engine.janitor_defaults_event(clarp_core::proactive::EVENT, &Object::new());
        assert!(engine.proactive.janitors.pending_read.is_some(), "the Deep tier is proactive thinking's model");
    }
}
