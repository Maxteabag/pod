//! Project the built-in keeper's existing settings and runs onto the module catalogue.

use axum::http::StatusCode;
use clarp_feature_sdk::nutrition::JanitorSpec;
use clarp_kernel::goals::keeper::{self, ROLE};
use clarp_kernel::janitors::{self, Refused};
use clarp_protocol::module_policy::{Hook, JanitorConfig, Management, ModulePolicy, Tier};
use serde_json::{Value, json};

use super::super::package_control::{internal, policy, token_count};
use crate::edge::{ApiError, App};

pub(crate) const SPEC: JanitorSpec = JanitorSpec {
    id: "goal_keeper",
    name: "Goal keeper",
    description: "Keep active goals current from what their agents do. Ask you when a quiet goal needs your decision.",
    scope: "active_goals",
    hook: Hook::Interval,
    debounce_seconds: 300,
    interval_seconds: 15,
    idle_threshold_seconds: 0,
    prompt: keeper::SYSTEM,
    estimated_context_tokens: 1_500,
    estimated_calls_per_active_agent_day: 12,
    editable_fields: &[],
    default_tier: None,
};

pub(crate) fn policy_for(app: &App) -> Result<ModulePolicy, ApiError> {
    policy(app, "goals")
}

fn factory(backend: &Value, interval: u64) -> JanitorConfig {
    let mut cfg = SPEC.config();
    cfg.enabled = false;
    cfg.interval_seconds = interval;
    if let Ok(template) = janitors::template(ROLE)
        && (backend.is_null()
            || backend == &template["recommended_backend"]
            || backend.as_str().map(clarp_backend::canonical_id)
                == template["recommended_backend"]
                    .as_str()
                    .map(clarp_backend::canonical_id))
    {
        cfg.model = template["recommended_model"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
    }
    cfg
}

fn default_config(shown: &Value, interval: u64, policy: &ModulePolicy) -> JanitorConfig {
    let mut cfg = factory(&shown["backend"], interval);
    if let Some(default) = policy.janitor_defaults.get(SPEC.id) {
        cfg.enabled = default.enabled;
        cfg.model.clone_from(&default.model);
        cfg.debounce_seconds = default.debounce_seconds.min(300);
        cfg.interval_seconds = default.interval_seconds.clamp(1, 86_400);
    }
    cfg
}

fn configured_interval(shown: &Value) -> Option<u64> {
    shown["configured_option_keys"]
        .as_array()?
        .iter()
        .any(|key| key == "interval_seconds")
        .then(|| shown["options"]["interval_seconds"].as_u64())
        .flatten()
}

pub(crate) fn effective(
    shown: &Value,
    interval: u64,
    policy: &ModulePolicy,
) -> (JanitorConfig, JanitorConfig) {
    let default = default_config(shown, interval, policy);
    let mut cfg = default.clone();
    let locked = |field| policy.locked_fields.contains(field);
    if shown.is_object() {
        cfg.enabled = shown["enabled"] == true && (!locked("enabled") || default.enabled);
        if !locked("model") {
            cfg.model = shown["model"].as_str().unwrap_or_default().to_owned();
        }
        if !locked("debounce_seconds") {
            cfg.debounce_seconds = keeper::watch(shown).fold_ms.max(0) as u64 / 1000;
        }
        if !locked("interval_seconds") {
            cfg.interval_seconds = configured_interval(shown).unwrap_or(interval);
        }
    }
    cfg.enabled &= permits(policy);
    (default, cfg)
}

fn local_only(app: &App) -> bool {
    app.org
        .host()
        .bundle()
        .is_some_and(|bundle| bundle.effective_classification == "confidential_local")
}

pub(crate) fn runtime_policy(app: &App) -> Option<ModulePolicy> {
    let policy = policy_for(app).ok()?;
    (permits(&policy) && !local_only(app)).then_some(policy)
}

pub(crate) fn permits(policy: &ModulePolicy) -> bool {
    policy.management != Management::OrgBlocked
        && policy.permits_tier(Tier::Global)
        && policy
            .janitor_defaults
            .get(SPEC.id)
            .is_none_or(|cfg| cfg.tier == Tier::Global)
}

pub(crate) fn interval_override(
    shown: &Value,
    cfg: &JanitorConfig,
    policy: &ModulePolicy,
) -> Option<u64> {
    if policy.locked_fields.contains("interval_seconds") {
        Some(cfg.interval_seconds)
    } else {
        configured_interval(shown)
    }
}

pub(crate) fn base_seconds(app: &App) -> u64 {
    app.config
        .goals_kept_every_ms
        .div_ceil(1000)
        .clamp(1, 86_400)
}

pub(in crate::features) async fn manifest(app: &App) -> Result<Value, ApiError> {
    let (shown, runs) = app
        .janitors
        .read(app, |book, world, now| {
            let Some(id) = janitors::own_id(ROLE) else {
                return Default::default();
            };
            (
                book.shown(id, world, now).unwrap_or_default(),
                book.runs_of(id, 100, world).unwrap_or_default(),
            )
        })
        .await
        .map_err(|e| internal(e.0))?;
    let policy_result = policy_for(app);
    let policy = policy_result.as_ref().ok().cloned().unwrap_or_default();
    let (default, mut current) = effective(&shown, base_seconds(app), &policy);
    current.enabled &= app.features.has("goals") && runtime_policy(app).is_some();
    let estimated = SPEC.estimated_context_tokens + token_count(SPEC.prompt)? as u64;
    let since = app.clock.now_ms() - 86_400_000;
    let mut runs_count = 0;
    let mut skipped = 0;
    let mut used_count = 0;
    let mut used_total = 0_u64;
    let mut used_today = 0_u64;
    let mut logs = Vec::new();
    for run in runs {
        let started = run["started_at"]
            .as_i64()
            .or_else(|| run["claimed_at"].as_i64())
            .or_else(|| run["created_at"].as_i64())
            .unwrap_or_default();
        let finished = run["finished_at"].as_i64();
        let tokens = run["demand_result"]["tokens_used"].as_u64();
        let skipped_run = run["demand_result"]["all_skipped"] == true;
        if skipped_run {
            skipped += 1;
        } else if finished.is_some() {
            runs_count += 1;
            if let Some(tokens) = tokens {
                used_count += 1;
                used_total = used_total.saturating_add(tokens);
            }
        }
        if finished.is_some_and(|at| at >= since) {
            used_today = used_today.saturating_add(tokens.unwrap_or_default());
        }
        if logs.len() < 25 {
            logs.push(json!({
                "timestamp_ms": started,
                "outcome": if skipped_run { "skipped" } else { run["status"].as_str().unwrap_or_default() },
                "tokens_used": tokens,
                "latency_ms": finished.map_or(0, |at| at.saturating_sub(started).max(0)),
                "reason": run["error"].as_str().filter(|error| !error.is_empty())
                    .or_else(|| run["activity_summary"].as_str().filter(|summary| !summary.is_empty())),
            }));
        }
    }
    Ok(json!({
        "id": SPEC.id, "name": SPEC.name, "description": SPEC.description,
        "hook": {
            "kind": SPEC.hook, "description": "Check for settled turns, goal activity and scheduled sweeps",
            "scope": SPEC.scope, "debounce_seconds": current.debounce_seconds,
            "interval_seconds": current.interval_seconds,
        },
        "execution_mode": "personal_subscription_or_explicit_provider",
        "backend": shown["backend"],
        "editable_fields": ["enabled", "model", "interval_seconds", "debounce_seconds"],
        "customized": current != default, "default_config": default, "current_config": current,
        "token_budget": {
            "estimated_tokens_per_call": estimated,
            "estimated_tokens_per_active_agent_day": estimated * SPEC.estimated_calls_per_active_agent_day,
            "observed_runs": runs_count, "observed_skipped_zero_token": skipped,
            "observed_avg_tokens": (used_count != 0).then_some(used_total as f64 / used_count as f64),
            "observed_tokens_24h": used_today,
        },
        "run_log": logs,
    }))
}

pub(crate) fn legacy_policy(
    app: &App,
    action: &str,
    asked: &serde_json::Map<String, Value>,
) -> Result<(), Refused> {
    // A pause must remain available if the runtime is disallowed or policy is unavailable.
    let policy = policy_for(app).map_err(|_| {
        Refused::new(
            503,
            "janitor_policy_unavailable",
            "Organization module policy is unavailable",
        )
    });
    if action == "enabled"
        && asked.get("enabled") == Some(&Value::Bool(false))
        && policy.as_ref().map_or(true, |p| {
            !p.locked_fields.contains("enabled")
                || !p
                    .janitor_defaults
                    .get(SPEC.id)
                    .is_some_and(|cfg| cfg.enabled)
        })
    {
        return Ok(());
    }
    let policy = policy?;
    let locked = |field| policy.locked_fields.contains(field);
    let prevented = match action {
        "enabled" => locked("enabled") || runtime_policy(app).is_none(),
        "configure" => {
            (locked("model") && (asked.contains_key("model") || asked.contains_key("backend")))
                || (locked("debounce_seconds") && asked.contains_key("attachments"))
                || (locked("interval_seconds")
                    && asked
                        .get("options")
                        .is_some_and(|opts| opts.get("interval_seconds").is_some()))
        }
        "reset-defaults" => ["model", "debounce_seconds", "interval_seconds", "enabled"]
            .into_iter()
            .any(locked),
        _ => false,
    };
    if prevented {
        return Err(Refused::new(
            403,
            "janitor_policy_locked",
            "The organization locks this setting",
        ));
    }
    Ok(())
}

fn settings_patch(
    body: Option<Value>,
    shown: &Value,
    interval: u64,
    policy: &ModulePolicy,
) -> Result<(Value, JanitorConfig), Refused> {
    let (default, current) = effective(shown, interval, policy);
    let invalid = || Refused::new(400, "invalid_janitor", "Invalid Goal keeper settings");
    let Some(body) = body else {
        return Ok((
            json!({ "enabled": default.enabled, "model": default.model,
            "interval_seconds": default.interval_seconds, "debounce_seconds": default.debounce_seconds }),
            default,
        ));
    };
    let patch = body.as_object().ok_or_else(invalid)?;
    let mut proposed = json!(current);
    for (field, value) in patch {
        if policy.locked_fields.contains(field) {
            return Err(Refused::new(
                403,
                "janitor_policy_locked",
                "The organization locks this setting",
            ));
        }
        if !matches!(
            field.as_str(),
            "enabled" | "model" | "interval_seconds" | "debounce_seconds"
        ) {
            return Err(invalid());
        }
        proposed[field] = value.clone();
    }
    let proposed: JanitorConfig = serde_json::from_value(proposed).map_err(|_| invalid())?;
    if proposed.model.len() > 160
        || proposed.debounce_seconds > 300
        || !(1..=86_400).contains(&proposed.interval_seconds)
    {
        return Err(invalid());
    }
    Ok((body, proposed))
}

pub(in crate::features) async fn update(app: &App, body: Option<Value>) -> Result<(), ApiError> {
    let id = janitors::own_id(ROLE).ok_or_else(|| internal("Goal keeper ID"))?;
    let update = app
        .janitors
        .change(app, id, |book, world, now| {
            let p = policy_for(app).map_err(|_| {
                Refused::new(
                    503,
                    "janitor_policy_unavailable",
                    "Organization module policy is unavailable",
                )
            })?;
            if p.management == Management::OrgBlocked {
                return Err(Refused::new(
                    403,
                    "janitor_policy_locked",
                    "The organization blocks this module",
                ));
            }
            let mut shown = book.shown(id, world, now)?;
            let original_enabled = shown["enabled"] == true;
            let (patch, cfg) = settings_patch(body, &shown, base_seconds(app), &p)?;
            if cfg.enabled && (!permits(&p) || local_only(app)) {
                return Err(Refused::new(
                    403,
                    "janitor_policy_tier",
                    "The organization does not allow the keeper's provider tier",
                ));
            }
            let mut asked = serde_json::Map::new();
            if let Some(model) = patch.get("model") {
                asked.insert("model".into(), model.clone());
            }
            if let Some(interval) = patch.get("interval_seconds") {
                asked.insert("options".into(), json!({ "interval_seconds": interval }));
            }
            if let Some(debounce) = patch.get("debounce_seconds") {
                let mut attachments = shown["attachments"].clone();
                if let Some(attachments) = attachments.as_array_mut() {
                    for attachment in attachments {
                        if attachment["trigger_id"] == "agent-work-completed" {
                            attachment["config"]["coalesce_seconds"] = debounce.clone();
                        }
                    }
                }
                asked.insert("attachments".into(), attachments);
            }
            let effects = if asked.is_empty() {
                Vec::new()
            } else {
                let effects = book.configure(id, &shown["revision"], &asked, world, now)?;
                shown = book.shown(id, world, now)?;
                effects
            };
            let enabled = patch
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(original_enabled && cfg.enabled);
            book.set_enabled(id, &shown["revision"], enabled, world, now)?;
            Ok(effects)
        })
        .await
        .map_err(|e| internal(e.0))?;
    update.map_err(|e| {
        ApiError::new(
            StatusCode::from_u16(e.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            &e.message,
        )
    })?;
    crate::janitors::changed(app);
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn goal_keeper_module_policy_locks_and_reset_use_signed_defaults() {
        let shown = json!({"enabled": true, "model": "configured"});
        let mut p = ModulePolicy::default();
        let mut default = factory(&Value::Null, 15);
        default.model = "org-model".into();
        default.interval_seconds = 60;
        p.janitor_defaults.insert(SPEC.id.into(), default);
        p.locked_fields.insert("model".into());
        let (_, current) = effective(&shown, 15, &p);
        assert_eq!(current.model, "org-model");
        assert!(current.enabled);
        assert_eq!(
            settings_patch(Some(json!({"model":"custom"})), &shown, 15, &p)
                .unwrap_err()
                .status,
            403
        );
        let (_, reset) = settings_patch(None, &shown, 15, &p).unwrap();
        assert_eq!(reset.interval_seconds, 60);
        assert!(!reset.enabled);
        p.allowed_tiers = Some([Tier::Local].into());
        assert!(!effective(&shown, 15, &p).1.enabled);
    }

    #[tokio::test]
    async fn goal_keeper_module_policy_is_enforced_by_both_routes() {
        use axum::{body::Body, extract::ConnectInfo, http::Request};
        use std::net::SocketAddr;
        use std::sync::Arc;
        use tower::ServiceExt;

        let place = crate::unkept::at_the_port::place("keeper-module-policy");
        let mut app = place.app().await;
        Arc::make_mut(&mut app.config).auth_token = "modules-owner-token".to_owned();
        crate::janitors::install(&app, &[ROLE.to_owned()])
            .await
            .unwrap();
        let default = factory(&Value::Null, 15);
        let mut policy = ModulePolicy::default();
        policy.janitor_defaults.insert(
            SPEC.id.into(),
            JanitorConfig {
                interval_seconds: 60,
                ..default
            },
        );
        policy.locked_fields.insert("interval_seconds".into());
        app.org.host().set_verified(
            serde_json::from_value(json!({
                "org_id":"org_test","user_id":"usr_test","groups":[],
                "signature":"verified-fixture","revision":1,"issued_at":1,
                "effective_classification":"internal", "modules":{"goals":policy}
            }))
            .unwrap(),
        );
        let router = crate::edge::router(app);
        let send = |verb: &str, path: &str, data: Value| {
            let bytes = serde_json::to_vec(&data).unwrap();
            router.clone().oneshot(
                Request::builder()
                    .method(verb)
                    .uri(path)
                    .header("host", "127.0.0.1:7690")
                    .header("authorization", "Bearer modules-owner-token")
                    .header("content-type", "application/json")
                    .header("content-length", bytes.len())
                    .extension(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 54321))))
                    .body(Body::from(bytes))
                    .unwrap(),
            )
        };
        let path = "/modules/goals/janitors/goal_keeper";
        let reply = send("PATCH", path, json!({"interval_seconds":45}))
            .await
            .unwrap();
        assert_eq!(reply.status(), StatusCode::FORBIDDEN);
        let reply = send(
            "POST",
            "/janitors/clarp-goal-keeper/configure",
            json!({"options":{"interval_seconds":45}}),
        )
        .await
        .unwrap();
        assert_eq!(reply.status(), StatusCode::FORBIDDEN);
        let reply = send("POST", &format!("{path}/reset"), Value::Null)
            .await
            .unwrap();
        assert_eq!(reply.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(reply.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            body["janitors"][0]["current_config"]["interval_seconds"],
            60
        );
    }
}
