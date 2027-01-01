//! One question a tool may act on as an agent's turn may ([`clarp_backend::Acting`]), asked in
//! that agent's workspace and as that agent, outside its conversation.

use std::path::PathBuf;
use std::time::Duration;

use clarp_backend::Question;

use super::{Scratch, Unanswered, a_place, execute, own_home, routing_result};

/// Where such a question is worked on, and as whom.
#[derive(Debug, Default)]
pub(crate) struct Workspace {
    pub cwd: PathBuf,
    /// What a turn of the agent is told on top of the Host's environment.
    pub env: Vec<(String, String)>,
    /// Claude Code is held to the MCP servers chosen for the agent, instead of all its user has.
    pub mcp_strict: bool,
    pub mcp_servers: Option<Vec<String>>,
}

/// How such a question was answered.
pub(crate) struct Acted {
    pub answer: String,
    /// All the tool printed: the events its [`clarp_backend::Interpreter`] reads.
    pub printed: String,
}

pub(crate) async fn act_on(
    app: &crate::edge::App,
    tool: &str,
    question: &Question,
    schema: &str,
    workspace: &Workspace,
    within: Duration,
) -> Result<Acted, Unanswered> {
    let _login = crate::pool::Service::use_login(app, tool)
        .await
        .map_err(|_| Unanswered::NotStarted("The login lock is unavailable".into()))?;
    let none = || Unanswered::NoSuchTool(tool.to_string());
    let backend = clarp_backend::by_id(tool).ok_or_else(none)?;
    let acting = backend.acts(question, schema).ok_or_else(none)?;
    let scratch = Scratch(a_place("acting")?);
    if let Some(given) = &acting.profile {
        own_home(&scratch.0, given)?;
    }
    for (name, holds) in &acting.files {
        std::fs::write(scratch.0.join(name), holds)
            .map_err(|error| Unanswered::NotStarted(error.to_string()))?;
    }
    let here = scratch.0.to_string_lossy();
    let mut launch = acting.launch;
    for arg in &mut launch.args {
        *arg = arg.replace("{dir}", &here);
    }
    for (_, value) in &mut launch.env {
        *value = value.replace("{dir}", &here);
    }
    // The tool's own come last: they win.
    launch.env.splice(..0, workspace.env.iter().cloned());
    let _mcp = if tool == "claude" && workspace.mcp_strict {
        launch.args.push("--strict-mcp-config".to_string());
        let beside = scratch.0.join("check");
        crate::mcp::chosen(&mut launch.args, &beside, workspace.mcp_servers.as_deref())
    } else {
        None
    };
    let asked = (tool, question.prompt.as_str());
    let printed = execute(
        &app.config.shim,
        &launch,
        &workspace.cwd,
        within,
        None,
        asked,
        true,
    )
    .await;
    let printed = routing_result(tool, within, printed)?;
    if tool == "claude"
        && !started_work(&printed)
        && let Some(reason) = clarp_backend::agy_acp::question_failure(&printed)
    {
        return Err(Unanswered::Failed(clarp_kernel::failures::cli_failure(
            tool,
            &reason,
            &question.prompt,
            Some(0),
        )));
    }
    let answer = backend.acted(&printed).map_err(Unanswered::NoAnswer)?;
    Ok(Acted { answer, printed })
}

// A late failure must never replay a tool call. Claude Code emits status reports
// and a synthetic assistant error even when the requested model never ran.
pub(super) fn started_work(printed: &str) -> bool {
    printed
        .lines()
        .filter(|line| !line.trim().is_empty())
        .any(|line| {
            let Ok(event) = serde_json::from_str::<serde_json::Value>(line) else {
                return true;
            };
            match event["type"].as_str() {
                Some("system" | "rate_limit_event") => false,
                Some("assistant") => event["message"]["model"] != "<synthetic>",
                Some("result") => event["is_error"] != true,
                _ => true,
            }
        })
}

#[test]
fn a_model_error_after_tool_use_cannot_replay_that_work() {
    let error = r#"{"type":"result","is_error":true,"result":"unknown model"}"#;
    let init = r#"{"type":"system","subtype":"init"}"#;
    let work = r#"{"type":"assistant","message":{"content":[{"type":"tool_use"}]}}"#;
    let status = r#"{"type":"system","subtype":"status"}"#;
    let limit = r#"{"type":"rate_limit_event"}"#;
    let synthetic =
        r#"{"type":"assistant","error":"model_not_found","message":{"model":"<synthetic>"}}"#;
    let refused = format!("{init}\n{status}\n{limit}\n{synthetic}\n{error}");
    assert!(!started_work(&refused));
    for event in [work, r#"{"type":"user"}"#, "unparseable"] {
        assert!(started_work(&format!("{init}\n{event}\n{refused}")));
    }
}
