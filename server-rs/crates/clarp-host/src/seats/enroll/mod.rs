//! An owner starts an independent sign-in. Only a matching device and task
//! can see the challenge or supply a code. No raw CLI output crosses the API.
mod profiles;

use super::{Accounts, App, bundled, turned_off};
use crate::edge::{ApiError, Principal};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::{Extension, Json};
use clarp_kernel::sign_in;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::process::Stdio;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Mutex, mpsc};

type Result<T> = std::result::Result<T, &'static str>;
const FAILED: &str =
    "Couldn’t verify the sign-in or save the account. Check your current sign-in and try again.";
const CHANGED: &str = "Your account changed during sign-in. Please start again.";

#[derive(Default)]
pub(crate) struct Sessions(Mutex<BTreeMap<String, Task>>);
struct Task {
    owner: Principal,
    id: String,
    state: Arc<Mutex<Value>>,
    input: mpsc::Sender<Option<String>>,
}

pub(crate) fn available(app: &App) -> bool {
    app.config.accounts != Accounts::Follow
        && !app.config.seats_read_only
        && !turned_off(app)
        && bundled::executable(&app.config.seats_tool)
        && !app.seats.conflict()
}

fn refuse(message: &'static str) -> ApiError {
    ApiError::new(StatusCode::CONFLICT, message)
}

pub(crate) async fn route(
    State(app): State<App>,
    Extension(owner): Extension<Principal>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> std::result::Result<Json<Value>, ApiError> {
    if !owner.connector_owner(&app) || owner.is_agent_request(&headers) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "Only the owner can add accounts.",
        ));
    }
    let tool = match body["provider"].as_str() {
        Some("codex") => "codex",
        Some("claude") if cfg!(target_os = "linux") => "claude",
        _ => {
            return Err(refuse(
                "This computer cannot add another account for that service.",
            ));
        }
    };
    if !available(&app) {
        return Err(refuse("This Host cannot manage saved accounts."));
    }
    if body["action"] == "rename" {
        let alias = body["alias"]
            .as_str()
            .filter(|s| {
                !s.is_empty()
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            })
            .ok_or_else(|| refuse("Choose a saved account."))?;
        let name = body["name"]
            .as_str()
            .map(str::trim)
            .filter(|s| {
                !s.is_empty() && s.chars().count() <= 64 && !s.chars().any(char::is_control)
            })
            .ok_or_else(|| refuse("Use a name of 1 to 64 characters."))?;
        let desk = super::asked(&app, false).await;
        if !desk["accounts"].as_array().is_some_and(|rows| {
            rows.iter()
                .any(|r| r["provider"] == tool && r["alias"] == alias && r["saved"] == true)
        }) {
            return Err(refuse("Refresh Accounts and try again."));
        }
        app.fleet
            .set(vec![(
                format!("hotseat.label.{tool}.{alias}"),
                name.to_owned(),
            )])
            .await?;
        return Ok(Json(json!({"status":"renamed"})));
    }
    let id = body["id"]
        .as_str()
        .filter(|s| {
            (16..=80).contains(&s.len())
                && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
        .ok_or_else(|| refuse("Invalid sign-in request."))?;
    let mut sessions = app.seats.enroll.0.lock().await;
    if let Some(task) = sessions.get(tool) {
        if task.id == id && task.owner == owner {
            let mut state = task.state.lock().await;
            if body["action"] == "cancel" && state["status"] == "running" {
                task.input
                    .try_send(None)
                    .map_err(|_| refuse("Sign-in has already ended."))?;
                *state = json!({"status":"cancelled"});
            } else if body["action"] == "code" {
                if state["awaiting_code"] != true {
                    return Err(refuse("No code was requested."));
                }
                let code =
                    sign_in::code(body["code"].as_str().unwrap_or_default()).map_err(refuse)?;
                task.input
                    .try_send(Some(code))
                    .map_err(|_| refuse("The code could not be submitted."))?;
                state["awaiting_code"] = json!(false);
            }
            return Ok(Json(state.clone()));
        }
        if !task.input.is_closed() {
            return Err(refuse("A sign-in for this service is already running."));
        }
    }
    if body["action"] != "start" {
        return Err(refuse("That sign-in has ended."));
    }
    let program = clarp_backend::program(tool)
        .and_then(|p| clarp_child::which(&p))
        .ok_or_else(|| refuse("Install the service’s command line tool first."))?;
    let (input, rx) = mpsc::channel(2);
    let state = Arc::new(Mutex::new(json!({"status":"running"})));
    sessions.insert(
        tool.to_owned(),
        Task {
            owner,
            id: id.to_owned(),
            state: state.clone(),
            input,
        },
    );
    drop(sessions);
    tokio::spawn(async move {
        let finished = tokio::time::timeout(
            std::time::Duration::from_millis(sign_in::TIMEOUT_MS as u64),
            login(&app, tool, program, rx, &state),
        )
        .await;
        let mut shown = state.lock().await;
        if shown["status"] != "cancelled" {
            *shown = match finished {
                Ok(Ok(alias)) => json!({"status":"saved","alias":alias}),
                Ok(Err(message)) => json!({"status":"failed","message":message}),
                Err(_) => json!({"status":"failed","message":"Sign-in expired. Please try again."}),
            };
        }
    });
    Ok(Json(json!({"status":"running"})))
}

fn challenge(tool: &str, text: &str, submitted: bool) -> Value {
    let data = sign_in::task(tool, sign_in::State::Running, text, 0, 0, "", "");
    let url = data["verification_url"].as_str().filter(|url| {
        url::Url::parse(url).is_ok_and(|link| {
            link.scheme() == "https"
                && link.username().is_empty()
                && link.password().is_none()
                && matches!(
                    link.host_str(),
                    Some(
                        "auth.openai.com"
                            | "chatgpt.com"
                            | "claude.ai"
                            | "console.anthropic.com"
                            | "platform.claude.com"
                    )
                )
        })
    });
    json!({"status":"running","verification_url":url,"user_code":data["user_code"],
        "awaiting_code":!submitted && tool=="claude" && data["awaiting_code"]==true})
}

async fn login(
    app: &App,
    tool: &str,
    program: std::path::PathBuf,
    mut rx: mpsc::Receiver<Option<String>>,
    state: &Mutex<Value>,
) -> Result<String> {
    let codex = tool == "codex";
    let plan = profiles::Plan::begin(codex, &app.config.data_dir)?;
    let home = &plan.home.0;
    let mut command = crate::child::asynchronous(program);
    command
        .env_clear()
        .current_dir(home)
        .env("HOME", home)
        .env("PATH", clarp_child::child_path().ok_or(FAILED)?)
        .env("XDG_CONFIG_HOME", home)
        .env("TMPDIR", home)
        .env("CODEX_HOME", home)
        .env("CLAUDE_CONFIG_DIR", home)
        .env("BROWSER", "false")
        .env("NO_COLOR", "1");
    if codex {
        command.args(["-c", "cli_auth_credentials_store=\"file\""]);
    }
    let mut child = command
        .args(sign_in::driver(tool).ok_or(FAILED)?.login)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| FAILED)?;
    let mut input = child.stdin.take().ok_or(FAILED)?;
    let mut out = child.stdout.take().ok_or(FAILED)?;
    let mut err = child.stderr.take().ok_or(FAILED)?;
    let (mut a, mut b) = ([0; 4096], [0; 4096]);
    let (mut stdout, mut stderr, mut submitted) = (true, true, false);
    let mut printed = String::new();
    loop {
        let bytes = tokio::select! {
            biased;
            signal=rx.recv()=> {
                let code=signal.flatten().ok_or("Sign-in cancelled.")?;
                submitted=true;
                input.write_all(format!("{code}\n").as_bytes()).await.map_err(|_|FAILED)?;
                continue;
            }
            result=child.wait()=> { if !result.map_err(|_|FAILED)?.success() { return Err(FAILED); } break; }
            n=out.read(&mut a), if stdout=> {let n=n.map_err(|_|FAILED)?;stdout=n!=0;&a[..n]}
            n=err.read(&mut b), if stderr=> {let n=n.map_err(|_|FAILED)?;stderr=n!=0;&b[..n]}
        };
        sign_in::append(&mut printed, &String::from_utf8_lossy(bytes));
        let mut shown = state.lock().await;
        if shown["status"] == "cancelled" {
            return Err(FAILED);
        }
        *shown = challenge(tool, &printed, submitted);
    }
    let _serial = tokio::select! {
        _ = rx.recv() => return Err("Sign-in cancelled."),
        guard = app.seats.switches[usize::from(codex)].lock() => guard,
    };
    let pool = app.pools.iter().find(|p| p.tool() == tool);
    let _lock = match pool {
        Some(pool) => Some(tokio::select! {
            _ = rx.recv() => return Err("Sign-in cancelled."),
            lock = pool.switch_lock() => lock.ok_or(CHANGED)?,
        }),
        None if cfg!(target_os = "macos") => None,
        None => return Err(CHANGED),
    };
    let mut shown = state.lock().await;
    if shown["status"] == "cancelled" || !available(app) {
        return Err(CHANGED);
    }
    *shown = json!({"status":"saving"});
    let name = plan.finish()?;
    app.seats.discover();
    Ok(name)
}
