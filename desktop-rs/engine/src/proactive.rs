//! Proactive thinking on the engine (feature `proactive_thinking`, Host
//! contract 304; names and words in `clarp_core::proactive`): whether the
//! Host offers it, its global settings (`GET /proactive-settings` on
//! connecting, its event, or this desktop's write while the Host answers),
//! and each agent's own Second Thought and Lingering choice, kept on the
//! agent's row and written with `POST /agent-proactive`.

use clarp_core::json::Object;
use clarp_core::proactive::{self as pro, AgentProactive, Choice, Kind, Settings};
use clarp_core::tr;
use serde_json::{Map, Value};

use crate::{Change, Engine};

mod audit;

const WRITE_TAG: &str = "proactive-settings-write";
const READ_PREFIX: &str = "proactive-settings-read:";
const AGENT_TAG: &str = "agent-proactive:";

#[derive(Default)]
pub(crate) struct Proactive {
    /// The Host lists the feature.
    feature: bool,
    /// A read started before a later write or event cannot restore old values.
    pending_read: Option<String>,
    /// What the Host said last (or this desktop wrote), None before it said.
    settings: Option<Settings>,
    /// The values before this desktop's write, put back if the Host refuses it.
    before_write: Option<Settings>,
    /// The Janitor Defaults, whose Deep tier is what proactive thinking runs on.
    pub(crate) janitors: crate::janitor_defaults::JanitorDefaults,
    audit: audit::Audit,
}

impl Engine {
    /// The connected Host offers proactive thinking.
    pub fn proactive_offered(&self) -> bool {
        self.proactive.feature
    }

    /// `session`'s Host offers it.
    pub fn proactive_offered_for(&self, session: &str) -> bool {
        on_peer!(self.peer_ref(session), |engine, _local| engine.proactive_offered());
        self.proactive.feature
    }

    /// The connected Host's settings (the Host's defaults until it says).
    pub fn proactive_settings(&self) -> Settings {
        self.proactive.settings.clone().unwrap_or_default()
    }

    /// The settings of `session`'s Host.
    pub fn proactive_settings_for(&self, session: &str) -> Settings {
        on_peer!(self.peer_ref(session), |engine, _local| engine.proactive_settings());
        self.proactive_settings()
    }

    /// Writes one global setting to the connected Host (`PUT`, one key, or
    /// a provider with the model that goes with it); it shows at once, and
    /// a refusal puts the old values back and says so.
    pub fn set_proactive(&mut self, fields: &[(&str, Value)]) {
        if !self.proactive.feature || self.proactive.before_write.is_some() || fields.is_empty() {
            return;
        }
        let before = self.proactive_settings();
        let mut after = before.clone();
        let mut body = Map::new();
        for (key, value) in fields {
            after.apply(key, value);
            body.insert((*key).to_owned(), value.clone());
        }
        self.proactive.pending_read = None;
        self.proactive.before_write = Some(before);
        self.proactive.settings = Some(after);
        self.changes.push(Change::Preferences);
        self.api.put_json(WRITE_TAG, pro::PATH, Value::Object(body));
    }

    /// An agent's proactive fields, None when its Host lacks the feature
    /// or the roster does not hold it.
    pub fn agent_proactive(&self, session: &str) -> Option<AgentProactive> {
        if session.is_empty() || !self.proactive_offered_for(session) {
            return None;
        }
        self.roster().find(session).map(|agent| agent.proactive)
    }

    /// Whether `kind` runs for the agent: its own choice, else its Host's switch.
    pub fn proactive_effective(&self, session: &str, kind: Kind) -> bool {
        self.agent_proactive(session).is_some_and(|agent| {
            agent.eligible && kind.choice(&agent).effective(kind.global(&self.proactive_settings_for(session)))
        })
    }

    /// The agent's own choice for `kind`; shows at once, and the Host's
    /// answer (or the snapshot after a refusal) settles it.
    pub fn set_agent_proactive(&mut self, session: &str, kind: Kind, choice: Choice) {
        on_peer!(self.peer_mut(session), |engine, local| engine.set_agent_proactive(local, kind, choice));
        if !self.proactive.feature || session.is_empty() {
            return;
        }
        if !self.roster.find(session).is_some_and(|agent| agent.proactive.eligible) {
            return;
        }
        let mut fields = Object::new();
        fields.insert(kind.field().to_owned(), Value::from(choice.wire()));
        self.mutate_roster(|roster| roster.patch_row(session, &fields));
        self.api.post_json(&format!("{AGENT_TAG}{session}"), pro::AGENT_PATH, pro::agent_body(session, kind, choice), None);
    }

    /// `/server-info` answered: with the feature, its settings are read
    /// (again after every reconnect, for a change missed meanwhile).
    pub(crate) fn proactive_server_info(&mut self, info: &Object) {
        let feature = pro::offered_by(info);
        let audited = feature && clarp_core::proactive_audit::offered_by(info);
        if audited != self.proactive.audit.offered {
            self.proactive.audit.offered = audited;
            self.changes.push(Change::Preferences);
        }
        if feature != self.proactive.feature {
            self.proactive.feature = feature;
            if !feature {
                self.proactive.settings = None;
            }
            self.changes.push(Change::Preferences);
        }
        self.proactive.pending_read = None;
        if feature && self.proactive.before_write.is_none() {
            let tag = format!("{READ_PREFIX}{}", uuid::Uuid::new_v4());
            self.api.get(&tag, pro::PATH, &[]);
            self.proactive.pending_read = Some(tag);
        }
    }

    /// Endpoint replacement discards pending replies: an unanswered write
    /// must not block the new connection's read.
    pub(crate) fn reset_proactive_requests(&mut self) {
        self.proactive.audit.reset();
        self.proactive.pending_read = None;
        if let Some(previous) = self.proactive.before_write.take() {
            self.proactive.settings = Some(previous);
            self.changes.push(Change::Preferences);
        }
    }

    fn proactive_take(&mut self, settings: Settings) {
        if !self.proactive.feature || self.proactive.before_write.is_some() {
            return;
        }
        if self.proactive.settings.as_ref() != Some(&settings) {
            self.proactive.settings = Some(settings);
            self.changes.push(Change::Preferences);
        }
    }

    /// The settings changed on the Host (here or on another device).
    pub(crate) fn proactive_event(&mut self, kind: &str, event: &Object) {
        if kind == pro::EVENT
            && let Some(settings) = Settings::read(event)
        {
            self.proactive.pending_read = None;
            self.proactive_take(settings);
        }
    }

    pub(crate) fn proactive_json(&mut self, tag: &str, object: &Object) -> bool {
        if self.audit_reply(tag, Some(object)) {
            return true;
        }
        if let Some(session) = tag.strip_prefix(AGENT_TAG) {
            // The answer carries the agent's fields as the Host keeps them.
            let fields: Object = [pro::SECOND_THOUGHT, pro::LINGERING, pro::ELIGIBLE]
                .into_iter()
                .filter_map(|key| object.get(key).map(|value| (key.to_owned(), value.clone())))
                .collect();
            if !fields.is_empty() {
                self.mutate_roster(|roster| roster.patch_row(session, &fields));
            }
            return true;
        }
        if tag == WRITE_TAG {
            self.proactive.before_write = None;
        } else if tag.starts_with(READ_PREFIX) {
            if self.proactive.pending_read.as_deref() != Some(tag) {
                return true;
            }
            self.proactive.pending_read = None;
        } else {
            return false;
        }
        if let Some(settings) = Settings::read(object) {
            self.proactive_take(settings);
        }
        true
    }

    pub(crate) fn proactive_failure(&mut self, tag: &str, detail: &str, status: u16) -> bool {
        if self.audit_reply(tag, None) {
            return true;
        }
        if tag.starts_with(AGENT_TAG) {
            // The snapshot puts the Host's own value back on the row.
            self.request_snapshot();
            let reason = if status == 409 {
                // i18n: error banner: the computer refused a Second Thought or Lingering choice because this agent (a helper, a janitor, an archived agent, or one with a provider of its own) cannot use them
                tr!("This agent can’t use proactive thinking")
            } else {
                detail.to_owned()
            };
            // i18n: error banner: an agent's Second Thought or Lingering choice was not saved; {} is the reason
            self.set_error(&tr!("Could not save this agent’s choice: {}", reason));
            return true;
        }
        if tag.starts_with(READ_PREFIX) {
            if self.proactive.pending_read.as_deref() == Some(tag) {
                self.proactive.pending_read = None;
            }
            // Unread, the settings show the Host's defaults; the Host applies its own.
            return true;
        }
        if tag != WRITE_TAG {
            return false;
        }
        if let Some(before) = self.proactive.before_write.take() {
            self.proactive.settings = Some(before);
            self.changes.push(Change::Preferences);
        }
        // i18n: error banner: a Proactive thinking setting was not saved on the computer; {0} is the section's name, {1} the computer's reason
        self.set_error(&tr!("{0} not saved: {1}", pro::section_title(), detail));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    pub(super) fn engine() -> Engine {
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

    pub(super) fn obj(value: Value) -> Object {
        value.as_object().cloned().unwrap()
    }

    fn offered(engine: &mut Engine) -> String {
        engine.proactive_server_info(&obj(json!({"capabilities": {"features": [pro::FEATURE]}})));
        engine.proactive.pending_read.clone().unwrap()
    }

    fn with_agents(engine: &mut Engine) {
        engine.roster.apply_snapshot(&obj(json!({"agents": [
            {"session": "rachel", "agent_id": "a1", "second_thought": "default", "lingering": "off", "proactive_eligible": true},
            {"session": "helper", "agent_id": "h1", "second_thought": "default", "lingering": "default", "proactive_eligible": false},
        ]})));
    }

    #[test]
    fn an_agents_choice_shows_at_once_and_the_hosts_answer_settles_it() {
        let mut engine = engine();
        with_agents(&mut engine);
        assert_eq!(engine.agent_proactive("rachel"), None, "no controls before the Host offers the feature");
        let read = offered(&mut engine);
        engine.handle_json(&read, &obj(json!({"second_thought_enabled": true, "lingering_enabled": true})));
        let rachel = engine.agent_proactive("rachel").unwrap();
        assert_eq!((rachel.second_thought, rachel.lingering, rachel.eligible), (Choice::Default, Choice::Off, true));
        assert!(engine.proactive_effective("rachel", Kind::SecondThought), "default follows the global switch");
        assert!(!engine.proactive_effective("rachel", Kind::Lingering), "off wins over the global switch");
        assert!(!engine.proactive_effective("helper", Kind::SecondThought), "an ineligible agent never runs it");

        engine.set_agent_proactive("rachel", Kind::SecondThought, Choice::Off);
        assert_eq!(engine.agent_proactive("rachel").unwrap().second_thought, Choice::Off, "shown at once");
        engine.handle_json(&format!("{AGENT_TAG}rachel"), &obj(json!({"ok": true, "session": "rachel",
            "second_thought": "on", "lingering": "off", "proactive_eligible": true})));
        assert_eq!(engine.agent_proactive("rachel").unwrap().second_thought, Choice::On, "the Host's answer is the truth");

        engine.set_agent_proactive("helper", Kind::Lingering, Choice::On);
        assert_eq!(engine.agent_proactive("helper").unwrap().lingering, Choice::Default, "an ineligible agent is not written");
        assert!(engine.proactive_failure(&format!("{AGENT_TAG}rachel"), "not_eligible", 409));
        assert!(engine.error().contains("can’t use proactive thinking"), "{}", engine.error());
    }

    #[test]
    fn nothing_is_read_or_written_without_the_feature() {
        let mut engine = engine();
        engine.proactive_server_info(&obj(json!({"capabilities": {"features": []}})));
        assert!(!engine.proactive_offered());
        assert!(engine.proactive.pending_read.is_none());
        engine.set_proactive(&[("lingering_enabled", json!(true))]);
        assert!(!engine.proactive_settings().lingering_enabled);
    }

    #[test]
    fn a_slow_read_cannot_undo_a_write_or_a_later_event() {
        let mut engine = engine();
        let old = json!({"second_thought_enabled": false, "lingering_enabled": false, "daily_budget": 4});
        let new = json!({"second_thought_enabled": true, "lingering_enabled": false, "daily_budget": 4});
        for write in [true, false] {
            let read = offered(&mut engine);
            if write {
                engine.set_proactive(&[("second_thought_enabled", json!(true))]);
                assert!(engine.proactive_settings().second_thought_enabled, "shown at once");
                engine.handle_json(WRITE_TAG, &obj(new.clone()));
            } else {
                let mut event = obj(new.clone());
                event.insert("type".into(), json!(pro::EVENT));
                engine.proactive_event(pro::EVENT, &event);
            }
            engine.handle_json(&read, &obj(old.clone()));
            assert!(engine.proactive_settings().second_thought_enabled);
            engine.proactive_event(pro::EVENT, &obj(old.clone()));
            assert!(!engine.proactive_settings().second_thought_enabled);
        }
    }

    #[test]
    fn a_refused_write_puts_the_old_value_back_and_says_so() {
        let mut engine = engine();
        let read = offered(&mut engine);
        engine.handle_json(&read, &obj(json!({"second_thought_enabled": false, "lingering_enabled": false, "daily_budget": 4})));
        engine.set_proactive(&[("daily_budget", json!(60))]);
        assert_eq!(engine.proactive_settings().daily_budget, 60);
        assert!(engine.proactive_failure(WRITE_TAG, "daily_budget must be 0-50", 400));
        assert_eq!(engine.proactive_settings().daily_budget, 4);
        assert!(engine.error().contains("daily_budget must be 0-50"), "{}", engine.error());
    }

    #[test]
    fn reconnect_accepts_fresh_settings_after_an_unanswered_write() {
        let mut engine = engine();
        offered(&mut engine);
        engine.set_proactive(&[("lingering_enabled", json!(true))]);
        engine.reset_for_reconnect();
        let read = offered(&mut engine);
        engine.handle_json(&read, &obj(json!({"second_thought_enabled": false, "lingering_enabled": false, "model": "claude-opus-5-6"})));
        assert_eq!(engine.proactive_settings().model, "claude-opus-5-6");
        assert!(!engine.proactive_settings().lingering_enabled);
    }
}
