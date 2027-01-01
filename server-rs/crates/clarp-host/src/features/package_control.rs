//! Owner-facing module catalogue and persisted janitor settings.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use axum::extract::{Path as RoutePath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, patch, post};
use axum::{Extension, Json, Router};
use clarp_feature_sdk::FeatureDescriptor;
use clarp_feature_sdk::nutrition::JanitorSpec;
use clarp_protocol::module_policy::{Hook, JanitorConfig, Management, ModulePolicy};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};

pub(super) use super::module_store::record;
use super::module_store::{db, settled};
use super::recordings::review;
use super::{CATALOG_DESCRIPTORS, goals::module_janitor};
use crate::bound_privacy::LeftOut;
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

/// Who changes a module: the owner, or an agent in its own name on a Host that no organization
/// manages.
pub(super) async fn may_change(
    app: &App,
    by: &Principal,
    headers: &HeaderMap,
    what: &str,
) -> Result<(), ApiError> {
    let owner = by.connector_owner(app);
    crate::controls::owner_or_agent(app, by, headers, what, owner, needs_the_owner).await?;
    Ok(())
}

fn needs_the_owner() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        "Module settings require the owner of this computer",
    )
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
    let bundle = app.org.host().bundle();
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
    // What was saved lies over the defaults of now: a field that is not in it was never chosen.
    let saved: Map<String, Value> = serde_json::from_str(&saved).map_err(internal)?;
    let mut current = serde_json::to_value(&default).map_err(internal)?;
    for (field, value) in saved {
        if !policy.locked_fields.contains(&field) {
            current[field] = value;
        }
    }
    let mut current: JanitorConfig = serde_json::from_value(current).map_err(internal)?;
    if !policy.permits_tier(current.tier) {
        current.tier = default.tier;
    }
    Ok((default, current))
}

/// What is saved of a janitor's settings. One that says which it has keeps only those that differ
/// from the defaults, so that a later built-in prompt still reaches an owner who only chose a
/// model. The others are saved whole, as a Host of before reads them.
fn chosen(spec: JanitorSpec, config: &Value, default: &JanitorConfig) -> Result<String, ApiError> {
    if spec.editable_fields.is_empty() {
        return Ok(config.to_string());
    }
    let default = serde_json::to_value(default).map_err(internal)?;
    let fields = config.as_object().into_iter().flatten();
    let differ = fields.filter(|(field, value)| default.get(field) != Some(value));
    Ok(json!(differ.collect::<BTreeMap<_, _>>()).to_string())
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

pub(super) fn token_count(content: &str) -> Result<usize, ApiError> {
    static TOKENIZER_INSTANCE: OnceLock<Result<tiktoken_rs::CoreBPE, String>> = OnceLock::new();
    let bpe =
        TOKENIZER_INSTANCE.get_or_init(|| tiktoken_rs::cl100k_base().map_err(|e| e.to_string()));
    let bpe = bpe.as_ref().map_err(internal)?;
    Ok(bpe.encode_ordinary(content).len())
}

pub(super) fn prompt_override(value: &Value, default: &str) -> Result<Option<String>, ApiError> {
    if value.is_null() || value == default {
        return Ok(None);
    }
    let text = value
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| ApiError::new(StatusCode::BAD_REQUEST, "Invalid instructions"))?;
    Ok(Some(text.to_owned()))
}
pub(super) fn prompt_status(row: &mut Value, default: &str, current: &str, base: Option<&str>) {
    let latest = review::model::revision(default);
    row["prompt_customized"] = json!(current != default);
    row["new_default_available"] = json!(base.is_some_and(|b| b != latest) && current != default);
    row["default_revision"] = json!(latest);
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
        let mut row = json!({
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
        });
        if !spec.editable_fields.is_empty() {
            row["editable_fields"] = json!(spec.editable_fields);
        }
        if spec.id == review::NAME {
            let base: Option<String> = db
                .query_row(
                    "SELECT revision FROM prompt_bases WHERE module=? AND id=?",
                    params![d.id(), spec.id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(internal)?;
            prompt_status(&mut row, &default.prompt, &current.prompt, base.as_deref());
        }
        janitors.push(row);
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

pub(crate) fn managed(app: &App) -> bool {
    app.config.org_url.is_some()
        || std::env::var("POD_HOST_MODE").as_deref() == Ok("managed")
        || app.org.host().gateway(&app.config.gateway).host_mode == HostMode::Managed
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

/// Who reads the modules: the owner, and an agent (feature `agent_expanded_capabilities`).
fn may_look(app: &App, by: &Principal) -> Result<(), ApiError> {
    if *by == Principal::Tools || by.connector_owner(app) {
        return Ok(());
    }
    Err(needs_the_owner())
}

/// Why a janitor of a module ran as it did can name what a chat said, and a run names no chat:
/// left out where there is an agent this reader may not read.
fn without_reasons(manifest: &mut Value, out: &LeftOut) {
    if !out.anything() {
        return;
    }
    for janitor in manifest["janitors"].as_array_mut().into_iter().flatten() {
        for run in janitor["run_log"].as_array_mut().into_iter().flatten() {
            run["reason"] = Value::Null;
        }
    }
}

pub(super) async fn list(
    State(app): State<App>,
    Extension(by): Extension<Principal>,
    Extension(out): Extension<LeftOut>,
) -> Result<Json<Value>, ApiError> {
    may_look(&app, &by)?;
    let keeper = module_janitor::manifest(&app).await?;
    settled(&app).await;
    let db = db(&app.config.data_dir).map_err(internal)?;
    let mut rows = CATALOG_DESCRIPTORS
        .iter()
        .map(|d| manifest(&app, &db, d, Some(&keeper)))
        .collect::<Result<Vec<_>, _>>()?;
    for row in &mut rows {
        without_reasons(row, &out);
    }
    Ok(Json(json!({"modules":rows})))
}

async fn one(
    State(app): State<App>,
    Extension(by): Extension<Principal>,
    Extension(out): Extension<LeftOut>,
    RoutePath(id): RoutePath<String>,
) -> Result<Json<Value>, ApiError> {
    may_look(&app, &by)?;
    let d = descriptor(&id)?;
    let keeper = if d.module == Module::Goals {
        Some(module_janitor::manifest(&app).await?)
    } else {
        None
    };
    settled(&app).await;
    let db = db(&app.config.data_dir).map_err(internal)?;
    let mut row = manifest(&app, &db, d, keeper.as_ref())?;
    without_reasons(&mut row, &out);
    Ok(Json(row))
}

async fn enable(
    State(app): State<App>,
    Extension(by): Extension<Principal>,
    headers: HeaderMap,
    RoutePath(id): RoutePath<String>,
) -> Result<Json<Value>, ApiError> {
    may_change(&app, &by, &headers, &format!("enable module {id}")).await?;
    toggle(&app, &id, true).await
}

async fn disable(
    State(app): State<App>,
    Extension(by): Extension<Principal>,
    headers: HeaderMap,
    RoutePath(id): RoutePath<String>,
) -> Result<Json<Value>, ApiError> {
    may_change(&app, &by, &headers, &format!("disable module {id}")).await?;
    toggle(&app, &id, false).await
}

async fn toggle(app: &App, id: &str, enabled: bool) -> Result<Json<Value>, ApiError> {
    let d = descriptor(id)?;
    let keeper = if d.module == Module::Goals {
        Some(module_janitor::manifest(app).await?)
    } else {
        None
    };
    settled(app).await;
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
        && config.effort.len() <= 64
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
    may_change(
        &app,
        &by,
        &headers,
        &format!("module janitor {module}/{id}"),
    )
    .await?;
    if module == "goals" {
        return update_goal(&app, &id, Some(body)).await;
    }
    settled(&app).await;
    update(&app, &module, &id, Some(body))
}

async fn edit_goal(
    State(app): State<App>,
    Extension(by): Extension<Principal>,
    headers: HeaderMap,
    RoutePath((module, id)): RoutePath<(String, String)>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    may_change(
        &app,
        &by,
        &headers,
        &format!("module janitor {module}/{id}"),
    )
    .await?;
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
    may_change(
        &app,
        &by,
        &headers,
        &format!("module janitor {module}/{id}"),
    )
    .await?;
    if module == "goals" {
        return update_goal(&app, &id, None).await;
    }
    settled(&app).await;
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
        let (default, current) = effective(&tx, &p, module, spec)?;
        let mut config = serde_json::to_value(&current).map_err(internal)?;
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
            if !spec.edits(field) && config.get(field) != Some(value) {
                return Err(ApiError::new(
                    StatusCode::BAD_REQUEST,
                    format!("This janitor has no setting {field}"),
                ));
            }
            if id == review::NAME && field == "prompt" {
                config[field] = json!(
                    prompt_override(value, &default.prompt)?
                        .unwrap_or_else(|| default.prompt.clone())
                );
                if config[field] == default.prompt {
                    tx.execute(
                        "DELETE FROM prompt_bases WHERE module=? AND id=?",
                        params![module, id],
                    )
                    .map_err(internal)?;
                } else if config[field] != current.prompt {
                    tx.execute(
                        "INSERT OR IGNORE INTO prompt_bases VALUES(?,?,?)",
                        params![module, id, review::model::revision(&default.prompt)],
                    )
                    .map_err(internal)?;
                }
            } else {
                config[field] = value.clone();
            }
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
            params![module, id, chosen(spec, &config, &default)?],
        )
        .map_err(internal)?;
    } else {
        if id == review::NAME {
            tx.execute(
                "DELETE FROM prompt_bases WHERE module=? AND id=?",
                params![module, id],
            )
            .map_err(internal)?;
        }
        tx.execute(
            "DELETE FROM janitor_overrides WHERE module=?1 AND id=?2",
            params![module, id],
        )
        .map_err(internal)?;
    }
    let value = manifest(app, &tx, descriptor, None)?;
    tx.commit().map_err(internal)?;
    if id == review::NAME {
        review::wake(app);
    }
    Ok(Json(value))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    /// What the settings are once `config` was saved under `spec` and the Host then has `later`.
    fn after_an_update(spec: JanitorSpec, config: &JanitorConfig, later: JanitorSpec) -> Value {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE janitor_overrides (module TEXT, id TEXT, config TEXT);")
            .unwrap();
        let saved = chosen(spec, &json!(config), &spec.config()).unwrap();
        db.execute(
            "INSERT INTO janitor_overrides VALUES ('m', ?1, ?2)",
            [spec.id, saved.as_str()],
        )
        .unwrap();
        let (_, current) = effective(&db, &ModulePolicy::default(), "m", later).unwrap();
        json!(current)
    }

    #[test]
    fn a_built_in_prompt_nobody_changed_is_the_one_of_now() {
        let spec = super::super::packages::RECORDINGS.janitors[0];
        let later = JanitorSpec {
            prompt: "A later prompt.",
            ..spec
        };
        let mut config = spec.config();
        config.model = "gpt-5.5".into();
        let current = after_an_update(spec, &config, later);
        assert_eq!(current["prompt"], "A later prompt.");
        assert_eq!(current["model"], "gpt-5.5");
        config.prompt = "The owner's own.".into();
        let current = after_an_update(spec, &config, later);
        assert_eq!(current["prompt"], "The owner's own.");
    }
}
