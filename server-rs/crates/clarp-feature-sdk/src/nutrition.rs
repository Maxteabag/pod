//! Static package metadata available before a module is installed.

use clarp_protocol::module_policy::{DefaultTier, Hook, JanitorConfig, Tier};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct UiSurface {
    pub location: &'static str,
    pub title: &'static str,
    pub description: &'static str,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JanitorSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub scope: &'static str,
    pub hook: Hook,
    pub debounce_seconds: u64,
    pub interval_seconds: u64,
    pub idle_threshold_seconds: u64,
    pub prompt: &'static str,
    pub estimated_context_tokens: u64,
    pub estimated_calls_per_active_agent_day: u64,
    /// The settings that mean something to this janitor. Empty for one that has them all but
    /// `effort` and `default_tier`.
    pub editable_fields: &'static [&'static str],
    pub default_tier: Option<DefaultTier>,
}

impl JanitorSpec {
    pub fn edits(self, field: &str) -> bool {
        if self.editable_fields.is_empty() {
            !matches!(field, "effort" | "default_tier")
        } else {
            self.editable_fields.contains(&field)
        }
    }

    pub fn config(self) -> JanitorConfig {
        JanitorConfig {
            hook: self.hook,
            debounce_seconds: self.debounce_seconds,
            interval_seconds: self.interval_seconds,
            idle_threshold_seconds: self.idle_threshold_seconds,
            model: String::new(),
            tier: Tier::Global,
            prompt: self.prompt.to_owned(),
            enabled: true,
            effort: String::new(),
            default_tier: self.default_tier,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Package {
    pub ui_surfaces: &'static [UiSurface],
    /// Managed skill IDs linked for this module.
    pub instructions: &'static [&'static str],
    pub janitors: &'static [JanitorSpec],
}

impl Package {
    pub const EMPTY: Self = Self {
        ui_surfaces: &[],
        instructions: &[],
        janitors: &[],
    };
}

/// The owner-facing description. Static packages and verified files supply the
/// same shape. The origin is assigned by the Host and cannot come from a file.
#[derive(Serialize)]
pub struct FunctionManifest<T> {
    pub id: String,
    pub origin: FunctionOrigin,
    pub enabled: bool,
    pub janitors: Vec<T>,
    #[serde(flatten)]
    pub fields: std::collections::BTreeMap<String, T>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FunctionOrigin {
    Builtin,
    Plugin,
}
