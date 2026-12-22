//! A dashboard template and the live data for one native artifact.
//!
//! Bind once, on the Host. Clients see the same JSON types, never evaluate expressions,
//! and never need to fetch a mutable registry entry to display an older instance.
mod bind;
mod diagnostics;
mod identifiers;
mod layout;
mod portable;
pub use diagnostics::{Diagnostic, compile_check, validate_spec_diagnostics};
pub use identifiers::*;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub const SCHEMA: &str = "pod_ui_v1";
pub const SCHEMA_V2: &str = "pod_ui_v2";
pub const KIND: &str = "native_ui";

pub fn is_supported_schema(schema: &str) -> bool {
    matches!(schema, SCHEMA | SCHEMA_V2)
}
pub const MAX_INSTANCE_BYTES: usize = 1024 * 1024;
/// The Org returns complete templates in pages small enough for a Host to
/// validate before it follows the next cursor.
pub const CATALOG_PAGE_BYTES: usize = 4 * 1024 * 1024;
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
        let mut def: Self = serde_json::from_value(raw)
            .map_err(|e| format!("invalid native UI definition: {e}"))?;
        for spec in std::iter::once(&mut def.spec).chain(&mut def.desktop_layout) {
            layout::normalize(spec)?;
        }
        def.validate()?;
        Ok(def)
    }

    pub fn validate(&self) -> Result<(), String> {
        if !is_supported_schema(&self.schema) {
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
            let mut result = bind::resolve(spec, &data, &mut budget)?;
            layout::normalize(&mut result)?;
            layout::validate(&result, false)?;
            Ok(result)
        };
        let spec = render(&self.spec)?;
        let desktop = self.desktop_layout.as_ref().map(render).transpose()?;
        let mut out = json!({
            "schema": self.schema, "revision":revision, "definition":self,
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

pub fn offers_action(payload: &Fields, name: &str, args: &Value) -> bool {
    // With a desktop-only override the base spec is visible on no client.
    // A single desktop layout is normalized into spec at registration.
    if payload.get("desktop_only") == Some(&Value::Bool(true)) {
        return payload
            .get("desktop_layout")
            .or_else(|| payload.get("spec"))
            .is_some_and(|layout| layout::offers_action(layout, name, args));
    }
    ["spec", "desktop_layout"]
        .iter()
        .filter_map(|k| payload.get(*k))
        .any(|layout| layout::offers_action(layout, name, args))
}
