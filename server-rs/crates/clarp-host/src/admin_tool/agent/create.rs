//! `pod-admin agent create`.

use serde_json::json;

use super::super::{named_from, refused_by_host, sessions, shown};
use crate::artifact_tool::parse;
use crate::edge::{self, App};
use crate::roster;
use crate::tools::{ToolAnswer, ToolCall};

/// `pod-admin agent create NAME [--parent SESSION] [--role agent|helper] [--org ORG] [--cwd DIR]
/// [--backend B] [--model M] [--effort E] [--session S] [--voice-id V] [--test]`: makes an agent;
/// with `--parent` and `--role helper`, a helper of that agent. This is how an agent makes
/// another (the skill `clarp-sub-agents`).
pub(super) async fn agent_create(
    app: &App,
    call: &ToolCall,
    args: &[String],
    owner_token: bool,
) -> ToolAnswer {
    let valued = [
        "--org",
        "--parent",
        "--role",
        "--cwd",
        "--backend",
        "--model",
        "--effort",
        "--session",
        "--voice-id",
        "--codex-home",
        "--codex-provider",
        "--agy-home",
        "--agy-provider",
        "--cloud-speech",
    ];
    let usage = |why: &str| {
        ToolAnswer::said(
            2,
            format!(
                "usage: pod-admin agent create [-h] [--parent PARENT] [--role {{agent,helper}}] \
                 [--org ORG] [--cwd CWD] [--backend BACKEND] [--model MODEL] [--effort EFFORT] \
                 [--session SESSION] [--voice-id VOICE_ID] [--codex-home CODEX_HOME] \
                 [--codex-provider CODEX_PROVIDER] [--agy-home AGY_HOME] \
                 [--agy-provider AGY_PROVIDER] [--cloud-speech {{on,off}}] [--test] name\n\
                 pod-admin agent create: error: {why}"
            ),
        )
    };
    let parsed = match parse(args, &valued, &["--test"], &["name"]) {
        Ok(parsed) => parsed,
        Err(why) => return usage(&why),
    };
    let role = match parsed.option("--role") {
        None => None,
        Some(role @ ("agent" | "helper")) => Some(role),
        Some(other) => {
            return usage(&format!(
                "argument --role: invalid choice: '{other}' (choose from 'agent', 'helper')"
            ));
        }
    };
    if role == Some("helper") && parsed.option("--parent").is_none() {
        return ToolAnswer::said(1, "--role helper needs --parent SESSION");
    }
    // A helper is a working identity, not a contact: no voice unless one is asked for.
    let mut asked = roster::Fields::new();
    let name = parsed.positional.first().cloned().unwrap_or_default();
    asked.insert("name".to_string(), json!(name));
    if parsed.flags.contains("--test") {
        asked.insert("test".to_string(), json!(true));
    }
    asked.insert("synthesize_audio".to_string(), json!(false));
    for key in [
        "cwd", "backend", "model", "effort", "parent", "role", "session",
    ] {
        if let Some(value) = parsed.option(&format!("--{key}")) {
            asked.insert(key.to_string(), json!(value));
        }
    }
    if let Some(org) = parsed.option("--org") {
        asked.insert("org_id".to_string(), json!(org));
    }
    let voice = parsed.option("--voice-id").unwrap_or("{}");
    asked.insert("voice_id".to_string(), json!(voice));
    // A Codex or Antigravity agent on a model provider of its own: its home is named from where
    // the tool was called, as a working directory is.
    if let Some(home) = parsed
        .option("--codex-home")
        .filter(|home| !home.is_empty())
    {
        asked.insert("codex_home".to_string(), json!(named_from(call, home)));
    }
    if let Some(provider) = parsed.option("--codex-provider") {
        asked.insert("codex_provider".to_string(), json!(provider));
    }
    if let Some(home) = parsed.option("--agy-home").filter(|home| !home.is_empty()) {
        asked.insert("agy_home".to_string(), json!(named_from(call, home)));
    }
    if let Some(provider) = parsed.option("--agy-provider") {
        asked.insert("agy_provider".to_string(), json!(provider));
    }
    match parsed.option("--cloud-speech") {
        None => {}
        Some(said @ ("on" | "off")) => {
            asked.insert("cloud_speech".to_string(), json!(said == "on"));
        }
        Some(other) => {
            return usage(&format!(
                "argument --cloud-speech: invalid choice: '{other}' (choose from 'on', 'off')"
            ));
        }
    }
    // A directory is named from where the tool was called.
    if let Some(cwd) = parsed.option("--cwd").filter(|cwd| !cwd.is_empty()) {
        asked.insert("cwd".to_string(), json!(named_from(call, cwd)));
    }
    let inherits = parsed.option("--parent").is_some() || parsed.option("--session").is_some();
    if parsed.option("--backend").is_none()
        && !inherits
        && let Some(tool) = crate::features::janitor_defaults::instead_of_claude()
    {
        asked.insert("backend".to_string(), json!(tool));
    }
    let turn = call
        .env
        .get(crate::turn_identity::TURN_ENV)
        .map(String::as_str);
    if let Err(why) =
        crate::fleet::delegations::lineage(app, parsed.option("--parent").unwrap_or(""), turn).await
    {
        return refused_by_host(why.status().as_u16(), &json!({"error":why.message()}));
    }
    // Whom a new agent may work for is judged by who makes it.
    let reader = match crate::bound_privacy::caller_of(app, call, owner_token).await {
        Ok(reader) => reader,
        Err(refused) => return refused,
    };
    let making = edge::Making {
        reader,
        agent_id: Some(call.name_of("agent", parsed.option("--parent").unwrap_or_default(), 8)),
        ..edge::Making::default()
    };
    match edge::make_agent_as(app, &asked, &making).await {
        Ok(made) => {
            let mut answer = shown(&made);
            answer.stderr = sessions::cannot_answer_yet(&made).await;
            answer
        }
        Err((status, why)) => refused_by_host(status.as_u16(), &why),
    }
}
