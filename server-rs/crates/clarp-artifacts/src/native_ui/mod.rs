//! A dashboard template and the live data for one native artifact.
//!
//! Bind once, on the Host. Clients see the same JSON types, never evaluate expressions,
//! and never need to fetch a mutable registry entry to display an older instance.
mod bind;
mod layout;
mod preview;
pub use preview::preview;

use crate::custom_types::{
    MAX_SPEC_BYTES, RESERVED_BUILTIN_TYPE_IDS, is_valid_field_key, is_valid_slug,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub const SCHEMA: &str = "pod_ui_v1";
pub const KIND: &str = "native_ui";
pub const MAX_INSTANCE_BYTES: usize = 1024 * 1024;
pub type Fields = Map<String, Value>;

fn schema() -> String {
    SCHEMA.to_owned()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Definition {
    #[serde(default = "schema")]
    pub schema: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub type_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub spec: Value,
    #[serde(default, alias = "desktop", skip_serializing_if = "Option::is_none")]
    pub desktop_layout: Option<Value>,
    #[serde(default)]
    pub desktop_only: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub parameters: BTreeMap<String, Parameter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_command: Option<String>,
    #[serde(default)]
    pub refresh_interval_sec: u32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Parameter {
    String,
    Number,
    Boolean,
    Array,
    Object,
}

impl Parameter {
    fn accepts(self, v: &Value) -> bool {
        match self {
            Self::String => v.is_string(),
            Self::Number => v.is_number(),
            Self::Boolean => v.is_boolean(),
            Self::Array => v.is_array(),
            Self::Object => v.is_object(),
        }
    }
}

impl Definition {
    pub fn parse(mut raw: Value) -> Result<Self, String> {
        // A single desktop-only layout needs no second copy for mobile.
        if raw["desktop_only"] == true
            && raw.get("spec").is_none()
            && let Some(fields) = raw.as_object_mut()
            && let Some(layout) = fields
                .remove("desktop_layout")
                .or_else(|| fields.remove("desktop"))
        {
            fields.insert("spec".to_owned(), layout);
        }
        let def: Self = serde_json::from_value(raw)
            .map_err(|e| format!("invalid native UI definition: {e}"))?;
        def.validate()?;
        Ok(def)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.schema != SCHEMA {
            return Err("unsupported native UI schema".into());
        }
        if !self.type_id.is_empty()
            && (!is_valid_slug(&self.type_id)
                || RESERVED_BUILTIN_TYPE_IDS.contains(&self.type_id.as_str())
                || matches!(
                    self.type_id.as_str(),
                    "countdown" | "story" | "audio" | "video" | "question"
                )
                || self.name.trim().is_empty())
        {
            return Err("invalid or reserved type_id, or missing name".into());
        }
        if self.name.chars().count() > 120 || self.parameters.keys().any(|k| !is_valid_field_key(k))
        {
            return Err("invalid name or parameter key".into());
        }
        if serde_json::to_vec(self).map_err(|e| e.to_string())?.len() > MAX_SPEC_BYTES {
            return Err("native UI definition too large".into());
        }
        if matches!(self.refresh_interval_sec, 1..=4) {
            return Err("refresh_interval_sec must be zero or at least 5".into());
        }
        for hook in [&self.command, &self.action_command].into_iter().flatten() {
            if hook.trim().is_empty() || hook.contains('\0') || hook.len() > 16_384 {
                return Err("invalid native UI hook".into());
            }
        }
        for spec in std::iter::once(&self.spec).chain(&self.desktop_layout) {
            layout::validate(spec, true)?;
            bind::check(spec)?;
        }
        Ok(())
    }

    /// The copy sent off the Host contains no local programs or instance parameters.
    pub fn portable(&self) -> Self {
        Self {
            command: None,
            action_command: None,
            ..self.clone()
        }
    }

    /// A viewer may share only the exact local template it opened or saved.
    /// Locally executable bytes do not participate in this identity.
    pub fn portable_digest(&self) -> String {
        let mut value = json!(self.portable());
        // Hosts and Org may serialize maps in different orders. Keep array
        // order significant while using a deterministic object ordering.
        value.sort_all_objects();
        format!("{:x}", Sha256::digest(value.to_string().as_bytes()))
    }

    pub fn instance(&self, data: Fields, revision: u64) -> Result<Fields, String> {
        self.instance_from(data, revision, "local")
    }

    pub fn instance_from(
        &self,
        data: Fields,
        revision: u64,
        source: &str,
    ) -> Result<Fields, String> {
        self.validate()?;
        if !(1..=9_007_199_254_740_991).contains(&revision) {
            return Err("invalid native UI revision".into());
        }
        for (key, kind) in &self.parameters {
            if !data.get(key).is_some_and(|v| kind.accepts(v)) {
                return Err(format!("missing or invalid parameter {key}"));
            }
        }
        let mut budget = MAX_INSTANCE_BYTES;
        let mut render = |spec: &Value| -> Result<Value, String> {
            let result = bind::resolve(spec, &data, &mut budget)?;
            layout::validate(&result, false)?;
            Ok(result)
        };
        let spec = render(&self.spec)?;
        let desktop = self.desktop_layout.as_ref().map(render).transpose()?;
        let mut out = json!({
            "schema": SCHEMA, "revision":revision, "definition":self,
            "spec":spec,"data":data,"desktop_only":self.desktop_only,
            "has_command":self.command.is_some(),"has_action_command":self.action_command.is_some(),
            "refresh_interval_sec":self.refresh_interval_sec,
            "fleeting":self.type_id.is_empty()
        });
        if let Some(layout) = desktop {
            out["desktop_layout"] = layout;
        }
        if !self.type_id.is_empty() {
            out["type_id"] = json!(self.type_id);
            out["source"] = json!(source);
            if source == "local" {
                out["portable_digest"] = json!(self.portable_digest());
            }
        }
        if out.to_string().len() > MAX_INSTANCE_BYTES {
            return Err("native UI instance too large".into());
        }
        match out {
            Value::Object(out) => Ok(out),
            _ => Err("invalid native UI instance".into()),
        }
    }
}

pub fn definition(payload: &Fields) -> Result<Definition, String> {
    Definition::parse(
        payload
            .get("definition")
            .cloned()
            .ok_or("missing native UI definition")?,
    )
}

/// Rebuild the public snapshot from the template on import. Nothing received from a
/// different Host may install a local generator or an action program.
pub fn imported(payload: &Fields) -> Result<Fields, String> {
    let def = definition(payload)?.portable();
    let revision = payload
        .get("revision")
        .and_then(Value::as_u64)
        .ok_or("missing revision")?;
    let data = payload
        .get("data")
        .and_then(Value::as_object)
        .ok_or("missing data")?;
    def.instance_from(data.clone(), revision, "import")
}

pub fn redact(payload: &mut Value) {
    if let Some(def) = payload.get_mut("definition").and_then(Value::as_object_mut) {
        def.remove("command");
        def.remove("action_command");
    }
}

/// Called on the owning actor, after any earlier writes. A stale generator cannot
/// overwrite a newer reading, even when the two requests started in the same millisecond.
pub fn updated(current: &Fields, change: &Value) -> Result<Fields, String> {
    let revision = current
        .get("revision")
        .and_then(Value::as_u64)
        .ok_or("missing revision")?;
    if change
        .get("expected_revision")
        .is_some_and(|v| v.as_u64() != Some(revision))
    {
        return Err("native UI revision conflict".into());
    }
    let keys = change.as_object().ok_or("expected native UI update")?;
    if keys.is_empty()
        || keys.keys().any(|k| {
            !matches!(
                k.as_str(),
                "data"
                    | "data_patch"
                    | "spec"
                    | "desktop_layout"
                    | "expected_revision"
                    | "title"
                    | "summary"
                    | "status"
            )
        })
        || keys.len() == usize::from(keys.contains_key("expected_revision"))
    {
        return Err("expected data, data_patch, layout or artifact metadata".into());
    }
    let mut def = definition(current)?;
    if change.get("spec").is_some() || change.get("desktop_layout").is_some() {
        if !def.type_id.is_empty() {
            return Err("typed instances accept data updates only".into());
        }
        if let Some(spec) = change.get("spec") {
            def.spec = spec.clone();
        }
        if let Some(layout) = change.get("desktop_layout") {
            def.desktop_layout = (!layout.is_null()).then(|| layout.clone());
        }
    }
    let mut data = current
        .get("data")
        .and_then(Value::as_object)
        .cloned()
        .ok_or("missing data")?;
    match (change.get("data"), change.get("data_patch")) {
        (Some(Value::Object(v)), None) => data = v.clone(),
        (None, Some(Value::Object(v))) => data.extend(v.clone()),
        (None, None) => {}
        _ => return Err("supply one object as data or data_patch".into()),
    }
    let source = current
        .get("source")
        .and_then(Value::as_str)
        .unwrap_or("local");
    def.instance_from(
        data,
        revision.checked_add(1).ok_or("revision overflow")?,
        source,
    )
}

pub fn offers_action(payload: &Fields, name: &str, args: &Value) -> bool {
    ["spec", "desktop_layout"]
        .iter()
        .filter_map(|k| payload.get(*k))
        .any(|layout| layout::offers_action(layout, name, args))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
