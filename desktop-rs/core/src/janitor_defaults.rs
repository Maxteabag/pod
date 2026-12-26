//! The Host's two Janitor Defaults (Host contract 312, feature
//! `janitor_default_tiers`; `GET`/`PATCH /janitors/defaults`): what a janitor
//! runs on unless it was given a model of its own. Fast is for the janitors
//! somebody waits for, Deep for those whose judgment matters more. Deep is one
//! value with the provider and model of proactive thinking.

use serde_json::{Map, Value, json};

use crate::json::Object;

/// The Host's feature name in `/server-info` (`capabilities.features`).
pub const FEATURE: &str = "janitor_default_tiers";
/// `GET` answers both tiers; `PATCH` takes any fields of either.
pub const PATH: &str = "/janitors/defaults";
/// The `agent-roster` kind every client is sent after a janitor changed.
pub const ROSTER_KIND: &str = "janitor-changed";

/// Whether a `/server-info` answer offers the two tiers.
pub fn offered_by(info: &Object) -> bool {
    info.get("capabilities")
        .and_then(|c| c.get("features"))
        .and_then(Value::as_array)
        .is_some_and(|features| features.iter().any(|f| f.as_str() == Some(FEATURE)))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Fast,
    Deep,
}

impl Tier {
    pub fn wire(self) -> &'static str {
        match self {
            Tier::Fast => "fast",
            Tier::Deep => "deep",
        }
    }
}

/// One field of a tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Backend,
    Model,
    Effort,
}

impl Field {
    pub fn wire(self) -> &'static str {
        match self {
            Field::Backend => "backend",
            Field::Model => "model",
            Field::Effort => "effort",
        }
    }
}

/// What a tier is set to; an empty field is left to the Host or the tool.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Runtime {
    pub backend: String,
    pub model: String,
    pub effort: String,
}

impl Runtime {
    fn read(value: Option<&Value>) -> Option<Runtime> {
        let object = value?.as_object()?;
        let text = |field: Field| object.get(field.wire()).and_then(Value::as_str).unwrap_or_default().to_owned();
        Some(Runtime { backend: text(Field::Backend), model: text(Field::Model), effort: text(Field::Effort) })
    }

    pub fn get(&self, field: Field) -> &str {
        match field {
            Field::Backend => &self.backend,
            Field::Model => &self.model,
            Field::Effort => &self.effort,
        }
    }

    /// Sets a field as the Host will: a model and an effort are a tool's own
    /// words, and go when the tool does.
    fn set(&mut self, field: Field, value: &str) {
        match field {
            Field::Backend if self.backend != value => *self = Runtime { backend: value.to_owned(), ..Runtime::default() },
            Field::Backend => {}
            Field::Model => self.model = value.to_owned(),
            Field::Effort => self.effort = value.to_owned(),
        }
    }
}

/// Both tiers, and the tools the Deep one can run on.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Defaults {
    pub fast: Runtime,
    pub deep: Runtime,
    pub deep_backends: Vec<String>,
}

impl Defaults {
    /// A `GET` or `PATCH` answer; None when it holds no tiers.
    pub fn read(object: &Object) -> Option<Defaults> {
        let backends = object.get("deep_backends").and_then(Value::as_array);
        Some(Defaults {
            fast: Runtime::read(object.get("fast"))?,
            deep: Runtime::read(object.get("deep"))?,
            deep_backends: backends.into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect(),
        })
    }

    pub fn tier(&self, tier: Tier) -> &Runtime {
        match tier {
            Tier::Fast => &self.fast,
            Tier::Deep => &self.deep,
        }
    }

    pub fn set(&mut self, tier: Tier, field: Field, value: &str) {
        match tier {
            Tier::Fast => self.fast.set(field, value),
            Tier::Deep => self.deep.set(field, value),
        }
    }
}

/// The `PATCH` body for one field of one tier.
pub fn body(tier: Tier, field: Field, value: &str) -> Value {
    let mut out = Map::new();
    out.insert(tier.wire().to_owned(), json!({ field.wire(): value }));
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(value: Value) -> Object {
        value.as_object().cloned().unwrap()
    }

    #[test]
    fn both_tiers_are_read_and_an_older_hosts_answer_is_not_two_tiers() {
        let read = Defaults::read(&object(json!({
            "backend": "agy-acp", "model": "gemini-helium-medium", "effort": "",
            "fast": {"backend": "agy-acp", "model": "gemini-helium-medium", "effort": ""},
            "deep": {"backend": "claude", "model": "claude-opus-5-6", "effort": "high"},
            "deep_backends": ["claude", "codex", "agy-acp"]})))
        .unwrap();
        assert_eq!(read.tier(Tier::Fast).model, "gemini-helium-medium");
        assert_eq!(read.tier(Tier::Deep).get(Field::Effort), "high");
        assert_eq!(read.deep_backends, ["claude", "codex", "agy-acp"]);
        assert_eq!(Defaults::read(&object(json!({"backend": "claude", "model": "", "effort": ""}))), None);
    }

    #[test]
    fn another_tool_takes_the_old_ones_model_and_effort_with_it() {
        let mut now = Defaults { deep: Runtime { backend: "claude".into(), model: "claude-opus-5-6".into(), effort: "high".into() }, ..Defaults::default() };
        now.set(Tier::Deep, Field::Backend, "claude");
        assert_eq!(now.deep.model, "claude-opus-5-6");
        now.set(Tier::Deep, Field::Backend, "codex");
        assert_eq!(now.deep, Runtime { backend: "codex".into(), ..Runtime::default() });
        assert_eq!(now.fast, Runtime::default());
        assert_eq!(body(Tier::Deep, Field::Model, "m"), json!({"deep": {"model": "m"}}));
    }
}
