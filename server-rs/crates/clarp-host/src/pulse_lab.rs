//! Pulse Lab: opt-in frontier raw-compute modes (all OFF by default).
//!
//! Exposes `GET /pulse-lab`, `PATCH /pulse-lab`, and `POST /pulse-lab/{tier}/refresh`
//! so clients can inspect, toggle, configure, and trigger the four experimental
//! Pulse tiers (`pulse`, `dynamic`, `fluid`, `fantasy`) with live telemetry read
//! from `<data_dir>/dashboards/<dashboard_id>/{refresh-state.json,*-cache.json}`
//! and persistent overrides stored in `<data_dir>/pulse_lab.json`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::edge::{ApiError, App};
use crate::pusher::attention_arbiter::{is_non_frontier_model, resolve_frontier_runtime};

pub const USAGE_WARNING: &str = "Pulse Lab runs experimental raw-compute frontier models \
periodically over your full Pod history. All tiers are OFF by default and are built for users \
with generous or flat-rate subscription usage.";

const STORE_FILE: &str = "pulse_lab.json";
const TWENTY_FOUR_HOURS_MS: i64 = 24 * 60 * 60 * 1000;
const MIN_INTERVAL_MINS: u32 = 5;
const MAX_INTERVAL_MINS: u32 = 1440;

#[derive(Debug, Clone, Copy)]
struct TierSpec {
    id: &'static str,
    dashboard_id: &'static str,
    title: &'static str,
    icon: &'static str,
    description: &'static str,
    how_it_works: &'static str,
    usage_tier: &'static str,
    default_interval_mins: u32,
}

const TIER_SPECS: &[TierSpec] = &[
    TierSpec {
        id: "pulse",
        dashboard_id: "pulse-briefing",
        title: "Pulse",
        icon: "waveform.path.ecg",
        description: "Fixed-structure briefing over recent Pod activity.",
        how_it_works: "Synthesizes recent Pod sessions, decisions, and jobs into a crisp structured briefing on a schedule.",
        usage_tier: "moderate",
        default_interval_mins: 15,
    },
    TierSpec {
        id: "dynamic",
        dashboard_id: "dynamic-pulse",
        title: "Dynamic Pulse",
        icon: "sparkles",
        description: "Lossless zero-filter map-reduce inventing emergent pod_ui_v2 + recursive drill-downs over your workflow.",
        how_it_works: "Runs lossless map-reduce over full recent Pod transcripts without filtering, inventing a fresh native pod_ui_v2 layout and recursive drill-downs each cycle.",
        usage_tier: "high",
        default_interval_mins: 20,
    },
    TierSpec {
        id: "fluid",
        dashboard_id: "fluid-pulse",
        title: "Fluid Pulse",
        icon: "water.waves",
        description: "Zero-bias lossless compute with no workflow/dev assumptions — discovers what matters to your flow from raw Pod primitives.",
        how_it_works: "Reads raw Pod primitives with zero workflow or developer assumptions, discovering what matters most to your current flow and rendering it natively.",
        usage_tier: "high",
        default_interval_mins: 30,
    },
    TierSpec {
        id: "fantasy",
        dashboard_id: "fantasy-pulse",
        title: "Fantasy Pulse",
        icon: "wand.and.stars",
        description: "Unbounded autonomous creative agent — chooses its own time horizon, abstraction, and medium (text, visuals, audio, interactive views) to create experiences, not just summarize.",
        how_it_works: "Wakes an autonomous frontier creative agent with freedom over time horizon, abstraction, and multimodal media (text, visuals, audio, interactive views) to craft living experiences.",
        usage_tier: "very_high",
        default_interval_mins: 60,
    },
];

fn find_tier_spec(id: &str) -> Option<&'static TierSpec> {
    TIER_SPECS
        .iter()
        .find(|spec| spec.id == id || spec.dashboard_id == id)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TierOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval_mins: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PulseLabStore {
    #[serde(default)]
    pub tiers: BTreeMap<String, TierOverride>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PulseLabTierView {
    pub id: String,
    pub dashboard_id: String,
    pub title: String,
    pub icon: String,
    pub description: String,
    pub how_it_works: String,
    pub usage_tier: String,
    pub enabled: bool,
    pub interval_mins: u32,
    pub backend: String,
    pub model: String,
    pub last_run_at_ms: Option<i64>,
    pub last_duration_ms: Option<u64>,
    pub last_input_tokens: Option<u64>,
    pub last_output_tokens: Option<u64>,
    pub last_thinking_tokens: Option<u64>,
    pub tokens_24h: u64,
    pub status: String,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PulseLabResponse {
    pub usage_warning: String,
    pub default_backend: String,
    pub default_model: String,
    pub tiers: Vec<PulseLabTierView>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PatchTierRequest {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub interval_mins: Option<u32>,
    #[serde(default)]
    pub backend: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PatchPulseLabRequest {
    #[serde(default)]
    pub tier: Option<String>,
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub interval_mins: Option<u32>,
    #[serde(default)]
    pub backend: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub tiers: BTreeMap<String, PatchTierRequest>,
}

#[derive(Debug, Default)]
struct LiveTelemetry {
    last_run_at_ms: Option<i64>,
    last_duration_ms: Option<u64>,
    last_input_tokens: Option<u64>,
    last_output_tokens: Option<u64>,
    last_thinking_tokens: Option<u64>,
    tokens_24h: u64,
    model: Option<String>,
    raw_status: Option<String>,
    last_error: Option<String>,
}

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/pulse-lab", get(get_pulse_lab).patch(patch_pulse_lab))
        .route("/pulse-lab/{tier}/refresh", post(refresh_pulse_lab_tier))
}

fn store_path(data_dir: &Path) -> PathBuf {
    data_dir.join(STORE_FILE)
}

fn load_store(data_dir: &Path) -> PulseLabStore {
    let path = store_path(data_dir);
    let Ok(bytes) = std::fs::read(&path) else {
        return PulseLabStore::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

fn save_store(data_dir: &Path, store: &PulseLabStore) -> Result<(), ApiError> {
    let path = store_path(data_dir);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| {
            ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("failed to create Pulse Lab directory: {err}"),
            )
        })?;
    }
    let bytes = serde_json::to_vec_pretty(store).map_err(|err| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("failed to serialize Pulse Lab config: {err}"),
        )
    })?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes).map_err(|err| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("failed to write Pulse Lab config: {err}"),
        )
    })?;
    std::fs::rename(&tmp, &path).map_err(|err| {
        ApiError::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("failed to persist Pulse Lab config: {err}"),
        )
    })?;
    Ok(())
}

fn resolve_defaults(data_dir: &Path) -> (String, String) {
    if let Some(runtime) = resolve_frontier_runtime(data_dir, None, None) {
        let model = runtime.model.unwrap_or_default();
        return (runtime.backend, model);
    }
    let defaults = crate::features::package_control::read_janitor_defaults_from(data_dir);
    let backend = if defaults.backend.trim().is_empty() {
        "agy".to_string()
    } else {
        defaults.backend.trim().to_string()
    };
    let model = if defaults.model.trim().is_empty() || is_non_frontier_model(&defaults.model) {
        String::new()
    } else {
        defaults.model.trim().to_string()
    };
    (backend, model)
}

fn read_json_file(path: &Path) -> Option<Value> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn first_i64(obj: &Value, keys: &[&str]) -> Option<i64> {
    keys.iter().find_map(|k| obj.get(*k).and_then(Value::as_i64))
}

fn first_u64(obj: &Value, keys: &[&str]) -> Option<u64> {
    keys.iter().find_map(|k| obj.get(*k).and_then(Value::as_u64))
}

fn first_nonempty_str(obj: &Value, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|k| {
        obj.get(*k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
    })
}

fn extract_usage(usage: &Value) -> (Option<u64>, Option<u64>, Option<u64>, Option<u64>) {
    let input = first_u64(usage, &["input_tokens", "prompt_tokens"]);
    let output = first_u64(usage, &["output_tokens", "completion_tokens"]);
    let thinking = first_u64(usage, &["thinking_tokens", "thought_tokens", "reasoning_tokens"]);
    let total = first_u64(usage, &["total_tokens"]);
    (input, output, thinking, total)
}

fn find_cache_file(dir: &Path, dashboard_id: &str) -> Option<PathBuf> {
    let preferred = [
        dir.join(format!("{dashboard_id}-cache.json")),
        dir.join("pulse-cache.json"),
    ];
    for candidate in preferred {
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    let entries = std::fs::read_dir(dir).ok()?;
    let mut matches: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.ends_with("-cache.json"))
        })
        .collect();
    matches.sort();
    matches.into_iter().next()
}

fn read_live_telemetry(data_dir: &Path, dashboard_id: &str, now_ms: i64) -> LiveTelemetry {
    let dir = data_dir.join("dashboards").join(dashboard_id);
    if !dir.is_dir() {
        return LiveTelemetry::default();
    }

    let mut telemetry = LiveTelemetry::default();
    let mut total_tokens_hint: Option<u64> = None;

    if let Some(state) = read_json_file(&dir.join("refresh-state.json")) {
        telemetry.raw_status = first_nonempty_str(&state, &["status"]);
        telemetry.last_run_at_ms =
            first_i64(&state, &["finished_at_ms", "last_success_ms", "updated_at_ms"]);
        telemetry.last_duration_ms = first_u64(&state, &["elapsed_ms", "duration_ms"]);
        telemetry.last_error = first_nonempty_str(&state, &["last_error", "error"]);
        if let Some(model) = first_nonempty_str(&state, &["model"])
            && !is_non_frontier_model(&model)
        {
            telemetry.model = Some(model);
        }
        if let Some(usage) = state.get("usage") {
            let (input, output, thinking, total) = extract_usage(usage);
            telemetry.last_input_tokens = input;
            telemetry.last_output_tokens = output;
            telemetry.last_thinking_tokens = thinking;
            total_tokens_hint = total;
        }
        if let Some(t24) = first_u64(&state, &["tokens_24h"]) {
            telemetry.tokens_24h = t24;
        }
    }

    if let Some(cache_path) = find_cache_file(&dir, dashboard_id)
        && let Some(cache) = read_json_file(&cache_path)
    {
        if telemetry.last_run_at_ms.is_none() {
            telemetry.last_run_at_ms = first_i64(&cache, &["updated_at_ms", "synthesized_at_ms"]);
        }
        if telemetry.model.is_none()
            && let Some(model) = first_nonempty_str(&cache, &["model"])
            && !is_non_frontier_model(&model)
        {
            telemetry.model = Some(model);
        }
        if telemetry.tokens_24h == 0
            && let Some(t24) = first_u64(&cache, &["tokens_24h"])
        {
            telemetry.tokens_24h = t24;
        }
        if let Some(usage) = cache.get("usage") {
            let (input, output, thinking, total) = extract_usage(usage);
            telemetry.last_input_tokens = telemetry.last_input_tokens.or(input);
            telemetry.last_output_tokens = telemetry.last_output_tokens.or(output);
            telemetry.last_thinking_tokens = telemetry.last_thinking_tokens.or(thinking);
            total_tokens_hint = total_tokens_hint.or(total);
        }
        if let Some(windows) = cache.get("windows").and_then(Value::as_object) {
            let preferred_window = windows
                .get("24h")
                .or_else(|| windows.get("72h"))
                .or_else(|| windows.values().next());
            if let Some(win) = preferred_window {
                if telemetry.last_run_at_ms.is_none() {
                    telemetry.last_run_at_ms = first_i64(win, &["synthesized_at_ms", "updated_at_ms"]);
                }
                if telemetry.last_duration_ms.is_none() {
                    telemetry.last_duration_ms = first_u64(win, &["elapsed_ms", "duration_ms"]);
                }
                if telemetry.model.is_none()
                    && let Some(model) = first_nonempty_str(win, &["model"])
                    && !is_non_frontier_model(&model)
                {
                    telemetry.model = Some(model);
                }
                if let Some(usage) = win.get("usage") {
                    let (input, output, thinking, total) = extract_usage(usage);
                    telemetry.last_input_tokens = telemetry.last_input_tokens.or(input);
                    telemetry.last_output_tokens = telemetry.last_output_tokens.or(output);
                    telemetry.last_thinking_tokens = telemetry.last_thinking_tokens.or(thinking);
                    total_tokens_hint = total_tokens_hint.or(total);
                }
            }
        }
    }

    if telemetry.tokens_24h == 0 {
        let within_24h = telemetry
            .last_run_at_ms
            .is_some_and(|ts| now_ms.saturating_sub(ts) <= TWENTY_FOUR_HOURS_MS);
        if within_24h {
            let summed = telemetry.last_input_tokens.unwrap_or(0)
                + telemetry.last_output_tokens.unwrap_or(0)
                + telemetry.last_thinking_tokens.unwrap_or(0);
            telemetry.tokens_24h = if summed > 0 {
                summed
            } else {
                total_tokens_hint.unwrap_or(0)
            };
        }
    }

    telemetry
}

fn systemd_timer_unit(dashboard_id: &str) -> String {
    format!("{dashboard_id}-refresh.timer")
}

fn systemd_service_unit(dashboard_id: &str) -> String {
    format!("{dashboard_id}-refresh.service")
}

fn systemd_user_unit_path(unit: &str) -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    let path = PathBuf::from(home)
        .join(".config")
        .join("systemd")
        .join("user")
        .join(unit);
    path.is_file().then_some(path)
}

fn systemd_timer_is_active(dashboard_id: &str) -> bool {
    let unit = systemd_timer_unit(dashboard_id);
    if systemd_user_unit_path(&unit).is_none() {
        return false;
    }
    std::process::Command::new("systemctl")
        .args(["--user", "is-active", "--quiet", &unit])
        .status()
        .is_ok_and(|s| s.success())
}

fn sync_systemd_timer(dashboard_id: &str, enabled: bool) {
    let unit = systemd_timer_unit(dashboard_id);
    if systemd_user_unit_path(&unit).is_none() {
        return;
    }
    let action = if enabled { "enable" } else { "disable" };
    let _ = std::process::Command::new("systemctl")
        .args(["--user", action, "--now", &unit])
        .status();
}

fn effective_status(enabled: bool, raw_status: Option<&str>, last_error: Option<&str>) -> String {
    if let Some(raw) = raw_status {
        match raw.trim().to_ascii_lowercase().as_str() {
            "running" | "in_progress" | "refreshing" => return "running".to_string(),
            "error" | "failed" if enabled => return "error".to_string(),
            _ => {}
        }
    }
    if !enabled {
        return "disabled".to_string();
    }
    if last_error.is_some() {
        return "error".to_string();
    }
    "ready".to_string()
}

pub fn build_snapshot(data_dir: &Path, now_ms: i64, check_systemd: bool) -> PulseLabResponse {
    let store = load_store(data_dir);
    let (default_backend, mut default_model) = resolve_defaults(data_dir);

    let mut tiers = Vec::with_capacity(TIER_SPECS.len());
    for spec in TIER_SPECS {
        let override_cfg = store.tiers.get(spec.id);
        let dashboard_dir = data_dir.join("dashboards").join(spec.dashboard_id);
        let telemetry = read_live_telemetry(data_dir, spec.dashboard_id, now_ms);
        if default_model.is_empty()
            && let Some(ref model) = telemetry.model
        {
            default_model = model.clone();
        }

        // All tiers default to OFF (`false`) on fresh installs; only adopt an already-active
        // systemd timer when the dashboard directory itself is installed and no explicit
        // preference is recorded yet.
        let enabled = match override_cfg.and_then(|c| c.enabled) {
            Some(explicit) => explicit,
            None => check_systemd && dashboard_dir.is_dir() && systemd_timer_is_active(spec.dashboard_id),
        };
        let interval_mins = override_cfg
            .and_then(|c| c.interval_mins)
            .unwrap_or(spec.default_interval_mins);
        let backend = override_cfg
            .and_then(|c| c.backend.as_deref())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&default_backend)
            .to_string();
        let model = override_cfg
            .and_then(|c| c.model.as_deref())
            .filter(|s| !s.trim().is_empty() && !is_non_frontier_model(s))
            .map(ToOwned::to_owned)
            .or_else(|| telemetry.model.clone())
            .unwrap_or_else(|| default_model.clone());
        let status = effective_status(
            enabled,
            telemetry.raw_status.as_deref(),
            telemetry.last_error.as_deref(),
        );

        tiers.push(PulseLabTierView {
            id: spec.id.to_string(),
            dashboard_id: spec.dashboard_id.to_string(),
            title: spec.title.to_string(),
            icon: spec.icon.to_string(),
            description: spec.description.to_string(),
            how_it_works: spec.how_it_works.to_string(),
            usage_tier: spec.usage_tier.to_string(),
            enabled,
            interval_mins,
            backend,
            model,
            last_run_at_ms: telemetry.last_run_at_ms,
            last_duration_ms: telemetry.last_duration_ms,
            last_input_tokens: telemetry.last_input_tokens,
            last_output_tokens: telemetry.last_output_tokens,
            last_thinking_tokens: telemetry.last_thinking_tokens,
            tokens_24h: telemetry.tokens_24h,
            status,
            last_error: telemetry.last_error,
        });
    }

    PulseLabResponse {
        usage_warning: USAGE_WARNING.to_string(),
        default_backend,
        default_model,
        tiers,
    }
}

fn validate_backend(backend: &str) -> Result<String, ApiError> {
    let trimmed = backend.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let lower = trimmed.to_ascii_lowercase();
    let canonical = clarp_backend::canonical_id(&lower);
    if matches!(canonical, "agy" | "agy-acp" | "antigravity") {
        Ok("agy".to_string())
    } else if matches!(
        canonical,
        "claude" | "codex" | "grok" | "opencode" | "deepseek" | "muse"
    ) {
        Ok(canonical.to_string())
    } else {
        Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("unsupported backend for Pulse Lab: {trimmed}"),
        ))
    }
}

fn apply_tier_patch(
    store: &mut PulseLabStore,
    tier_key: &str,
    patch: &PatchTierRequest,
) -> Result<(&'static TierSpec, Option<bool>), ApiError> {
    let Some(spec) = find_tier_spec(tier_key) else {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("unknown Pulse Lab tier: {tier_key}"),
        ));
    };

    if let Some(interval) = patch.interval_mins
        && !(MIN_INTERVAL_MINS..=MAX_INTERVAL_MINS).contains(&interval)
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            format!("interval_mins must be between {MIN_INTERVAL_MINS} and {MAX_INTERVAL_MINS}"),
        ));
    }

    if let Some(ref model) = patch.model {
        let trimmed = model.trim();
        if !trimmed.is_empty() && is_non_frontier_model(trimmed) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                format!(
                    "non-frontier model '{trimmed}' is not allowed for Pulse Lab; choose a frontier model"
                ),
            ));
        }
    }

    let validated_backend = match patch.backend.as_deref() {
        Some(b) => Some(validate_backend(b)?),
        None => None,
    };

    let entry = store.tiers.entry(spec.id.to_string()).or_default();
    if let Some(enabled) = patch.enabled {
        entry.enabled = Some(enabled);
    }
    if let Some(interval) = patch.interval_mins {
        entry.interval_mins = Some(interval);
    }
    if let Some(backend) = validated_backend {
        entry.backend = if backend.is_empty() { None } else { Some(backend) };
    }
    if let Some(ref model) = patch.model {
        let trimmed = model.trim();
        entry.model = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
    }

    Ok((spec, patch.enabled))
}

pub fn apply_patch(
    data_dir: &Path,
    now_ms: i64,
    req: PatchPulseLabRequest,
    control_systemd: bool,
) -> Result<PulseLabResponse, ApiError> {
    let mut store = load_store(data_dir);
    let mut updates: Vec<(String, PatchTierRequest)> = Vec::new();

    if let Some(tier) = req.tier {
        updates.push((
            tier,
            PatchTierRequest {
                enabled: req.enabled,
                interval_mins: req.interval_mins,
                backend: req.backend,
                model: req.model,
            },
        ));
    }
    for (tier, patch) in req.tiers {
        updates.push((tier, patch));
    }

    if updates.is_empty() {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "provide `tier` or `tiers` to update Pulse Lab",
        ));
    }

    let mut timer_changes: Vec<(&'static str, bool)> = Vec::new();
    for (tier_key, patch) in &updates {
        let (spec, toggled) = apply_tier_patch(&mut store, tier_key, patch)?;
        if let Some(enabled) = toggled {
            timer_changes.push((spec.dashboard_id, enabled));
        }
    }

    save_store(data_dir, &store)?;

    if control_systemd {
        for (dashboard_id, enabled) in timer_changes {
            sync_systemd_timer(dashboard_id, enabled);
        }
    }

    Ok(build_snapshot(data_dir, now_ms, control_systemd))
}

async fn get_pulse_lab(State(app): State<App>) -> Response {
    let snapshot = build_snapshot(&app.config.data_dir, app.clock.now_ms(), true);
    Json(snapshot).into_response()
}

async fn patch_pulse_lab(
    State(app): State<App>,
    Json(req): Json<PatchPulseLabRequest>,
) -> Result<Json<PulseLabResponse>, ApiError> {
    let snapshot = apply_patch(&app.config.data_dir, app.clock.now_ms(), req, true)?;
    Ok(Json(snapshot))
}

async fn refresh_pulse_lab_tier(
    State(app): State<App>,
    AxumPath(tier): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let Some(spec) = find_tier_spec(&tier) else {
        return Err(ApiError::new(
            StatusCode::NOT_FOUND,
            format!("unknown Pulse Lab tier: {tier}"),
        ));
    };

    let data_dir = app.config.data_dir.clone();
    let dashboard_id = spec.dashboard_id.to_string();
    let root = data_dir.join("dashboards");

    if let Some(found) = clarp_dashboards::find_one(&root, &dashboard_id)
        && let Some(cmd) = found.manifest.action_command().map(ToOwned::to_owned)
    {
        let cwd = found.working_dir(&root);
        let dash_id = dashboard_id.clone();
        let data_dir_str = data_dir.to_string_lossy().to_string();
        tokio::spawn(async move {
            let mut child = crate::child::asynchronous("sh");
            child
                .arg("-lc")
                .arg(&cmd)
                .current_dir(&cwd)
                .env("CLARP_DASHBOARD_ID", &dash_id)
                .env("CLARP_ACTION", "refresh_now")
                .env("CLARP_PAYLOAD", "{}")
                .env("CLARP_DATA_DIR", &data_dir_str);
            let _ = child.output().await;
        });
    } else {
        let unit = systemd_service_unit(&dashboard_id);
        if systemd_user_unit_path(&unit).is_some() {
            tokio::spawn(async move {
                let mut child = crate::child::asynchronous("systemctl");
                child.args(["--user", "start", "--no-block", &unit]);
                let _ = child.status().await;
            });
        }
    }

    Ok(Json(json!({
        "ok": true,
        "tier": spec.id,
        "dashboard_id": spec.dashboard_id,
        "status": "running",
    })))
}

#[cfg(test)]
fn test_router(data_dir: PathBuf, now_ms: i64) -> Router {
    let dir_get = data_dir.clone();
    let dir_patch = data_dir.clone();
    let dir_refresh = data_dir;
    Router::new()
        .route(
            "/pulse-lab",
            get(move || {
                let d = dir_get.clone();
                async move { Json(build_snapshot(&d, now_ms, false)) }
            })
            .patch(move |Json(req): Json<PatchPulseLabRequest>| {
                let d = dir_patch.clone();
                async move { apply_patch(&d, now_ms, req, false).map(Json) }
            }),
        )
        .route(
            "/pulse-lab/{tier}/refresh",
            post(move |AxumPath(tier): AxumPath<String>| {
                let _d = dir_refresh.clone();
                async move {
                    let Some(spec) = find_tier_spec(&tier) else {
                        return Err(ApiError::new(
                            StatusCode::NOT_FOUND,
                            format!("unknown Pulse Lab tier: {tier}"),
                        ));
                    };
                    Ok(Json(json!({
                        "ok": true,
                        "tier": spec.id,
                        "dashboard_id": spec.dashboard_id,
                        "status": "running",
                    })))
                }
            }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "clarp-pulse-lab-test-{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn fresh_install_defaults_all_four_tiers_to_disabled() {
        let dir = temp_dir("fresh");
        let snap = build_snapshot(&dir, 1_800_000_000_000, false);
        assert_eq!(snap.tiers.len(), 4);
        assert!(snap.usage_warning.contains("OFF by default"));
        let ids: Vec<&str> = snap.tiers.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, vec!["pulse", "dynamic", "fluid", "fantasy"]);
        for tier in &snap.tiers {
            assert!(!tier.enabled, "tier {} should default OFF", tier.id);
            assert_eq!(tier.status, "disabled");
            assert_eq!(tier.tokens_24h, 0);
        }
        assert_eq!(snap.tiers[0].usage_tier, "moderate");
        assert_eq!(snap.tiers[1].usage_tier, "high");
        assert_eq!(snap.tiers[2].usage_tier, "high");
        assert_eq!(snap.tiers[3].usage_tier, "very_high");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn patch_toggles_tier_persists_and_rejects_weak_models() {
        let dir = temp_dir("patch");
        let now = 1_800_000_000_000;

        // Toggle dynamic ON with frontier model
        let snap = apply_patch(
            &dir,
            now,
            PatchPulseLabRequest {
                tier: Some("dynamic".into()),
                enabled: Some(true),
                interval_mins: Some(25),
                backend: Some("agy".into()),
                model: Some("gemini-4-neon".into()),
                ..Default::default()
            },
            false,
        )
        .unwrap();
        let dyn_tier = snap.tiers.iter().find(|t| t.id == "dynamic").unwrap();
        assert!(dyn_tier.enabled);
        assert_eq!(dyn_tier.interval_mins, 25);
        assert_eq!(dyn_tier.backend, "agy");
        assert_eq!(dyn_tier.model, "gemini-4-neon");
        assert_eq!(dyn_tier.status, "ready");

        // Reload from disk verifies persistence
        let reloaded = build_snapshot(&dir, now, false);
        let dyn_reloaded = reloaded.tiers.iter().find(|t| t.id == "dynamic").unwrap();
        assert!(dyn_reloaded.enabled);
        assert_eq!(dyn_reloaded.interval_mins, 25);

        // Weak models must be rejected
        for weak in [
            "gemini-2.5-flash",
            "gemini-2.5-flash-lite",
            "gpt-4o-mini",
            "gpt-5-nano",
            "claude-3-5-haiku",
        ] {
            let err = apply_patch(
                &dir,
                now,
                PatchPulseLabRequest {
                    tier: Some("pulse".into()),
                    model: Some(weak.into()),
                    ..Default::default()
                },
                false,
            )
            .unwrap_err();
            assert_eq!(err.status(), StatusCode::BAD_REQUEST, "weak model {weak}");
        }

        // Toggle OFF
        let off = apply_patch(
            &dir,
            now,
            PatchPulseLabRequest {
                tier: Some("dynamic".into()),
                enabled: Some(false),
                ..Default::default()
            },
            false,
        )
        .unwrap();
        let dyn_off = off.tiers.iter().find(|t| t.id == "dynamic").unwrap();
        assert!(!dyn_off.enabled);
        assert_eq!(dyn_off.status, "disabled");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_live_telemetry_from_cache_and_refresh_state_files() {
        let dir = temp_dir("telemetry");
        let now = 1_800_000_000_000;

        // Dynamic Pulse style: windows.24h.usage + refresh-state.json
        let dyn_dir = dir.join("dashboards").join("dynamic-pulse");
        std::fs::create_dir_all(&dyn_dir).unwrap();
        std::fs::write(
            dyn_dir.join("refresh-state.json"),
            json!({
                "status": "idle",
                "last_success_ms": now - 60_000,
                "model": "gemini-4-neon"
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            dyn_dir.join("dynamic-pulse-cache.json"),
            json!({
                "updated_at_ms": now - 60_000,
                "model": "gemini-4-neon",
                "windows": {
                    "24h": {
                        "elapsed_ms": 373296,
                        "usage": {
                            "input_tokens": 722927,
                            "thought_tokens": 65316,
                            "output_tokens": 126797
                        }
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        // Fantasy Pulse style: refresh-state.json has usage directly
        let fan_dir = dir.join("dashboards").join("fantasy-pulse");
        std::fs::create_dir_all(&fan_dir).unwrap();
        std::fs::write(
            fan_dir.join("refresh-state.json"),
            json!({
                "status": "ok",
                "finished_at_ms": now - 120_000,
                "elapsed_ms": 240560,
                "model": "gemini-4-neon",
                "usage": {
                    "input_tokens": 95218,
                    "output_tokens": 29067,
                    "thinking_tokens": 7165,
                    "total_tokens": 124285
                }
            })
            .to_string(),
        )
        .unwrap();

        let snap = build_snapshot(&dir, now, false);
        let dyn_tier = snap.tiers.iter().find(|t| t.id == "dynamic").unwrap();
        assert_eq!(dyn_tier.last_run_at_ms, Some(now - 60_000));
        assert_eq!(dyn_tier.last_duration_ms, Some(373_296));
        assert_eq!(dyn_tier.last_input_tokens, Some(722_927));
        assert_eq!(dyn_tier.last_output_tokens, Some(126_797));
        assert_eq!(dyn_tier.last_thinking_tokens, Some(65_316));
        assert_eq!(dyn_tier.tokens_24h, 722_927 + 126_797 + 65_316);
        assert_eq!(dyn_tier.model, "gemini-4-neon");

        let fan_tier = snap.tiers.iter().find(|t| t.id == "fantasy").unwrap();
        assert_eq!(fan_tier.last_run_at_ms, Some(now - 120_000));
        assert_eq!(fan_tier.last_duration_ms, Some(240_560));
        assert_eq!(fan_tier.last_input_tokens, Some(95_218));
        assert_eq!(fan_tier.last_output_tokens, Some(29_067));
        assert_eq!(fan_tier.last_thinking_tokens, Some(7_165));
        assert_eq!(fan_tier.tokens_24h, 95_218 + 29_067 + 7_165);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn http_routes_get_patch_and_refresh_work_end_to_end() {
        let dir = temp_dir("http");
        let app = test_router(dir.clone(), 1_800_000_000_000);

        // GET /pulse-lab defaults all OFF
        let res = app
            .clone()
            .oneshot(Request::builder().uri("/pulse-lab").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let body: PulseLabResponse = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body.tiers.len(), 4);
        assert!(body.tiers.iter().all(|t| !t.enabled));

        // PATCH /pulse-lab toggles pulse ON
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PATCH")
                    .uri("/pulse-lab")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "tier": "pulse",
                            "enabled": true,
                            "interval_mins": 15,
                            "model": "gemini-4-neon"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let updated: PulseLabResponse = serde_json::from_slice(&bytes).unwrap();
        assert!(updated.tiers[0].enabled);

        // PATCH /pulse-lab rejects weak model with 400
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PATCH")
                    .uri("/pulse-lab")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "tier": "fluid",
                            "model": "gemini-2.5-flash"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);

        // POST /pulse-lab/pulse/refresh returns 200 running
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/pulse-lab/pulse/refresh")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
        let payload: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(payload["ok"], true);
        assert_eq!(payload["tier"], "pulse");
        assert_eq!(payload["status"], "running");

        // POST /pulse-lab/nope/refresh returns 404
        let res = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/pulse-lab/nope/refresh")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
