//! Owner module catalogue and janitor settings (Host contract 257).

use std::collections::BTreeSet;
use std::time::Duration;

use clarp_core::endpoint::percent_encode_segment;
use reqwest::Method;
use serde::{Deserialize, Serialize};

use crate::api::{ApiClient, Body, JsonMode};

pub const CAPABILITY: &str = "first_class_modules";

#[derive(Debug, Deserialize)]
pub struct ModuleCatalogue {
    pub modules: Vec<ModuleManifest>,
}

#[derive(Debug, Deserialize)]
pub struct ModuleManifest {
    pub id: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub enabled: bool,
    pub desired_enabled: bool,
    pub default_enabled: bool,
    pub restart_required: bool,
    pub policy_available: bool,
    pub ui_surfaces: Vec<UiSurface>,
    pub org_policy: ModulePolicy,
    pub janitors: Vec<Janitor>,
    pub instructions: Instructions,
}

#[derive(Debug, Deserialize)]
pub struct UiSurface {
    pub location: String,
    pub title: String,
    pub description: String,
}

#[derive(Debug, Deserialize)]
pub struct Instructions {
    pub tokenizer: String,
    pub files: Vec<InstructionFile>,
    pub file_content_tokens: Option<u64>,
    pub tokens_per_turn_when_loaded: Option<u64>,
    pub tokens_per_turn: u64,
    pub delivery: String,
}

#[derive(Debug, Deserialize)]
pub struct InstructionFile {
    pub path: String,
    pub tokens: Option<u64>,
    pub delivery: String,
}

#[derive(Debug, Deserialize)]
pub struct ModulePolicy {
    pub management: Management,
    pub org_name: Option<String>,
    pub group_name: Option<String>,
    pub reason: Option<String>,
    pub locked_fields: BTreeSet<String>,
    pub allowed_tiers: Option<BTreeSet<Tier>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Management {
    UserManaged,
    OrgDefault,
    OrgRequired,
    OrgBlocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    Local,
    Eu,
    Global,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Hook {
    OnUserMessage,
    OnTurnFinished,
    OnMessageOrTurnSettled,
    Interval,
    IdleCheck,
    Manual,
}

/// Which of the computer's two janitor defaults a janitor uses where it has no choice of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DefaultTier {
    Fast,
    Deep,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct JanitorConfig {
    pub hook: Hook,
    pub debounce_seconds: u64,
    pub interval_seconds: u64,
    pub idle_threshold_seconds: u64,
    pub model: String,
    pub tier: Tier,
    pub prompt: String,
    pub enabled: bool,
    /// Absent from a janitor that cannot choose it, and where it is empty.
    #[serde(default)]
    pub effort: String,
    #[serde(default)]
    pub default_tier: Option<DefaultTier>,
}

#[derive(Debug, Default, Serialize)]
pub struct JanitorPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hook: Option<Hook>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub debounce_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interval_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_threshold_seconds: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_tier: Option<DefaultTier>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tier: Option<Tier>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct Janitor {
    pub id: String,
    pub name: String,
    pub description: String,
    pub hook: JanitorHook,
    pub execution_mode: ExecutionMode,
    pub backend: Option<String>,
    pub editable_fields: Option<BTreeSet<String>>,
    pub customized: bool,
    pub default_config: JanitorConfig,
    pub current_config: JanitorConfig,
    pub token_budget: TokenBudget,
    pub run_log: Vec<JanitorRun>,
}

impl Janitor {
    pub fn edits(&self, field: &str) -> bool {
        self.editable_fields.as_ref().is_none_or(|fields| fields.contains(field))
    }
}

#[derive(Debug, Deserialize)]
pub struct JanitorHook {
    pub kind: Hook,
    pub description: String,
    pub scope: String,
    pub debounce_seconds: u64,
    pub interval_seconds: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionMode {
    Rust,
    OrgGateway,
    PersonalSubscriptionOrExplicitProvider,
}

#[derive(Debug, Deserialize)]
pub struct TokenBudget {
    pub estimated_tokens_per_call: u64,
    pub estimated_tokens_per_active_agent_day: u64,
    pub observed_runs: u64,
    pub observed_skipped_zero_token: u64,
    pub observed_avg_tokens: Option<f64>,
    pub observed_tokens_24h: u64,
}

#[derive(Debug, Deserialize)]
pub struct JanitorRun {
    pub timestamp_ms: i64,
    pub outcome: String,
    pub tokens_used: Option<u64>,
    pub latency_ms: u64,
    pub reason: Option<String>,
}

const TIMEOUT: Duration = Duration::from_secs(15);

fn module_path(module: &str) -> String {
    format!("/modules/{}", percent_encode_segment(module))
}

fn janitor_path(module: &str, janitor: &str) -> String {
    format!(
        "{}/janitors/{}",
        module_path(module),
        percent_encode_segment(janitor)
    )
}

impl ApiClient {
    pub fn list_modules(&self, tag: &str) {
        self.get_fresh_with_timeout(tag, "/modules", TIMEOUT);
    }

    pub fn read_module(&self, tag: &str, module: &str) {
        self.get_fresh_with_timeout(tag, &module_path(module), TIMEOUT);
    }

    pub fn set_module_installed(&self, tag: &str, module: &str, enabled: bool) {
        let action = if enabled { "enable" } else { "disable" };
        let path = format!("{}/{action}", module_path(module));
        self.send_json(
            tag,
            Method::POST,
            &path,
            &[],
            Body::None,
            Some(TIMEOUT),
            JsonMode::Normal,
        );
    }

    pub fn patch_module_janitor(
        &self,
        tag: &str,
        module: &str,
        janitor: &str,
        patch: serde_json::Value,
    ) {
        let path = janitor_path(module, janitor);
        self.send_json(
            tag,
            Method::PATCH,
            &path,
            &[],
            Body::Json(patch),
            Some(TIMEOUT),
            JsonMode::Normal,
        );
    }

    pub fn reset_module_janitor(&self, tag: &str, module: &str, janitor: &str) {
        let path = format!("{}/reset", janitor_path(module, janitor));
        self.send_json(
            tag,
            Method::POST,
            &path,
            &[],
            Body::None,
            Some(TIMEOUT),
            JsonMode::Normal,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_patch_is_sparse_and_paths_encode_each_id() {
        let patch = JanitorPatch {
            enabled: Some(false),
            tier: Some(Tier::Eu),
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_value(patch).unwrap(),
            serde_json::json!({"enabled":false, "tier":"eu"})
        );
        assert_eq!(janitor_path("a/b", "c?"), "/modules/a%2Fb/janitors/c%3F");
    }
}
