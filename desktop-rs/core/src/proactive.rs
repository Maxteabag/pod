//! Proactive thinking (Host contract 304, feature `proactive_thinking`): two
//! opt-in background behaviours the Host runs with a frontier model, both off
//! until the user turns them on. Second Thought re-reads a finished exchange
//! and speaks up in that chat only for a new verified fact, a real mistake or
//! a clearly better option. Lingering is one background mind that follows the
//! chats it may read and rarely taps the user on the shoulder. Both keep
//! quiet hours and a fleet-wide daily limit of taps.
//!
//! The Host keeps the global settings (`GET`/`PUT /proactive-settings`, the
//! `proactive-settings-updated` event) and each agent's own choice (`default`,
//! `on` or `off` on every agent row, `POST /agent-proactive`, an
//! `agent-roster` event of kind `proactive`). Only a Host that lists
//! `FEATURE` in `/server-info` is read or written. Every name and word lives
//! here.

use serde_json::{Map, Value};

use crate::json::Object;
use crate::tr;

// i18n-screen: proactive thinking

/// The Host's feature name in `/server-info` (`capabilities.features`).
pub const FEATURE: &str = "proactive_thinking";
/// `GET` answers the whole settings object; `PUT` with any of its fields changes them.
pub const PATH: &str = "/proactive-settings";
/// The event every client is sent after a change, with the whole object.
pub const EVENT: &str = "proactive-settings-updated";
/// `POST {session, second_thought?, lingering?}`: one agent's own choice.
pub const AGENT_PATH: &str = "/agent-proactive";
/// The `agent-roster` kind that carries an agent's changed choice in `fields`.
pub const ROSTER_KIND: &str = "proactive";
/// The agent row fields, in the snapshot and in that event.
pub const SECOND_THOUGHT: &str = "second_thought";
pub const LINGERING: &str = "lingering";
pub const ELIGIBLE: &str = "proactive_eligible";
/// The providers the Host accepts for its model.
pub const PROVIDERS: [&str; 3] = ["claude", "codex", "agy-acp"];
/// The Host's limits on a daily limit of taps and on an hour.
pub const BUDGET_MAX: i64 = 50;
pub const HOUR_MAX: i64 = 23;

/// Whether a `/server-info` answer offers proactive thinking.
pub fn offered_by(info: &Object) -> bool {
    info.get("capabilities")
        .and_then(|c| c.get("features"))
        .and_then(Value::as_array)
        .is_some_and(|features| features.iter().any(|f| f.as_str() == Some(FEATURE)))
}

/// The Host's global settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub second_thought_enabled: bool,
    pub lingering_enabled: bool,
    pub provider: String,
    pub model: String,
    pub quiet_hours_start: i64,
    pub quiet_hours_end: i64,
    pub daily_budget: i64,
    pub taps_today: i64,
}

impl Default for Settings {
    /// The Host's own defaults, shown until it has answered.
    fn default() -> Self {
        Settings {
            second_thought_enabled: false,
            lingering_enabled: false,
            provider: "claude".into(),
            model: String::new(),
            quiet_hours_start: 22,
            quiet_hours_end: 8,
            daily_budget: 4,
            taps_today: 0,
        }
    }
}

impl Settings {
    /// The settings in a `GET`/`PUT` answer or the event; None when it
    /// carries neither switch (not a settings object).
    pub fn read(object: &Object) -> Option<Settings> {
        let flag = |key: &str| object.get(key).and_then(Value::as_bool);
        let (second, lingering) = (flag("second_thought_enabled"), flag("lingering_enabled"));
        if second.is_none() && lingering.is_none() {
            return None;
        }
        let base = Settings::default();
        let text = |key: &str, or: String| object.get(key).and_then(Value::as_str).map_or(or, str::to_owned);
        let number = |key: &str, or: i64| object.get(key).and_then(Value::as_i64).unwrap_or(or);
        Some(Settings {
            second_thought_enabled: second.unwrap_or(false),
            lingering_enabled: lingering.unwrap_or(false),
            provider: text("provider", base.provider),
            model: text("model", base.model),
            quiet_hours_start: number("quiet_hours_start", base.quiet_hours_start),
            quiet_hours_end: number("quiet_hours_end", base.quiet_hours_end),
            daily_budget: number("daily_budget", base.daily_budget),
            taps_today: number("taps_today", base.taps_today),
        })
    }

    /// Applies one field of a `PUT` body to these settings, as the Host
    /// will (shown at once while the Host answers).
    pub fn apply(&mut self, key: &str, value: &Value) {
        match (key, value) {
            ("second_thought_enabled", Value::Bool(on)) => self.second_thought_enabled = *on,
            ("lingering_enabled", Value::Bool(on)) => self.lingering_enabled = *on,
            ("provider", Value::String(text)) => self.provider = text.clone(),
            ("model", Value::String(text)) => self.model = text.clone(),
            ("quiet_hours_start", number) => self.quiet_hours_start = number.as_i64().unwrap_or(self.quiet_hours_start),
            ("quiet_hours_end", number) => self.quiet_hours_end = number.as_i64().unwrap_or(self.quiet_hours_end),
            ("daily_budget", number) => self.daily_budget = number.as_i64().unwrap_or(self.daily_budget),
            _ => {}
        }
    }

    /// The same start and end hour means no quiet hours.
    pub fn has_quiet_hours(&self) -> bool {
        self.quiet_hours_start != self.quiet_hours_end
    }
}

/// One agent's own choice for one behaviour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Choice {
    /// Follows the global switch.
    #[default]
    Default,
    On,
    Off,
}

impl Choice {
    pub const ALL: [Choice; 3] = [Choice::Default, Choice::On, Choice::Off];

    pub fn wire(self) -> &'static str {
        match self {
            Choice::Default => "default",
            Choice::On => "on",
            Choice::Off => "off",
        }
    }

    pub fn from_wire(value: &str) -> Option<Choice> {
        Choice::ALL.into_iter().find(|c| c.wire() == value.trim())
    }

    /// Whether the behaviour runs for the agent, given the global switch.
    pub fn effective(self, global: bool) -> bool {
        match self {
            Choice::Default => global,
            Choice::On => true,
            Choice::Off => false,
        }
    }

    pub fn index(self) -> usize {
        Choice::ALL.iter().position(|c| *c == self).unwrap_or(0)
    }

    pub fn label(self) -> String {
        match self {
            // i18n: Agent profile, Second Thought and Lingering drop-downs, choice: this agent does what the global setting says
            Choice::Default => tr!("Follow global setting"),
            // i18n: Agent profile, Second Thought and Lingering drop-downs, choice: on for this agent (adjective, not a verb)
            Choice::On => tr!("On"),
            // i18n: Agent profile, Second Thought and Lingering drop-downs, choice: off for this agent (adjective, not a verb)
            Choice::Off => tr!("Off"),
        }
    }
}

/// An agent row's proactive fields; a Host without the feature sends none
/// and the agent reads as not eligible.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AgentProactive {
    pub second_thought: Choice,
    pub lingering: Choice,
    /// False for helpers, janitors, archived agents and agents bound to a
    /// provider of their own: they show no controls.
    pub eligible: bool,
}

impl AgentProactive {
    /// The fields of an agent row (snapshot, row read or `POST` answer).
    pub fn read(object: &Object) -> AgentProactive {
        let mut out = AgentProactive::default();
        out.patch(object);
        out
    }

    /// Applies the fields an event or answer carries; others stay.
    pub fn patch(&mut self, fields: &Object) {
        for (key, value) in fields {
            self.patch_field(key, value);
        }
    }

    /// One field; true when it was one of these.
    pub fn patch_field(&mut self, key: &str, value: &Value) -> bool {
        let choice = || value.as_str().and_then(Choice::from_wire).unwrap_or_default();
        match key {
            SECOND_THOUGHT => self.second_thought = choice(),
            LINGERING => self.lingering = choice(),
            ELIGIBLE => self.eligible = value.as_bool().unwrap_or(false),
            _ => return false,
        }
        true
    }
}

/// The two behaviours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    SecondThought,
    Lingering,
}

impl Kind {
    /// The agent row field and `POST /agent-proactive` key.
    pub fn field(self) -> &'static str {
        match self {
            Kind::SecondThought => SECOND_THOUGHT,
            Kind::Lingering => LINGERING,
        }
    }

    /// The global switch's field in the settings.
    pub fn setting(self) -> &'static str {
        match self {
            Kind::SecondThought => "second_thought_enabled",
            Kind::Lingering => "lingering_enabled",
        }
    }

    pub fn global(self, settings: &Settings) -> bool {
        match self {
            Kind::SecondThought => settings.second_thought_enabled,
            Kind::Lingering => settings.lingering_enabled,
        }
    }

    pub fn choice(self, agent: &AgentProactive) -> Choice {
        match self {
            Kind::SecondThought => agent.second_thought,
            Kind::Lingering => agent.lingering,
        }
    }

    /// The behaviour's name (Settings switch, profile row).
    pub fn title(self) -> String {
        match self {
            // i18n: Settings > Proactive thinking and agent profile, name of the feature where a model re-reads a finished exchange and speaks up only when it matters (product-style name, noun; nb "Ettertanke")
            Kind::SecondThought => tr!("Second Thought"),
            // i18n: Settings > Proactive thinking and agent profile, name of the feature where one background mind follows the chats and rarely taps the user on the shoulder (noun; nb "Bakgrunnstanker")
            Kind::Lingering => tr!("Lingering"),
        }
    }

    /// The line under the global switch.
    pub fn about(self) -> String {
        match self {
            // i18n: Settings > Proactive thinking, the line under the Second Thought switch saying what it does
            Kind::SecondThought => tr!("After you talk with an agent, a frontier model double-checks the answer and speaks up only when it finds something that changes what you’d do. Silent by default; respects quiet hours."),
            // i18n: Settings > Proactive thinking, the line under the Lingering switch saying what it does
            Kind::Lingering => tr!("One background mind follows your chats and rarely taps you on the shoulder with something worth knowing. Silent by default; respects quiet hours."),
        }
    }
}

/// The settings section's title.
pub fn section_title() -> String {
    // i18n: Settings page, section heading (noun phrase): background models that may speak up in chats on their own (Second Thought, Lingering)
    tr!("Proactive thinking")
}

/// The line on the agent profile under the two rows.
pub fn agent_about() -> String {
    // i18n: Agent profile, the line under the Second Thought and Lingering drop-downs
    tr!("Follows the global setting unless you choose On or Off for this agent.")
}

/// The note on the model row.
pub fn model_note() -> String {
    // i18n: Settings > Proactive thinking, the line under the Model row: why the model must be a large one
    tr!("Use a frontier model. Small models gave wrong or harmful nudges in testing.")
}

/// An hour as the settings show it ("22:00").
pub fn hour_text(hour: i64) -> String {
    format!("{:02}:00", hour.clamp(0, HOUR_MAX))
}

/// A provider's name as the settings show it (product names, not translated).
pub fn provider_label(provider: &str) -> String {
    match provider {
        "claude" => "Claude".into(),
        "codex" => "Codex".into(),
        other => crate::catalog::antigravity_label(other).map_or_else(|| other.to_owned(), str::to_owned),
    }
}

/// The `POST /agent-proactive` body for one choice.
pub fn agent_body(session: &str, kind: Kind, choice: Choice) -> Value {
    let mut body = Map::new();
    body.insert("session".into(), Value::from(session));
    body.insert(kind.field().into(), Value::from(choice.wire()));
    Value::Object(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn object(value: Value) -> Object {
        value.as_object().cloned().unwrap()
    }

    #[test]
    fn the_settings_read_from_the_hosts_answer_and_event() {
        let answer = object(json!({"second_thought_enabled": true, "lingering_enabled": false, "provider": "codex",
            "model": "gpt-6", "quiet_hours_start": 23, "quiet_hours_end": 7, "daily_budget": 9, "taps_today": 2}));
        let read = Settings::read(&answer).unwrap();
        assert!(read.second_thought_enabled && !read.lingering_enabled);
        assert_eq!((read.provider.as_str(), read.model.as_str()), ("codex", "gpt-6"));
        assert_eq!((read.quiet_hours_start, read.quiet_hours_end, read.daily_budget, read.taps_today), (23, 7, 9, 2));
        let mut event = answer.clone();
        event.insert("type".into(), json!(EVENT));
        assert_eq!(Settings::read(&event), Some(read));
        assert_eq!(Settings::read(&object(json!({"error": "bad"}))), None, "a refusal is not settings");
        let partial = Settings::read(&object(json!({"lingering_enabled": true}))).unwrap();
        assert_eq!((partial.quiet_hours_start, partial.quiet_hours_end, partial.daily_budget), (22, 8, 4), "the Host's defaults fill the rest");
    }

    #[test]
    fn a_write_shows_at_once_and_equal_hours_mean_no_quiet_hours() {
        let mut settings = Settings::default();
        assert!(settings.has_quiet_hours());
        settings.apply("lingering_enabled", &json!(true));
        settings.apply("quiet_hours_end", &json!(22));
        settings.apply("model", &json!("claude-opus-5-6"));
        settings.apply("unknown", &json!(1));
        assert!(settings.lingering_enabled);
        assert_eq!(settings.model, "claude-opus-5-6");
        assert!(!settings.has_quiet_hours());
        assert_eq!(hour_text(8), "08:00");
        assert_eq!(hour_text(22), "22:00");
    }

    #[test]
    fn an_agents_choice_overrides_the_global_switch_only_when_set() {
        for global in [true, false] {
            assert_eq!(Choice::Default.effective(global), global);
            assert!(Choice::On.effective(global));
            assert!(!Choice::Off.effective(global));
        }
        for choice in Choice::ALL {
            assert_eq!(Choice::from_wire(choice.wire()), Some(choice));
            assert_eq!(Choice::ALL[choice.index()], choice);
        }
        assert_eq!(Choice::from_wire("maybe"), None);
    }

    #[test]
    fn an_agent_row_carries_its_choices_and_eligibility() {
        let row = object(json!({"session": "rachel", "second_thought": "on", "lingering": "default", "proactive_eligible": true}));
        let mut agent = AgentProactive::read(&row);
        assert_eq!(agent, AgentProactive { second_thought: Choice::On, lingering: Choice::Default, eligible: true });
        agent.patch(&object(json!({"lingering": "off"})));
        assert_eq!((agent.second_thought, agent.lingering), (Choice::On, Choice::Off), "a patch keeps what it does not carry");
        assert!(!AgentProactive::read(&object(json!({"session": "old"}))).eligible, "an older Host's row shows no controls");
        assert_eq!(Kind::Lingering.choice(&agent), Choice::Off);
        let settings = Settings { second_thought_enabled: false, ..Settings::default() };
        assert!(Kind::SecondThought.choice(&agent).effective(Kind::SecondThought.global(&settings)));
    }

    #[test]
    fn the_feature_gates_it_and_the_agent_body_names_one_key() {
        assert!(offered_by(&object(json!({"capabilities": {"features": ["chat_view", FEATURE]}}))));
        assert!(!offered_by(&object(json!({"capabilities": {"features": ["chat_view"]}}))));
        assert_eq!(agent_body("rachel", Kind::Lingering, Choice::Off), json!({"session": "rachel", "lingering": "off"}));
        assert_eq!(provider_label("agy-acp"), "Antigravity");
    }
}
