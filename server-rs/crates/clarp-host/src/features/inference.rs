//! Resolve residency and transport before sending chat content.

use std::path::{Path, PathBuf};
use std::time::Duration;

use clarp_protocol::module_policy::{JanitorConfig, ModulePolicy, Tier};
use serde_json::{Value, json};

use crate::edge::App;
use crate::fleet::AgentRecord;

#[derive(Debug, PartialEq, Eq)]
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
    janitor: (&'static str, &'static str),
    chat: &AgentRecord,
    cfg: &JanitorConfig,
    policy: &ModulePolicy,
    input: &Value,
) -> Answer {
    evaluate_with_images(app, janitor, chat, cfg, policy, input, Vec::new()).await
}

pub(super) async fn evaluate_with_images(
    app: &App,
    janitor: (&'static str, &'static str),
    chat: &AgentRecord,
    cfg: &JanitorConfig,
    policy: &ModulePolicy,
    input: &Value,
    images: Vec<PathBuf>,
) -> Answer {
    if chat.bound() {
        return Err(Failure::Skipped("private_provider_binding"));
    }
    let root = app.config.data_dir.join("uploads");
    let session = chat.session.clone();
    let images = if janitor == ("intentions", "capture") {
        images
    } else {
        Vec::new()
    };
    // Resolve the provider and residency before touching any uploads.
    let content = || vision::content(input, &root, &session, &images);
    if super::package_control::managed(app) {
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
            janitor,
            base,
            Some(key),
            profile.id.clone(),
            Some((tier, ceiling)),
            cfg,
            content().await,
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
        return post(janitor, url, None, model, None, cfg, content().await).await;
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
        return post(janitor, url, Some(key), model, None, cfg, content().await).await;
    }
    let images = if !images.is_empty() {
        tokio::task::spawn_blocking(move || vision::prepare(&root, &session, images))
            .await
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    subscription(app, cfg, input, &images).await
}

fn parse_json_verdict(text: &str) -> Option<Value> {
    let text = text.trim();
    let text = if let Some(fenced) = text.strip_prefix("```") {
        let fenced = fenced.strip_suffix("```")?;
        fenced.strip_prefix("json").unwrap_or(fenced).trim()
    } else {
        text
    };
    let verdict: Value = serde_json::from_str(text).ok()?;
    verdict.is_object().then_some(verdict)
}

async fn post(
    janitor: (&'static str, &'static str),
    base: String,
    key: Option<String>,
    model: String,
    residency: Option<(Tier, Tier)>,
    cfg: &JanitorConfig,
    content: Value,
) -> Answer {
    let mut body = json!({
        "model":model, "stream":false, "response_format":{"type":"json_object"},
        "messages":[{"role":"system","content":cfg.prompt},{"role":"user"}],
    });
    body["messages"][1]["content"] = content;
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(25)))
            .build()
            .into();
        let root = base.strip_suffix("/v1").unwrap_or(&base);
        let mut request = agent
            .post(format!("{root}/v1/chat/completions"))
            .header("X-Pod-Module-Id", janitor.0)
            .header("X-Pod-Janitor-Id", janitor.1);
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
            .and_then(parse_json_verdict)
            .ok_or(Failure::Error("janitor_action_invalid", tokens))?;
        Ok((verdict, tokens))
    })
    .await
    .unwrap_or(Err(Failure::Error("gateway_task_failed", None)))
}

fn validate_subscription_auth(home: &Path) -> Result<(), Failure> {
    let bytes = std::fs::read(home.join("auth.json"))
        .map_err(|_| Failure::Skipped("subscription_auth_unavailable"))?;
    let auth: Value = serde_json::from_slice(&bytes)
        .map_err(|_| Failure::Skipped("subscription_auth_unavailable"))?;
    if auth["auth_mode"] != "chatgpt" || auth["OPENAI_API_KEY"].is_string() {
        return Err(Failure::Skipped("subscription_auth_required"));
    }
    Ok(())
}

fn resolve_codex_subscription_home() -> Result<PathBuf, Failure> {
    let unavailable = Failure::Skipped("no_personal_subscription_lane");
    if let Some(home) = std::env::var_os("POD_JANITOR_CODEX_SUBSCRIPTION_HOME") {
        let home = PathBuf::from(home);
        if !home.is_absolute() {
            return Err(unavailable);
        }
        validate_subscription_auth(&home)?;
        return Ok(home);
    }
    let home = crate::past::codex_home(&crate::config::home());
    if !home.is_absolute() {
        return Err(unavailable);
    }
    validate_subscription_auth(&home).map_err(|_| unavailable)?;
    Ok(home)
}

pub(super) fn has_personal_codex_subscription_lane() -> bool {
    resolve_codex_subscription_home().is_ok()
}

mod vision;

/// Pin bearer auth to ChatGPT, clear ambient provider credentials, and ignore
/// the subscription home's model routing.
async fn subscription(
    app: &App,
    cfg: &JanitorConfig,
    input: &Value,
    images: &[vision::Snapshot],
) -> Answer {
    use tokio::io::AsyncWriteExt;

    let home = resolve_codex_subscription_home()?;
    let model = cfg.model.trim();
    let model = if model.is_empty() {
        crate::models::default_for(app, "codex").await
    } else {
        Some(model.to_owned())
    };
    let program = clarp_backend::program("codex").unwrap_or_else(|| "codex".into());
    let new_command = || {
        let mut command = tokio::process::Command::new(&program);
        command
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("CODEX_HOME", &home)
            .env("HOME", &home)
            .current_dir(&home)
            .kill_on_drop(true);
        command
    };
    let mut command = new_command();
    command.args([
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
        "-c",
        "model_reasoning_effort=\"low\"",
        "--disable",
        "shell_tool",
    ]);
    if let Some(model) = model.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
        command.arg("--model").arg(model);
    }
    // A different installation may have an older CLI. Probe without chat
    // data and retain the grounded text exchange if image input is absent.
    if !images.is_empty()
        && let Ok(Ok(help)) = tokio::time::timeout(
            Duration::from_secs(5),
            new_command()
                .args(["exec", "--help"])
                .stdin(std::process::Stdio::null())
                .output(),
        )
        .await
        && help.status.success()
        && String::from_utf8_lossy(&help.stdout)
            .split_whitespace()
            .any(|arg| arg == "--image")
    {
        for image in images {
            command.arg("--image").arg(&image.path);
        }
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
            verdict = event["item"]["text"].as_str().and_then(parse_json_verdict);
        }
    }
    verdict
        .filter(|_| result.status.success())
        .map(|v| (v, tokens))
        .ok_or(Failure::Error("subscription_action_invalid", tokens))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn verdict_requires_a_json_object_and_accepts_optional_fences() {
        let expected = json!({"action": "ignore"});
        for text in [
            "  {\"action\": \"ignore\"}\n",
            "  ```json\n{\"action\": \"ignore\"}\n```  ",
            "```\r\n{\"action\": \"ignore\"}\r\n```",
        ] {
            assert_eq!(parse_json_verdict(text), Some(expected.clone()));
        }
        for text in ["invalid", "[]", "null", "```json\n[]\n```", "```json\n{}"] {
            assert_eq!(parse_json_verdict(text), None, "{text}");
        }
    }

    #[tokio::test]
    async fn subscription_uses_only_valid_chatgpt_homes_and_runs_codex() {
        const CASE: &str = "FIXTURE_INTENTIONS_SUBSCRIPTION_CASE";
        const GOOD_AUTH: &str = r#"{"auth_mode":"chatgpt","OPENAI_API_KEY":null}"#;
        let Ok(case) = std::env::var(CASE) else {
            // Give each child its own environment so parallel tests keep their original homes.
            for case in ["override", "relative", "codex_home", "default_home"] {
                let dir = std::env::temp_dir().join(format!(
                    "clarp-intentions-subscription-{}",
                    crate::ids::hex(6)
                ));
                fs::create_dir_all(dir.join("tmp")).unwrap();
                let mut cmd = clarp_sealed::command(
                    std::env::current_exe().unwrap(),
                    clarp_sealed::sealed(&[], &dir, &[], &[]),
                );
                cmd.args([
                    "--exact",
                    concat!(
                        module_path!(),
                        "::subscription_uses_only_valid_chatgpt_homes_and_runs_codex"
                    )
                    .strip_prefix("clarp_host::")
                    .unwrap(),
                ])
                .env(CASE, case)
                .env(clarp_backend::CODEX_PROGRAM_ENV, dir.join("fake-codex"))
                .env("OPENAI_API_KEY", "ambient-fixture-key");
                match case {
                    "override" => {
                        cmd.env("POD_JANITOR_CODEX_SUBSCRIPTION_HOME", dir.join("override"));
                    }
                    "relative" => {
                        cmd.env("POD_JANITOR_CODEX_SUBSCRIPTION_HOME", "override");
                    }
                    "codex_home" => {
                        cmd.env("CODEX_HOME", dir.join("codex_home"));
                    }
                    _ => {}
                }
                let output = cmd.arg("--format=terse").output().unwrap();
                fs::remove_dir_all(dir).unwrap();
                assert!(
                    output.status.success()
                        && String::from_utf8_lossy(&output.stdout).contains("1 passed;"),
                    "{case}: {}{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            return;
        };
        let host_home = crate::config::home();
        let fixture = host_home.parent().unwrap();
        let default_home = host_home.join(".codex");
        let unavailable = Failure::Skipped("no_personal_subscription_lane");
        if case != "default_home" {
            fs::create_dir_all(&default_home).unwrap();
            fs::write(default_home.join("auth.json"), GOOD_AUTH).unwrap();
        }
        if case == "relative" {
            assert_eq!(resolve_codex_subscription_home(), Err(unavailable));
            assert!(!has_personal_codex_subscription_lane());
            return;
        }
        let home = match case.as_str() {
            "override" | "codex_home" => fixture.join(&case),
            _ => default_home,
        };
        fs::create_dir_all(&home).unwrap();
        let auth = home.join("auth.json");
        let (unreadable, required) = if case == "override" {
            (
                "subscription_auth_unavailable",
                "subscription_auth_required",
            )
        } else {
            (
                "no_personal_subscription_lane",
                "no_personal_subscription_lane",
            )
        };
        assert_eq!(
            resolve_codex_subscription_home(),
            Err(Failure::Skipped(unreadable))
        );
        assert!(!has_personal_codex_subscription_lane());
        fs::write(&auth, "invalid JSON").unwrap();
        assert_eq!(
            resolve_codex_subscription_home(),
            Err(Failure::Skipped(unreadable))
        );
        for api_auth in [
            r#"{"auth_mode":"apikey","OPENAI_API_KEY":null}"#,
            r#"{"auth_mode":"chatgpt","OPENAI_API_KEY":"fixture-key"}"#,
        ] {
            fs::write(&auth, api_auth).unwrap();
            assert_eq!(
                resolve_codex_subscription_home(),
                Err(Failure::Skipped(required))
            );
            assert!(!has_personal_codex_subscription_lane());
        }
        fs::write(&auth, GOOD_AUTH).unwrap();
        assert_eq!(resolve_codex_subscription_home(), Ok(home.clone()));
        assert!(has_personal_codex_subscription_lane());
        if case != "codex_home" {
            return;
        }

        fs::write(home.join("config.toml"), "model = \"fixture-host-model\"\n").unwrap();
        let fake = fixture.join("fake-codex");
        fs::write(
            &fake,
            r#"#!/bin/sh
set -eu
[ -z "${OPENAI_API_KEY+x}" ]
if [ "$2" = "--help" ]; then
    if [ ! -e old-cli ]; then echo '  -i, --image <FILE>...'; fi
    exit 0
fi
printf '%s\n' "$CODEX_HOME" "$@" > args
for arg in "$@"; do
    if [ "${last:-}" = "--image" ]; then test -s "$arg"; fi
    last="$arg"
done
cat > prompt
cat <<'EVENTS'
{"type":"item.completed","item":{"type":"agent_message","text":"```json\n{\"action\":\"ignore\"}\n```"}}
{"type":"turn.completed","usage":{"input_tokens":17,"output_tokens":4}}
EVENTS
"#,
        )
        .unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o700)).unwrap();
        let place = crate::unkept::at_the_port::place("intentions-subscription");
        let app = place.app().await;
        let mut cfg = JanitorConfig {
            hook: clarp_protocol::module_policy::Hook::Manual,
            debounce_seconds: 0,
            interval_seconds: 0,
            idle_threshold_seconds: 0,
            model: String::new(),
            tier: Tier::Global,
            prompt: "Fixture prompt".into(),
            enabled: true,
        };
        let input = json!({"chat": "fixture"});
        for (model, expected) in [
            ("   ", "fixture-host-model"),
            ("  fixture-janitor-model  ", "fixture-janitor-model"),
        ] {
            cfg.model = model.into();
            assert_eq!(
                subscription(&app, &cfg, &input, &[]).await,
                Ok((json!({"action": "ignore"}), Some(21)))
            );
            let args = fs::read_to_string(home.join("args")).unwrap();
            let args: Vec<_> = args.lines().collect();
            assert_eq!(args[0], home.to_str().unwrap());
            assert!(args.contains(&"--ignore-user-config"));
            for setting in [
                "forced_login_method=\"chatgpt\"",
                "model_reasoning_effort=\"low\"",
            ] {
                assert!(args.windows(2).any(|pair| pair == ["-c", setting]));
            }
            assert!(args.windows(2).any(|pair| pair == ["--model", expected]));
            assert_eq!(
                fs::read_to_string(home.join("prompt")).unwrap(),
                format!("Fixture prompt\n\nChat data:\n{input}")
            );
            assert!(!args.contains(&"--image"));
        }
        let root = fixture.join("uploads");
        let paths = vision::tests::fixture_images(&root);
        let images = vision::prepare(&root, "oak", paths);
        assert_eq!(images.len(), 4);
        assert_eq!(
            subscription(&app, &cfg, &input, &images).await,
            Ok((json!({"action":"ignore"}), Some(21)))
        );
        let args = fs::read_to_string(home.join("args")).unwrap();
        let args = args.lines().collect::<Vec<_>>();
        assert_eq!(args.last(), Some(&"-"));
        assert_eq!(args.iter().filter(|a| **a == "--image").count(), 4);
        for image in &images {
            assert!(
                args.windows(2)
                    .any(|pair| pair == ["--image", image.path.to_str().unwrap()])
            );
        }
        assert_eq!(
            fs::read_to_string(home.join("prompt")).unwrap(),
            format!("Fixture prompt\n\nChat data:\n{input}")
        );
        fs::write(home.join("old-cli"), "").unwrap();
        subscription(&app, &cfg, &input, &images).await.unwrap();
        assert!(
            !fs::read_to_string(home.join("args"))
                .unwrap()
                .contains("--image")
        );
    }
}
