//! `pod-admin browser-handoff`: an agent shows its private browser to its user, waits for them, or
//! takes the card back.
//!
//! Its `create` and `cancel` are the routes the Host has for them (`POST /browser-handoffs` and
//! `/browser-handoffs/{id}/cancel`), asked in the agent's own name; its `wait` answers when the user
//! is done, as `pod-agent-artifacts wait` does for a question: exit 0 when they said Done, 3 when it
//! ended without it, 4 when the wait's own time is up and the handoff may still be open, 5 when they
//! came and the browser was not there.

use axum::http::Method;
use clarp_backend::SESSION_ENV;
use serde_json::{Map, Value, json};

use super::{left_out, misread, refused_by_host, shown, usage_of};
use crate::artifact_tool::{Parsed, parse};
use crate::browser_handoff::{Status, is_gone, record};
use crate::edge::{App, own_ask, path_segment};
use crate::tools::{ToolAnswer, ToolCall};

/// How often a tool that waits asks again.
const LOOKS_EVERY_MS: u64 = 1_000;

pub(super) async fn run(
    app: &App,
    call: &ToolCall,
    rest: &[String],
    owner_token: bool,
) -> ToolAnswer {
    match rest.split_first() {
        Some((command, rest)) if command == "create" => create(app, call, rest, owner_token).await,
        Some((command, rest)) if command == "wait" => wait(app, call, rest).await,
        Some((command, rest)) if command == "cancel" => cancel(app, call, rest, owner_token).await,
        _ => {
            let line = usage_of("browser-handoff").map_or("", |(_, line)| line);
            ToolAnswer::said(2, line)
        }
    }
}

/// The body `create` asks the Host with. `Err`: what of the command line cannot be read.
fn asked(parsed: &Parsed, own: Option<&str>) -> Result<Value, String> {
    if let Some(why) = left_out(parsed, &["--title", "--reason", "--vnc-port"]) {
        return Err(why);
    }
    let session = parsed
        .option("--session")
        .or(own.filter(|own| !own.is_empty()))
        .ok_or("the following arguments are required: --session")?;
    let mut body = Map::new();
    body.insert("session".into(), json!(session));
    for (option, field) in [
        ("--title", "title"),
        ("--reason", "reason"),
        ("--vnc-host", "vnc_host"),
    ] {
        if let Some(said) = parsed.option(option) {
            body.insert(field.into(), json!(said));
        }
    }
    for (option, field) in [
        ("--vnc-port", "vnc_port"),
        ("--expires-in", "expires_in_secs"),
    ] {
        if let Some(number) = parsed.whole(option)? {
            body.insert(field.into(), json!(number));
        }
    }
    Ok(Value::Object(body))
}

async fn create(app: &App, call: &ToolCall, rest: &[String], owner_token: bool) -> ToolAnswer {
    let options = [
        "--session",
        "--title",
        "--reason",
        "--vnc-port",
        "--vnc-host",
        "--expires-in",
    ];
    let own = call.env.get(SESSION_ENV).map(String::as_str);
    let body = match parse(rest, &options, &[], &[]).and_then(|parsed| asked(&parsed, own)) {
        Ok(body) => body,
        Err(why) => {
            let line = "[--session SESSION] --title TITLE --reason REASON --vnc-port PORT \
                        [--vnc-host {127.0.0.1,::1}] [--expires-in SECONDS]";
            return misread("browser-handoff create", line, &why);
        }
    };
    let path = "/browser-handoffs";
    let (status, answer) = own_ask(app, call, owner_token, Method::POST, path, Some(body)).await;
    if status == 201 {
        shown(&answer)
    } else {
        refused_by_host(status, &answer)
    }
}

async fn cancel(app: &App, call: &ToolCall, rest: &[String], owner_token: bool) -> ToolAnswer {
    let handoff_id = match parse(rest, &[], &[], &["handoff_id"]) {
        Ok(parsed) => parsed.positional[0].clone(),
        Err(why) => return misread("browser-handoff cancel", "handoff_id", &why),
    };
    let path = format!("/browser-handoffs/{}/cancel", path_segment(&handoff_id));
    let body = Some(json!({}));
    let (status, answer) = own_ask(app, call, owner_token, Method::POST, &path, body).await;
    if status == 200 {
        shown(&answer)
    } else {
        refused_by_host(status, &answer)
    }
}

async fn wait(app: &App, call: &ToolCall, rest: &[String]) -> ToolAnswer {
    let read = parse(rest, &["--timeout"], &[], &["handoff_id"])
        .and_then(|parsed| Ok((parsed.positional[0].clone(), parsed.whole("--timeout")?)));
    let (handoff_id, timeout) = match read {
        Ok(read) => read,
        Err(why) => {
            let line = "[--timeout SECONDS] handoff_id";
            return misread("browser-handoff wait", line, &why);
        }
    };
    let record = match record(app, &handoff_id).await {
        Ok(record) => record,
        Err(why) => {
            let why = why.message();
            return ToolAnswer::said(1, format!("pod-admin browser-handoff wait: {why}"));
        }
    };
    let now = app.clock.now_ms();
    let exit = match record.stands(now) {
        Status::Done => 0,
        Status::Cancelled | Status::Expired => 3,
        // The answer it waits for cannot come before it has brought the browser back.
        Status::Active if is_gone(app, &record).await => {
            let mut gone = record.shown(now);
            gone["browser"] = json!("closed");
            return ToolAnswer {
                exit: 5,
                ..shown(&gone)
            };
        }
        Status::Active => {
            let started = if call.started_ms > 0 {
                call.started_ms
            } else {
                now
            };
            // Not told how long, it waits for as long as the handoff stands.
            if timeout.is_none_or(|secs| now < started + secs.max(1) * 1_000) {
                return ToolAnswer::again(LOOKS_EVERY_MS);
            }
            let mut pending = record.shown(now);
            pending["timeout"] = json!(true);
            return ToolAnswer {
                exit: 4,
                ..shown(&pending)
            };
        }
    };
    ToolAnswer {
        exit,
        ..shown(&record.shown(now))
    }
}
