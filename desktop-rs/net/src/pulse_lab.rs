//! Pulse Lab API client and response types (`GET/PATCH /pulse-lab`, `POST /pulse-lab/{tier}/refresh`).

use std::time::Duration;

use clarp_core::endpoint::percent_encode_segment;
use clarp_core::json::Object;
use reqwest::Method;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiClient, Body, JsonMode};

pub const CAPABILITY: &str = "pulse_lab";
const TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct PulseLabTier {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub dashboard_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub how_it_works: String,
    #[serde(default)]
    pub usage_tier: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub interval_mins: u32,
    #[serde(default)]
    pub backend: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub last_run_at_ms: Option<i64>,
    #[serde(default)]
    pub last_duration_ms: Option<u64>,
    #[serde(default)]
    pub last_input_tokens: Option<u64>,
    #[serde(default)]
    pub last_output_tokens: Option<u64>,
    #[serde(default)]
    pub last_thinking_tokens: Option<u64>,
    #[serde(default)]
    pub tokens_24h: u64,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq, Eq)]
pub struct PulseLabSnapshot {
    #[serde(default)]
    pub usage_warning: String,
    #[serde(default)]
    pub default_backend: String,
    #[serde(default)]
    pub default_model: String,
    #[serde(default)]
    pub tiers: Vec<PulseLabTier>,
}

impl PulseLabSnapshot {
    pub fn from_object(object: &Object) -> Result<Self, String> {
        serde_json::from_value(Value::Object(object.clone()))
            .map_err(|err| format!("invalid Pulse Lab response: {err}"))
    }
}

impl ApiClient {
    pub fn get_pulse_lab(&self, tag: &str) {
        self.get_fresh_with_timeout(tag, "/pulse-lab", TIMEOUT);
    }

    pub fn patch_pulse_lab_enabled(&self, tag: &str, tier: &str, enabled: bool) {
        self.send_json(
            tag,
            Method::PATCH,
            "/pulse-lab",
            &[],
            Body::Json(json!({ "tier": tier, "enabled": enabled })),
            Some(TIMEOUT),
            JsonMode::Normal,
        );
    }

    pub fn refresh_pulse_lab_tier(&self, tag: &str, tier: &str) {
        let path = format!("/pulse-lab/{}/refresh", percent_encode_segment(tier));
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
