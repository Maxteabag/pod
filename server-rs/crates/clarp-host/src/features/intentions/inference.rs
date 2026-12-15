//! Resolve residency and transport before sending chat content.

use std::time::Duration;

use clarp_protocol::module_policy::{JanitorConfig, ModulePolicy, Tier};
use serde_json::{Value, json};

use crate::edge::App;
use crate::fleet::AgentRecord;

pub(super) enum Failure {
    Skipped(&'static str),
    Error(&'static str, Option<u64>),
}

type Answer = Result<(Value, Option<u64>), Failure>;

fn profile_tier(profile: &clarp_org::ModelProfile) -> Tier {
    if profile.local_only {
        Tier::Local
    } else {
        profile
            .residency
            .filter(|t| *t != Tier::Local)
            .unwrap_or(Tier::Global)
    }
}

fn eligible(tier: Tier, ceiling: Tier, policy: &ModulePolicy) -> bool {
    tier <= ceiling && policy.permits_tier(tier)
}

pub(super) async fn evaluate(
    app: &App,
    chat: &AgentRecord,
    cfg: &JanitorConfig,
    policy: &ModulePolicy,
    input: &Value,
) -> Answer {
    if chat.bound() {
        return Err(Failure::Skipped("private_provider_binding"));
    }
    if super::super::package_control::managed(app) {
        let gateway = app.org.gateway(&app.config.gateway);
        let classification = app.org.bundle().map(|b| b.effective_classification);
        let organization_ceiling = if classification.as_deref() == Some("confidential_local") {
            Tier::Local
        } else {
            Tier::Global
        };
        let chat_ceiling = if chat.backend == clarp_backend::gateway::ID {
            let model = if chat.model.trim().is_empty() {
                gateway.default_profile_id().unwrap_or("")
            } else {
                chat.model.as_str()
            };
            let mut matches = gateway.profiles.iter().filter(|p| p.id == model);
            match (matches.next(), matches.next()) {
                (Some(profile), None) => profile_tier(profile),
                _ => Tier::Local,
            }
        } else {
            Tier::Local
        };
        let ceiling = chat_ceiling.min(organization_ceiling).min(cfg.tier);
        let profile = gateway
            .profiles
            .iter()
            .filter(|p| eligible(profile_tier(p), ceiling, policy))
            .filter(|p| cfg.model.is_empty() || cfg.model == p.id)
            .max_by_key(|p| (profile_tier(p), p.default))
            .ok_or(Failure::Skipped("no_eligible_tier_model"))?;
        let base = std::env::var("POD_ORG_GATEWAY_URL")
            .ok()
            .and_then(|url| crate::org::org_base(&url))
            .ok_or(Failure::Skipped("org_gateway_unavailable"))?;
        let key = std::env::var("POD_ORG_GATEWAY_TOKEN")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .ok_or(Failure::Skipped("org_gateway_unavailable"))?;
        let tier = profile_tier(profile);
        return post(
            base,
            Some(key),
            profile.id.clone(),
            Some((tier, ceiling)),
            cfg,
            input,
        )
        .await;
    }

    if let Ok(base) = std::env::var("POD_JANITOR_LOCAL_URL") {
        let url = url::Url::parse(&base)
            .ok()
            .filter(|u| {
                u.host_str().is_some_and(|h| h == "localhost")
                    || matches!(u.host(), Some(url::Host::Ipv4(ip)) if ip.is_loopback())
                    || matches!(u.host(), Some(url::Host::Ipv6(ip)) if ip.is_loopback())
            })
            .and_then(|url| crate::org::org_base(url.as_str()))
            .ok_or(Failure::Skipped("invalid_personal_local_provider"))?;
        let model = if cfg.model.is_empty() {
            std::env::var("POD_JANITOR_LOCAL_MODEL")
                .ok()
                .filter(|s| !s.is_empty())
                .ok_or(Failure::Skipped("no_personal_local_model"))?
        } else {
            cfg.model.clone()
        };
        return post(url, None, model, None, cfg, input).await;
    }
    let restricted_profile = chat.backend == clarp_backend::gateway::ID
        && app
            .org
            .gateway(&app.config.gateway)
            .profiles
            .iter()
            .find(|profile| profile.id == chat.model)
            .is_none_or(|profile| profile_tier(profile) < Tier::Global);
    if cfg.tier != Tier::Global || !chat.speaks_to_cloud() || restricted_profile {
        return Err(Failure::Skipped("no_eligible_personal_provider"));
    }
    if let Ok(base) = std::env::var("POD_JANITOR_API_URL") {
        let url =
            crate::org::org_base(&base).ok_or(Failure::Skipped("invalid_personal_api_provider"))?;
        let key = std::env::var("POD_JANITOR_API_TOKEN")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .ok_or(Failure::Skipped("no_personal_api_credential"))?;
        let model = if cfg.model.is_empty() {
            std::env::var("POD_JANITOR_API_MODEL")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .ok_or(Failure::Skipped("no_personal_api_model"))?
        } else {
            cfg.model.clone()
        };
        return post(url, Some(key), model, None, cfg, input).await;
    }
    subscription(cfg, input).await
}

async fn post(
    base: String,
    key: Option<String>,
    model: String,
    residency: Option<(Tier, Tier)>,
    cfg: &JanitorConfig,
    input: &Value,
) -> Answer {
    let body = json!({
        "model":model, "stream":false, "response_format":{"type":"json_object"},
        "messages":[{"role":"system","content":cfg.prompt},{"role":"user","content":input.to_string()}],
    });
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(25)))
            .build()
            .into();
        let root = base.strip_suffix("/v1").unwrap_or(&base);
        let mut request = agent.post(format!("{root}/v1/chat/completions"));
        if let Some(key) = key {
            request = request.header("Authorization", format!("Bearer {key}"));
        }
        if let Some((tier, ceiling)) = residency {
            let header = |t| match t {
                Tier::Local => "local",
                Tier::Eu => "eu",
                Tier::Global => "global",
            };
            request = request
                .header("X-Pod-Module-Id", "intentions")
                .header("X-Pod-Janitor-Id", "capture")
                .header("X-Pod-Janitor-Tier", header(tier))
                .header("X-Pod-Janitor-Ceiling", header(ceiling));
        }
        let mut response = request
            .send_json(body)
            .map_err(|_| Failure::Error("gateway_request_failed", None))?;
        let raw: Value = response
            .body_mut()
            .with_config()
            .limit(128 * 1024)
            .read_json()
            .map_err(|_| Failure::Error("gateway_response_invalid", None))?;
        let usage = &raw["usage"];
        let tokens = usage["total_tokens"].as_u64().or_else(|| {
            usage["prompt_tokens"]
                .as_u64()?
                .checked_add(usage["completion_tokens"].as_u64()?)
        });
        let verdict = raw
            .pointer("/choices/0/message/content")
            .and_then(Value::as_str)
            .and_then(|text| serde_json::from_str(text).ok())
            .ok_or(Failure::Error("janitor_action_invalid", tokens))?;
        Ok((verdict, tokens))
    })
    .await
    .unwrap_or(Err(Failure::Error("gateway_task_failed", None)))
}

/// Use only a configured Codex subscription home. Pin bearer auth to ChatGPT,
/// clear ambient provider credentials, and ignore that home's model routing.
async fn subscription(cfg: &JanitorConfig, input: &Value) -> Answer {
    use tokio::io::AsyncWriteExt;

    let home = std::env::var_os("POD_JANITOR_CODEX_SUBSCRIPTION_HOME")
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or(Failure::Skipped("no_personal_subscription_lane"))?;
    let bytes = std::fs::read(home.join("auth.json"))
        .map_err(|_| Failure::Skipped("subscription_auth_unavailable"))?;
    let auth: Value = serde_json::from_slice(&bytes)
        .map_err(|_| Failure::Skipped("subscription_auth_unavailable"))?;
    if auth["auth_mode"] != "chatgpt" || auth["OPENAI_API_KEY"].is_string() {
        return Err(Failure::Skipped("subscription_auth_required"));
    }
    let mut command = tokio::process::Command::new("codex");
    command
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("CODEX_HOME", &home)
        .env("HOME", &home)
        .current_dir(&home)
        .kill_on_drop(true)
        .args([
            "exec",
            "--ignore-user-config",
            "--ignore-rules",
            "--ephemeral",
            "--skip-git-repo-check",
            "--sandbox",
            "read-only",
            "--json",
            "-c",
            "model_provider=\"openai\"",
            "-c",
            "forced_login_method=\"chatgpt\"",
            "--disable",
            "shell_tool",
        ]);
    if !cfg.model.is_empty() {
        command.arg("--model").arg(&cfg.model);
    }
    let payload = format!("{}\n\nChat data:\n{input}", cfg.prompt);
    let result = tokio::time::timeout(Duration::from_secs(40), async {
        let mut child = command
            .arg("-")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok()?;
        let mut stdin = child.stdin.take()?;
        stdin.write_all(payload.as_bytes()).await.ok()?;
        drop(stdin);
        child.wait_with_output().await.ok()
    })
    .await
    .ok()
    .flatten()
    .ok_or(Failure::Error("subscription_cli_failed", None))?;
    let mut tokens = None;
    let mut verdict = None;
    for event in String::from_utf8_lossy(&result.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
    {
        if event["type"] == "turn.completed" {
            tokens = event["usage"]["input_tokens"]
                .as_u64()
                .and_then(|n| n.checked_add(event["usage"]["output_tokens"].as_u64()?));
        }
        if event["type"] == "item.completed" && event["item"]["type"] == "agent_message" {
            verdict = event["item"]["text"]
                .as_str()
                .and_then(|s| serde_json::from_str(s).ok());
        }
    }
    verdict
        .filter(|_| result.status.success())
        .map(|v| (v, tokens))
        .ok_or(Failure::Error("subscription_action_invalid", tokens))
}
