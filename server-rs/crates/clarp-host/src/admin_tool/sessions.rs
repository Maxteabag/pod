//! Session listing and model tuning subcommands for `pod-admin`.

use clarp_backend::SESSION_ENV;
use serde_json::{Value, json};

use super::shown;
use crate::artifact_tool::parse;
use crate::edge::App;
use crate::roster;
use crate::tools::{ToolAnswer, ToolCall};

/// before it writes to another.
pub(super) fn sessions(app: &App) -> ToolAnswer {
    let directory = app.fleet.directory();
    let mut records: Vec<_> = directory
        .members
        .iter()
        .map(|member| &member.record)
        .collect();
    records.sort_by(|a, b| (&a.persona, &a.session).cmp(&(&b.persona, &b.session)));
    let listed: Vec<Value> = records
        .into_iter()
        .map(|record| {
            json!({
                "session": record.session,
                "agent_id": record.agent_id,
                "persona": record.persona,
                "backend": record.backend,
                "cwd": record.cwd,
            })
        })
        .collect();
    shown(&json!(listed))
}

/// `pod-admin model [MODEL] [--effort EFFORT] [--session SESSION]`: shows or sets an
/// agent's model and effort; with no session, those of the agent that calls. `default`
/// clears one back to the tool's own choice. A change holds from the agent's next turn:
/// the turn that runs the command keeps what it was started with.
pub(super) async fn model(
    app: &App,
    call: &ToolCall,
    args: &[String],
    owner_token: bool,
) -> ToolAnswer {
    let parsed = match parse(args, &["--effort", "--session"], &[], &["[model]"]) {
        Ok(parsed) => parsed,
        Err(why) => {
            return ToolAnswer::said(
                2,
                format!(
                    "usage: pod-admin model [-h] [--effort EFFORT] [--session SESSION] [model]\n\
                     pod-admin model: error: {why}"
                ),
            );
        }
    };
    let own = call.env.get(SESSION_ENV).map_or("", String::as_str);
    let session = parsed.option("--session").unwrap_or(own).trim().to_string();
    if session.is_empty() {
        return ToolAnswer::said(
            1,
            "no session: pass --session (CLAUDE_PWA_SESSION is unset)",
        );
    }
    let Some(member) = app.member(&session) else {
        return ToolAnswer::said(1, format!("no such agent session: {session}"));
    };
    let cleared = |said: &str| {
        if said == "default" {
            String::new()
        } else {
            said.to_string()
        }
    };
    let mut asked = roster::Fields::new();
    asked.insert("session".to_string(), json!(session));
    if let Some(model) = parsed.positional.first() {
        asked.insert("model".to_string(), json!(cleared(model)));
    }
    if let Some(effort) = parsed.option("--effort") {
        asked.insert("effort".to_string(), json!(cleared(effort)));
    }
    if asked.len() == 1 {
        // Which models a tool offers, this Host does not know yet: it lists none, and
        // takes the name it is given.
        return shown(&json!({
            "session": session,
            "backend": member.record.backend,
            "model": member.record.model,
            "effort": member.record.effort,
            "available": [],
        }));
    }
    let reader = crate::bound_privacy::reader_of_call(app, call, owner_token).await;
    let reader = reader.unwrap_or(crate::bound_privacy::Reader::Unknown);
    if !crate::bound_privacy::may_read(&reader, &member.record) {
        let refused = crate::bound_privacy::words_refused(&member.record.persona);
        return ToolAnswer::said(
            1,
            format!(
                "model change refused (HTTP {}): {}",
                refused.status().as_u16(),
                refused.message()
            ),
        );
    }
    eprintln!(
        "clarp-host: agent tool ({}): pod-admin model {session}",
        reader.agent_id().unwrap_or("no verified turn")
    );
    match roster::tune(app, &asked).await {
        Ok(mut result) => {
            result["session"] = json!(session);
            result["applies"] = json!("next turn");
            shown(&result)
        }
        Err(refused) => {
            let (status, detail) = refused.answered();
            ToolAnswer::said(1, format!("model change refused (HTTP {status}): {detail}"))
        }
    }
}

/// What is said beside a new agent whose CLI is not on this computer, or is a version Pod cannot
/// run: it was made, and its first turn would only say so.
pub(super) async fn cannot_answer_yet(made: &Value) -> String {
    let backend = made["agent"]["backend"].as_str().unwrap_or("").to_owned();
    let name = made["name"].as_str().unwrap_or("The agent").to_owned();
    let looked = tokio::task::spawn_blocking(move || {
        crate::tool_check::missing(&backend)?;
        clarp_kernel::tool_setup::setup(&backend).map(|setup| setup.name)
    });
    match looked.await {
        Ok(Some(tool)) => format!(
            "note: {name} cannot answer yet: {tool} is not installed, or is a version Pod cannot \
             run. `pod-admin doctor` shows the command that fixes it.\n"
        ),
        _ => String::new(),
    }
}
