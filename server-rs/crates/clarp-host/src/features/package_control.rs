//! Owner-facing module catalogue and persisted janitor settings.

use std::path::Path;
use std::sync::OnceLock;

use axum::extract::{Path as RoutePath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, patch, post};
use axum::{Extension, Json, Router};
use clarp_feature_sdk::FeatureDescriptor;
use clarp_feature_sdk::nutrition::JanitorSpec;
use clarp_protocol::module_policy::{Hook, JanitorConfig, Management, ModulePolicy};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::{CATALOG_DESCRIPTORS, goals::module_janitor};
use crate::config::{Config, HostMode};
use crate::edge::{ApiError, App, Principal};
use crate::modules::Module;

const TOKENIZER: &str = "cl100k_base";
const MISSING_POLICY: &str = "Organization module policy is unavailable";

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/modules", get(list))
        .route("/modules/{id}", get(one))
        .route("/modules/{id}/enable", post(enable))
        .route("/modules/{id}/disable", post(disable))
        .route(
            "/modules/{id}/janitors/{janitor}",
            patch(edit).put(edit_goal),
        )
        .route("/modules/{id}/janitors/{janitor}/reset", post(reset))
}

fn descriptor(id: &str) -> Result<&'static FeatureDescriptor, ApiError> {
    CATALOG_DESCRIPTORS
        .iter()
        .find(|d| d.id() == id)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Unknown optional module"))
}

fn janitor(d: &FeatureDescriptor, id: &str) -> Result<JanitorSpec, ApiError> {
    d.package
        .janitors
        .iter()
        .copied()
        .find(|j| j.id == id)
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Unknown module janitor"))
}

pub(super) fn owner(app: &App, by: Principal, headers: &HeaderMap) -> Result<(), ApiError> {
    if by.is_agent_request(headers) || !by.connector_owner(app) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Module settings require the owner of this computer",
        ));
    }
    Ok(())
}

pub(super) fn internal(_: impl std::fmt::Display) -> ApiError {
    ApiError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Module settings are unavailable",
    )
}

fn conflict(message: &str) -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, message)
}

pub(super) fn db(data: &Path) -> rusqlite::Result<Connection> {
    let db = Connection::open(data.join("modules.db"))?;
    db.busy_timeout(std::time::Duration::from_secs(3))?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS module_choices (id TEXT PRIMARY KEY, enabled INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS module_factory (id TEXT PRIMARY KEY, enabled INTEGER NOT NULL);
         CREATE TABLE IF NOT EXISTS janitor_overrides (module TEXT, id TEXT, config TEXT NOT NULL, PRIMARY KEY (module,id));
         CREATE TABLE IF NOT EXISTS janitor_defaults (id INTEGER PRIMARY KEY CHECK (id = 1), backend TEXT NOT NULL, model TEXT NOT NULL, effort TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS janitor_runs (module TEXT, id TEXT, at_ms INTEGER, outcome TEXT,
           tokens INTEGER, latency_ms INTEGER, reason TEXT);
         CREATE INDEX IF NOT EXISTS janitor_runs_recent ON janitor_runs(module,id,at_ms);",
    )?;
    Ok(db)
}

/// Host-level default backend, model, and effort inherited by all janitors unless an
/// explicit per-janitor override is set. Empty fields inherit the Host/backend default.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct JanitorDefaults {
    pub backend: String,
    pub model: String,
    pub effort: String,
}

/// Read the persisted Host-level janitor defaults from `modules.db`.
pub(crate) fn read_janitor_defaults(app: &App) -> JanitorDefaults {
    read_janitor_defaults_from(&app.config.data_dir)
}

/// Read the persisted Host-level janitor defaults directly from `data_dir/modules.db`.
pub(crate) fn read_janitor_defaults_from(data_dir: &Path) -> JanitorDefaults {
    let Ok(db) = db(data_dir) else {
        return JanitorDefaults::default();
    };
    db.query_row(
        "SELECT backend, model, effort FROM janitor_defaults WHERE id = 1",
        [],
        |r| {
            Ok(JanitorDefaults {
                backend: r.get(0)?,
                model: r.get(1)?,
                effort: r.get(2)?,
            })
        },
    )
    .optional()
    .ok()
    .flatten()
    .unwrap_or_default()
}

/// Patch and persist Host-level janitor defaults (`backend`, `model`, `effort`).
pub(crate) fn write_janitor_defaults(
    app: &App,
    patch: &serde_json::Map<String, Value>,
) -> Result<JanitorDefaults, (StatusCode, String)> {
    let mut current = read_janitor_defaults(app);
    let parse_field = |key: &str, target: &mut String| -> Result<(), (StatusCode, String)> {
        let Some(value) = patch.get(key) else {
            return Ok(());
        };
        match value {
            Value::Null => {
                target.clear();
                Ok(())
            }
            Value::String(text) => {
                *target = text.trim().to_string();
                Ok(())
            }
            _ => Err((
                StatusCode::BAD_REQUEST,
                format!("{key} must be a string or null"),
            )),
        }
    };
    parse_field("backend", &mut current.backend)?;
    parse_field("model", &mut current.model)?;
    parse_field("effort", &mut current.effort)?;
    if !current.backend.is_empty() {
        if clarp_backend::by_id(&current.backend).is_none() {
            return Err((
                StatusCode::BAD_REQUEST,
                "Unsupported Janitor backend".to_string(),
            ));
        }
        current.backend = clarp_backend::canonical_id(&current.backend).to_string();
    }
    if current.model.len() > 160 {
        return Err((
            StatusCode::BAD_REQUEST,
            "Model name is too long".to_string(),
        ));
    }
    if current.effort.len() > 64 {
        return Err((
            StatusCode::BAD_REQUEST,
            "Effort value is too long".to_string(),
        ));
    }
    let db = db(&app.config.data_dir).map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Module settings are unavailable".to_string(),
        )
    })?;
    db.execute(
        "INSERT INTO janitor_defaults (id, backend, model, effort) VALUES (1, ?1, ?2, ?3)
         ON CONFLICT(id) DO UPDATE SET backend=excluded.backend, model=excluded.model, effort=excluded.effort",
        params![current.backend, current.model, current.effort],
    )
    .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "Module settings are unavailable".to_string()))?;
    Ok(current)
}

/// Resolve the effective `(backend, model, effort)` for a janitor by layering explicit
/// per-janitor overrides over the Host-level `JanitorDefaults` and finally the Host's
/// available backend (with no hardcoded model downgrades).
pub(crate) fn resolve_janitor_runtime(
    app: &App,
    override_backend: &str,
    override_model: &str,
    override_effort: &str,
) -> JanitorDefaults {
    let defaults = read_janitor_defaults(app);
    let pick_backend = |candidate: &str| -> Option<String> {
        let trimmed = candidate.trim();
        (!trimmed.is_empty() && clarp_backend::by_id(trimmed).is_some())
            .then(|| clarp_backend::canonical_id(trimmed).to_string())
    };
    let backend = pick_backend(override_backend)
        .or_else(|| pick_backend(&defaults.backend))
        .or_else(|| {
            if std::env::var_os("CLARP_CLAUDE_PROGRAM").is_some()
                && clarp_backend::by_id("claude").is_some()
            {
                return Some("claude".to_string());
            }
            if std::env::var_os("CLARP_CODEX_PROGRAM").is_some()
                && clarp_backend::by_id("codex").is_some()
            {
                return Some("codex".to_string());
            }
            if clarp_backend::by_id("claude").is_some() {
                return Some("claude".to_string());
            }
            if clarp_backend::by_id(clarp_janitors::OWN_TOOL).is_some() {
                return Some(clarp_janitors::OWN_TOOL.to_string());
            }
            Some("claude".to_string())
        })
        .unwrap_or_else(|| "claude".to_string());
    let model = if !override_model.trim().is_empty() {
        override_model.trim().to_string()
    } else {
        defaults.model
    };
    let effort = if !override_effort.trim().is_empty() {
        override_effort.trim().to_string()
    } else {
        defaults.effort
    };
    JanitorDefaults {
        backend,
        model,
        effort,
    }
}

fn preference(db: &Connection, id: &str) -> rusqlite::Result<Option<bool>> {
    db.query_row(
        "SELECT enabled FROM module_choices WHERE id = ?1",
        [id],
        |r| r.get(0),
    )
    .optional()
}

/// Apply persisted choices and the verified organization policy before the feature registry is built.
pub fn configure(
    config: &mut Config,
    bundle: Option<&clarp_org::PolicyBundle>,
) -> Result<(), String> {
    let data = &config.data_dir;
    let db = db(data).map_err(|e| e.to_string())?;
    let fresh = !data.join("fleet.db").exists();
    if fresh
        && !config.intentions_auto_capture
        && !config.modules.explicitly_enables(Module::Intentions)
    {
        db.execute(
            "INSERT OR IGNORE INTO module_factory VALUES ('intentions', false)",
            [],
        )
        .map_err(|e| e.to_string())?;
    }
    for d in &CATALOG_DESCRIPTORS {
        let preference = preference(&db, d.id()).map_err(|e| e.to_string())?;
        let policy = bundle
            .and_then(|b| b.modules.get(d.id()))
            .cloned()
            .unwrap_or_default();
        let factory: Option<bool> = db
            .query_row(
                "SELECT enabled FROM module_factory WHERE id=?1",
                [d.id()],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let baseline = if config.modules.explicitly_enables(d.module)
            || (d.module == Module::Intentions && config.intentions_auto_capture)
        {
            config.modules.is_enabled(d.module)
        } else {
            factory.unwrap_or(config.modules.is_enabled(d.module))
        };
        config
            .modules
            .set_enabled(d.module, policy.enabled(preference, baseline));
    }
    Ok(())
}

pub(super) fn policy(app: &App, id: &str) -> Result<ModulePolicy, ApiError> {
    let bundle = app.org.bundle();
    if app.config.org_url.is_some() && bundle.is_none() {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            MISSING_POLICY,
        ));
    }
    Ok(bundle
        .and_then(|mut b| b.modules.remove(id))
        .unwrap_or_default())
}

pub(super) fn module_allowed(app: &App, id: &str) -> bool {
    policy(app, id).is_ok_and(|p| p.management != Management::OrgBlocked)
}

fn effective(
    db: &Connection,
    policy: &ModulePolicy,
    module: &str,
    spec: JanitorSpec,
) -> Result<(JanitorConfig, JanitorConfig), ApiError> {
    let default = policy
        .janitor_defaults
        .get(spec.id)
        .cloned()
        .unwrap_or_else(|| spec.config());
    let saved: Option<String> = db
        .query_row(
            "SELECT config FROM janitor_overrides WHERE module = ?1 AND id = ?2",
            params![module, spec.id],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    let Some(saved) = saved else {
        return Ok((default.clone(), default));
    };
    let mut current: Value = serde_json::from_str(&saved).map_err(internal)?;
    let defaults = serde_json::to_value(&default).map_err(internal)?;
    for field in &policy.locked_fields {
        if let Some(v) = defaults.get(field) {
            current[field] = v.clone();
        }
    }
    let mut current: JanitorConfig = serde_json::from_value(current).map_err(internal)?;
    if !policy.permits_tier(current.tier) {
        current.tier = default.tier;
    }
    Ok((default, current))
}

pub(super) fn runtime_config(
    app: &App,
    module: &str,
    id: &str,
) -> Option<(JanitorConfig, ModulePolicy)> {
    let policy = policy(app, module).ok()?;
    if policy.management == Management::OrgBlocked || !app.features.has(module) {
        return None;
    }
    let db = db(&app.config.data_dir).ok()?;
    if preference(&db, module).ok()? == Some(false) && policy.management != Management::OrgRequired
    {
        return None;
    }
    let spec = janitor(descriptor(module).ok()?, id).ok()?;
    let (_, current) = effective(&db, &policy, module, spec).ok()?;
    (current.enabled && valid(spec, &current)).then_some((current, policy))
}

pub(super) fn record(
    app: &App,
    module: &str,
    id: &str,
    outcome: &str,
    tokens: Option<u64>,
    latency_ms: u64,
    reason: Option<&str>,
) {
    let write = || -> rusqlite::Result<()> {
        let db = db(&app.config.data_dir)?;
        db.execute(
            "INSERT INTO janitor_runs VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                module,
                id,
                app.clock.now_ms(),
                outcome,
                tokens,
                latency_ms,
                reason
            ],
        )?;
        Ok(())
    };
    if let Err(e) = write() {
        eprintln!("pod-host: could not record module janitor usage: {e}");
    }
}

pub(super) fn token_count(content: &str) -> Result<usize, ApiError> {
    static TOKENIZER_INSTANCE: OnceLock<Result<tiktoken_rs::CoreBPE, String>> = OnceLock::new();
    let bpe =
        TOKENIZER_INSTANCE.get_or_init(|| tiktoken_rs::cl100k_base().map_err(|e| e.to_string()));
    let bpe = bpe.as_ref().map_err(internal)?;
    Ok(bpe.encode_ordinary(content).len())
}

fn manifest(
    app: &App,
    db: &Connection,
    d: &FeatureDescriptor,
    keeper: Option<&Value>,
) -> Result<Value, ApiError> {
    let policy_result = policy(app, d.id());
    let ready = policy_result.is_ok();
    let policy = policy_result.unwrap_or_default();
    let enabled = app.features.has(d.id()) && ready && policy.management != Management::OrgBlocked;
    let desired = policy.enabled(
        preference(db, d.id()).map_err(internal)?,
        app.config.modules.is_enabled(d.module),
    );
    let instructions = d
        .package
        .instructions
        .iter()
        .map(|id| {
            let relative = format!("{id}/SKILL.md");
            let content = app
                .config
                .skills
                .as_ref()
                .and_then(|root| std::fs::read_to_string(root.join(&relative)).ok());
            let tokens = content.as_deref().map(token_count).transpose()?;
            Ok(json!({"path":relative, "tokens":tokens, "delivery":"skill_catalog"}))
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    let total = instructions
        .iter()
        .try_fold(0, |sum, i| i["tokens"].as_u64().map(|n| sum + n));
    let mut janitors = Vec::new();
    for &spec in d.package.janitors {
        if d.module == Module::Goals {
            janitors.extend(keeper.cloned());
            continue;
        }
        let (default, current) = effective(db, &policy, d.id(), spec)?;
        let estimated = if spec.prompt.is_empty() {
            0
        } else {
            spec.estimated_context_tokens + token_count(&current.prompt)? as u64
        };
        let (runs, skipped, avg, day): (u64, u64, Option<f64>, u64) = db
            .query_row(
                "SELECT COUNT(CASE WHEN outcome != 'skipped' THEN 1 END),
                    COUNT(CASE WHEN outcome = 'skipped' AND tokens = 0 THEN 1 END),
                    AVG(CASE WHEN outcome != 'skipped' THEN tokens END),
                    COALESCE(SUM(CASE WHEN at_ms >= ?3 THEN tokens END), 0)
             FROM janitor_runs WHERE module = ?1 AND id = ?2",
                params![d.id(), spec.id, app.clock.now_ms() - 86_400_000],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .map_err(internal)?;
        let mut stmt = db
            .prepare(
                "SELECT at_ms,outcome,tokens,latency_ms,reason FROM janitor_runs
             WHERE module = ?1 AND id = ?2 ORDER BY at_ms DESC, rowid DESC LIMIT 25",
            )
            .map_err(internal)?;
        let logs = stmt
            .query_map(params![d.id(), spec.id], |r| {
                Ok(json!({
                    "timestamp_ms":r.get::<_, i64>(0)?, "outcome":r.get::<_, String>(1)?,
                    "tokens_used":r.get::<_, Option<u64>>(2)?, "latency_ms":r.get::<_, u64>(3)?,
                    "reason":r.get::<_, Option<String>>(4)?,
                }))
            })
            .map_err(internal)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(internal)?;
        janitors.push(json!({
            "id":spec.id, "name":spec.name, "description":spec.description,
            "hook":{"kind":current.hook, "description":hook_description(current.hook),
                "scope":spec.scope, "debounce_seconds":current.debounce_seconds,
                "interval_seconds":current.interval_seconds},
            "execution_mode": if spec.prompt.is_empty() { "rust" }
                else if managed(app) { "org_gateway" } else { "personal_subscription_or_explicit_provider" },
            "customized":current != default, "default_config":default, "current_config":current,
            "token_budget":{"estimated_tokens_per_call":estimated,
                "estimated_tokens_per_active_agent_day":estimated * spec.estimated_calls_per_active_agent_day,
                "observed_runs":runs, "observed_skipped_zero_token":skipped,
                "observed_avg_tokens":avg, "observed_tokens_24h":day},
            "run_log":logs,
        }));
    }
    let mut manifest = json!({
        "id":d.id(), "enabled":enabled, "desired_enabled":desired,
        "default_enabled":d.module != Module::Intentions, "restart_required":ready && enabled != desired,
        "policy_available":ready, "ui_surfaces":d.package.ui_surfaces, "org_policy":policy, "janitors":janitors,
        "instructions":{"tokenizer":TOKENIZER, "files":instructions, "file_content_tokens":total,
            "tokens_per_turn_when_loaded":total, "tokens_per_turn":0, "delivery":"on_demand"},
    });
    if d.module == Module::Janitors {
        manifest["agent_janitor_catalog"] = json!({
            "templates":clarp_kernel::janitors::templates(),
            "triggers":clarp_kernel::janitors::triggers(),
            "settings_route":"/janitors",
        });
    }
    Ok(manifest)
}

pub(super) fn managed(app: &App) -> bool {
    app.config.org_url.is_some()
        || std::env::var("POD_HOST_MODE").as_deref() == Ok("managed")
        || app.org.gateway(&app.config.gateway).host_mode == HostMode::Managed
        || std::env::var_os("POD_ORG_GATEWAY_URL").is_some()
        || std::env::var_os("POD_ORG_GATEWAY_TOKEN").is_some()
}

fn hook_description(hook: Hook) -> &'static str {
    match hook {
        Hook::OnUserMessage => "After a committed user message",
        Hook::OnTurnFinished => "After a settled assistant reply",
        Hook::OnMessageOrTurnSettled => {
            "After a burst of user messages or a settled assistant reply"
        }
        Hook::Interval => "On a periodic interval",
        Hook::IdleCheck => "When the agent and its helpers have been idle",
        Hook::Manual => "On demand",
    }
}

async fn list(
    State(app): State<App>,
    Extension(by): Extension<Principal>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    owner(&app, by, &headers)?;
    let keeper = module_janitor::manifest(&app).await?;
    let db = db(&app.config.data_dir).map_err(internal)?;
    let rows = CATALOG_DESCRIPTORS
        .iter()
        .map(|d| manifest(&app, &db, d, Some(&keeper)))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Json(json!({"modules":rows})))
}

async fn one(
    State(app): State<App>,
    Extension(by): Extension<Principal>,
    headers: HeaderMap,
    RoutePath(id): RoutePath<String>,
) -> Result<Json<Value>, ApiError> {
    owner(&app, by, &headers)?;
    let d = descriptor(&id)?;
    let keeper = if d.module == Module::Goals {
        Some(module_janitor::manifest(&app).await?)
    } else {
        None
    };
    let db = db(&app.config.data_dir).map_err(internal)?;
    manifest(&app, &db, d, keeper.as_ref()).map(Json)
}

async fn enable(
    State(app): State<App>,
    Extension(by): Extension<Principal>,
    headers: HeaderMap,
    RoutePath(id): RoutePath<String>,
) -> Result<Json<Value>, ApiError> {
    owner(&app, by, &headers)?;
    toggle(&app, &id, true).await
}

async fn disable(
    State(app): State<App>,
    Extension(by): Extension<Principal>,
    headers: HeaderMap,
    RoutePath(id): RoutePath<String>,
) -> Result<Json<Value>, ApiError> {
    owner(&app, by, &headers)?;
    toggle(&app, &id, false).await
}

async fn toggle(app: &App, id: &str, enabled: bool) -> Result<Json<Value>, ApiError> {
    let d = descriptor(id)?;
    let keeper = if d.module == Module::Goals {
        Some(module_janitor::manifest(app).await?)
    } else {
        None
    };
    let mut db = db(&app.config.data_dir).map_err(internal)?;
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(internal)?;
    match (policy(app, id)?.management, enabled) {
        (Management::OrgRequired, false) => {
            return Err(conflict("The organization requires this module"));
        }
        (Management::OrgBlocked, true) => {
            return Err(conflict("The organization blocks this module"));
        }
        _ => {}
    }
    tx.execute(
        "INSERT INTO module_choices VALUES (?1, ?2)
         ON CONFLICT(id) DO UPDATE SET enabled=excluded.enabled",
        params![id, enabled],
    )
    .map_err(internal)?;
    let value = manifest(app, &tx, d, keeper.as_ref())?;
    tx.commit().map_err(internal)?;
    Ok(Json(value))
}

fn valid(spec: JanitorSpec, config: &JanitorConfig) -> bool {
    let hook = if spec.hook == Hook::Interval {
        matches!(config.hook, Hook::Interval | Hook::Manual)
    } else if spec.prompt.is_empty() {
        matches!(config.hook, Hook::IdleCheck | Hook::Interval | Hook::Manual)
    } else {
        matches!(
            config.hook,
            Hook::OnUserMessage
                | Hook::OnTurnFinished
                | Hook::OnMessageOrTurnSettled
                | Hook::Manual
        )
    };
    hook && config.debounce_seconds <= 300
        && (1..=86_400).contains(&config.interval_seconds)
        && config.idle_threshold_seconds <= 30 * 86_400
        && config.model.len() <= 160
        && config.prompt.len() <= 16_384
        && (spec.prompt.is_empty() || !config.prompt.trim().is_empty())
}

async fn edit(
    State(app): State<App>,
    Extension(by): Extension<Principal>,
    headers: HeaderMap,
    RoutePath((module, id)): RoutePath<(String, String)>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    owner(&app, by, &headers)?;
    if module == "goals" {
        return update_goal(&app, &id, Some(body)).await;
    }
    update(&app, &module, &id, Some(body))
}

async fn edit_goal(
    State(app): State<App>,
    Extension(by): Extension<Principal>,
    headers: HeaderMap,
    RoutePath((module, id)): RoutePath<(String, String)>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    owner(&app, by, &headers)?;
    if module != "goals" {
        return Err(ApiError::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "Use PATCH for this module",
        ));
    }
    update_goal(&app, &id, Some(body)).await
}

async fn update_goal(app: &App, id: &str, body: Option<Value>) -> Result<Json<Value>, ApiError> {
    let d = descriptor("goals")?;
    janitor(d, id)?;
    module_janitor::update(app, body).await?;
    let keeper = module_janitor::manifest(app).await?;
    manifest(
        app,
        &db(&app.config.data_dir).map_err(internal)?,
        d,
        Some(&keeper),
    )
    .map(Json)
}

async fn reset(
    State(app): State<App>,
    Extension(by): Extension<Principal>,
    headers: HeaderMap,
    RoutePath((module, id)): RoutePath<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    owner(&app, by, &headers)?;
    if module == "goals" {
        return update_goal(&app, &id, None).await;
    }
    update(&app, &module, &id, None)
}

fn update(app: &App, module: &str, id: &str, body: Option<Value>) -> Result<Json<Value>, ApiError> {
    let descriptor = descriptor(module)?;
    let spec = janitor(descriptor, id)?;
    let mut db = db(&app.config.data_dir).map_err(internal)?;
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(internal)?;
    let p = policy(app, module)?;
    if p.management == Management::OrgBlocked {
        return Err(conflict("The organization blocks this module"));
    }
    if let Some(body) = body {
        let (_, current) = effective(&tx, &p, module, spec)?;
        let mut config = serde_json::to_value(current).map_err(internal)?;
        let patch = body.as_object().ok_or_else(|| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "Expected a janitor settings object",
            )
        })?;
        for (field, value) in patch {
            if p.locked_fields.contains(field) {
                return Err(conflict("The organization locks this setting"));
            }
            config[field] = value.clone();
        }
        let proposed: JanitorConfig = serde_json::from_value(config.clone())
            .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "Invalid janitor settings"))?;
        if !valid(spec, &proposed) {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "Invalid janitor settings",
            ));
        }
        if !p.permits_tier(proposed.tier) {
            return Err(conflict("The organization does not allow this tier"));
        }
        tx.execute(
            "INSERT INTO janitor_overrides VALUES (?1, ?2, ?3)
             ON CONFLICT(module,id) DO UPDATE SET config=excluded.config",
            params![module, id, config.to_string()],
        )
        .map_err(internal)?;
    } else {
        tx.execute(
            "DELETE FROM janitor_overrides WHERE module=?1 AND id=?2",
            params![module, id],
        )
        .map_err(internal)?;
    }
    let value = manifest(app, &tx, descriptor, None)?;
    tx.commit().map_err(internal)?;
    Ok(Json(value))
}
