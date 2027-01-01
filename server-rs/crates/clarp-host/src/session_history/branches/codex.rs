//! Branch an existing Codex conversation. The source's writer may still be in a turn.
//! This short-lived app server only reads the source and owns the new writer until close.
use super::*;
use clarp_shim::codex_app::{AppServer, Frame};
use std::io::{self, Write};
use std::process::Stdio;
use std::sync::mpsc::Receiver;
use std::time::Duration;

enum Fork {
    Created(String),
    Refused,
}

struct Connection {
    server: AppServer,
    frames: Receiver<io::Result<Frame>>,
}

impl Connection {
    fn open(app: &App, record: &AgentRecord) -> Option<Self> {
        let program = clarp_backend::program("codex")?;
        // As for a turn, the tool itself holds the shared lock until it exits, even
        // if the request is cancelled. A bound provider has its own login.
        let lock = app
            .pools
            .iter()
            .find(|pool| pool.tool() == "codex" && !record.codex_bound())
            .and_then(|pool| pool.login_lock());
        let mut command = if let Some(path) = lock {
            let mut shim = crate::child::command(&app.config.shim);
            shim.args(["lock", "--shared", "--no-fork"])
                .arg(path)
                .arg(program);
            shim
        } else {
            crate::child::command(program)
        };
        command
            .arg("app-server")
            .current_dir(&record.cwd)
            .stderr(Stdio::null());
        if record.codex_bound() {
            command.env("CODEX_HOME", &record.codex_home).args([
                "-c",
                &format!("model_provider={}", json!(record.codex_provider)),
            ]);
        }
        let (mut server, frames) = AppServer::spawn(&mut command).ok()?;
        let init = server.initialize().ok()?;
        let mut connection = Self { server, frames };
        connection.reply(init)?.ok()?;
        connection.server.initialized().ok()?;
        Some(connection)
    }

    fn reply(&mut self, request: u64) -> Option<Result<Value, String>> {
        let deadline = std::time::Instant::now() + crate::lane::RPC_TIMEOUT;
        loop {
            match self
                .frames
                .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                .ok()?
                .ok()?
            {
                Frame::Reply { id, result } if id == request => return Some(result),
                Frame::Request { id } => self.server.refuse_server_request(id).ok()?,
                _ => {}
            }
        }
    }

    fn call(&mut self, method: &str, params: Value) -> Option<Value> {
        let id = self.server.request(method, params).ok()?;
        self.reply(id)?.ok()
    }

    // exec's item_0 etc. repeat and are unrelated to the app server's message IDs.
    // Require a unique exact question and final answer in the saved thread. Never
    // choose between duplicate matches by timestamp or cut through a later answer.
    fn boundary(&mut self, thread: &str, question: &str, answer: &str) -> Option<String> {
        // A legacy server replays its entire rollout for each page. Scan the
        // largest summary pages Codex serves, starting at the most common cut.
        // Keep looking for duplicate answers even after finding a match.
        let mut params =
            json!({"threadId":thread,"sortDirection":"desc","itemsView":"summary","limit":100});
        let mut found = None;
        let mut seen = HashSet::new();
        loop {
            let page = self.call("thread/turns/list", params.clone())?;
            let turns = page["data"].as_array()?;
            if let Some(last) = turns.iter().rposition(|turn| answers(turn, answer)) {
                // A summary has the FIRST user message, even if a later input
                // steered this turn. Check full items through the last candidate
                // in this page. A changed page must never move the cut.
                let mut full = params.clone();
                full["itemsView"] = json!("full");
                let mut offset = 0;
                while offset <= last {
                    full["limit"] = json!(8.min(last + 1 - offset));
                    let part = self.call("thread/turns/list", full.clone())?;
                    let items = part["data"].as_array()?;
                    if items.is_empty() {
                        return None;
                    }
                    for turn in items {
                        let summary = turns.get(offset)?;
                        let id = turn["id"].as_str()?;
                        if id != summary["id"] {
                            return None;
                        }
                        offset += 1;
                        if !answers(turn, answer)
                            || last_question(turn).as_deref() != Some(question)
                        {
                            continue;
                        }
                        if found.is_some() {
                            return None;
                        }
                        found = Some(id.to_owned());
                    }
                    if offset <= last {
                        full["cursor"] = json!(part["nextCursor"].as_str()?);
                    }
                }
            }
            let cursor = page.get("nextCursor")?;
            if cursor.is_null() {
                return found;
            }
            let cursor = cursor.as_str()?;
            if !seen.insert(cursor.to_owned()) {
                return None;
            }
            params["cursor"] = json!(cursor);
        }
    }

    fn fork(&mut self, record: &AgentRecord, parent: &str, through: &str) -> Option<Fork> {
        let mut params = json!({"threadId":parent,"lastTurnId":through,"ephemeral":false,
            "excludeTurns":true,"deferGoalContinuation":false,"cwd":record.cwd});
        if !record.model.is_empty() {
            params["model"] = json!(record.model);
        }
        if !record.effort.is_empty() {
            params["config"] = json!({"model_reasoning_effort":record.effort});
        }
        if record.codex_bound() {
            params["modelProvider"] = json!(record.codex_provider);
        }
        let request = self.server.request("thread/fork", params).ok()?;
        let Ok(reply) = self.reply(request)? else {
            return Some(Fork::Refused);
        };
        let child = &reply["thread"];
        let id = child["id"].as_str()?;
        if id == parent
            || !clarp_kernel::native_session_name(id)
            || child["forkedFromId"] != parent
            || child["ephemeral"] != false
            || (record.codex_bound() && reply["modelProvider"] != record.codex_provider)
        {
            return None;
        }
        let page = self.call(
            "thread/turns/list",
            json!({"threadId":id,"sortDirection":"desc","limit":1,"itemsView":"notLoaded"}),
        )?;
        let last = &page["data"][0];
        (last["id"] == through && last["status"] == "completed")
            .then(|| Fork::Created(id.to_owned()))
    }
}

fn answers(turn: &Value, answer: &str) -> bool {
    turn["status"] == "completed"
        && turn["items"]
            .as_array()
            .and_then(|items| items.last())
            .is_some_and(|last| {
                last["type"] == "agentMessage"
                    && last["text"] == answer
                    && last["phase"] != "commentary"
            })
}

fn last_question(turn: &Value) -> Option<String> {
    let user = turn["items"]
        .as_array()?
        .iter()
        .rev()
        .find(|i| i["type"] == "userMessage")?;
    let text = user["content"]
        .as_array()?
        .iter()
        .filter_map(|c| c["text"].as_str())
        .collect::<String>();
    Some(clarp_kernel::told::unheaded(&text).to_owned())
}

fn uncertain() -> ApiError {
    ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "branch_unconfirmed")
}

fn conflict() -> ApiError {
    ApiError::new(StatusCode::CONFLICT, "request_conflict")
}

// Before issuing a non-idempotent RPC reserve this request on disk. A missing
// acknowledgement after a crash must never send a second thread/fork.
fn reserve(path: &Path, request: &Value) -> io::Result<()> {
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    std::fs::create_dir_all(dir)?;
    let mut file = std::fs::File::create_new(path)?;
    file.write_all(&serde_json::to_vec(request)?)?;
    file.sync_all()?;
    std::fs::File::open(dir)?.sync_all()
}

pub(super) async fn prepare(
    app: &App,
    member: &Member,
    branch: &mut Branch,
    anchor: &Versioned,
    required: bool,
) -> Result<Option<AgentRecord>, ApiError> {
    let source = &branch.source;
    let path = app
        .config
        .data_dir
        .join("codex-branches")
        .join(&source.request_id);
    let request = json!({"source":source,"name":branch.name,"by":branch.by,"required":required});
    let previous = app
        .fleet
        .directory()
        .members
        .iter()
        .find(|m| m.record.branch_request_id.as_ref() == Some(&source.request_id))
        .cloned();
    if path.try_exists().map_err(|_| uncertain())? {
        let saved: Value = serde_json::from_slice(&std::fs::read(&path).map_err(|_| uncertain())?)
            .map_err(|_| uncertain())?;
        if saved["request"] != request {
            return Err(conflict());
        }
        let previous = previous.ok_or_else(uncertain)?;
        if previous.record.branch_from.as_ref() != Some(source) {
            return Err(conflict());
        }
        branch.native = Some(saved["child"].as_str().ok_or_else(uncertain)?.to_owned());
        branch.truncated = false;
        return Ok(Some(previous.record.clone()));
    }
    if let Some(previous) = previous {
        if previous.record.branch_from.as_ref() != Some(source) || required {
            return Err(conflict());
        }
        return Ok(Some(previous.record.clone()));
    }
    let unavailable = || {
        if required {
            Err(ApiError::new(
                StatusCode::CONFLICT,
                "native_branch_unavailable",
            ))
        } else {
            Ok(None)
        }
    };
    let Some(parent) = member.agent.view().status.backend_session.clone() else {
        return unavailable();
    };
    let final_reply = match &anchor.entry {
        Entry::Reply(r) => {
            anchor
                .turn
                .as_ref()
                .is_some_and(|end| end.status == "completed")
                && r.backend_session.as_deref().or(anchor.session.as_deref()) == Some(&parent)
        }
        Entry::Imported(i) => i.row["role"] == "assistant" && i.row["phase"] == "final",
        _ => false,
    };
    if !final_reply || anchor.edit.is_some() || anchor.live || anchor.commentary {
        return unavailable();
    }
    // Display the Host's own committed rows, never provider instructions, hidden
    // coordination, or raw tool output. Only the text fallback has a seed budget.
    let mut messages = vec![text_row(anchor).ok_or_else(conflict)?];
    let mut before = source.message_id.clone();
    let mut anchors = HashSet::new();
    loop {
        let page = member
            .agent
            .before(
                before.clone(),
                EXTRACT_PAGE_SIZE,
                Which::chat(false).hide_coordination(),
            )
            .await?
            .ok_or_else(conflict)?;
        messages.extend(page.entries.iter().rev().filter_map(text_row));
        if !page.has_more {
            break;
        }
        let first = page.entries.first().ok_or_else(conflict)?;
        if !anchors.insert(before) {
            return Err(conflict());
        }
        before = first.entry.id().to_owned();
    }
    let Some(question) = messages
        .iter()
        .find(|m| m.role == "user")
        .map(|m| m.text.clone())
    else {
        return unavailable();
    };
    let answer = messages[0].text.clone();
    let original = member.record.clone();
    let lookup = parent.clone();
    let host = app.clone();
    let Some((mut conn, through)) = tokio::task::spawn_blocking(move || {
        let mut conn = Connection::open(&host, &original)?;
        let through = conn.boundary(&lookup, &question, &answer)?;
        Some((conn, through))
    })
    .await
    .map_err(|_| uncertain())?
    else {
        return unavailable();
    };
    if app
        .fleet
        .directory()
        .by_session(&member.record.session)
        .is_none_or(|current| current.record != member.record)
        || member.agent.view().status.backend_session.as_ref() != Some(&parent)
        || member
            .agent
            .row(source.message_id.clone())
            .await?
            .is_none_or(|r| r.revision != source.message_revision)
    {
        return Err(ApiError::new(StatusCode::CONFLICT, "source_changed"));
    }
    let record = member.record.clone();
    let child = tokio::task::spawn_blocking(move || {
        reserve(&path, &json!({"request":request})).ok()?;
        let child = conn.fork(&record, &parent, &through)?;
        conn.server.close(Duration::from_secs(5));
        match &child {
            Fork::Created(id) => {
                atomic_write_json(&path, &json!({"request":request,"child":id})).ok()?
            }
            // Only a definite error on the fork RPC releases the reservation.
            // A lost reply or a failed child readback might leave a real thread.
            Fork::Refused => std::fs::remove_file(&path).ok()?,
        }
        Some(child)
    })
    .await
    .map_err(|_| uncertain())?
    .ok_or_else(uncertain)?;
    let Fork::Created(child) = child else {
        return unavailable();
    };
    branch.native = Some(child);
    messages.reverse();
    branch.messages = messages;
    branch.truncated = false;
    Ok(None)
}
