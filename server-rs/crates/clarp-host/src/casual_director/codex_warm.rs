//! Persistent strictly read-only `codex app-server` pool for low-latency `ConversationDirector`
//! calls on Codex/Astra agents.
//!
//! Eliminates cold `codex exec` process boot (~1.4-2.0s) and enables warm per-agent read-only
//! thread reuse (~99% prompt-cache hit, cutting busy direct-question latency from ~6.5s to
//! ~1.7-3.5s) without ever downgrading the frontier model or weakening read-only isolation.
//! Any startup, protocol, or runtime error falls back cleanly to `once::read_on`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use clarp_backend::Reading;
use clarp_backend::codex::{CODEX_HOME, KEPT_APART, NOTHING_TO_ACT_WITH};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::{mpsc, oneshot};

const INIT_TIMEOUT: Duration = Duration::from_secs(5);
const IDLE_EVICT_AFTER: Duration = Duration::from_secs(300);
const MAX_TURNS_PER_THREAD: u32 = 10;

/// Kills the warm `codex app-server` process group if dropped while still alive.
struct ChildGroup(nix::unistd::Pid);

impl Drop for ChildGroup {
    fn drop(&mut self) {
        let _ = nix::sys::signal::killpg(self.0, nix::sys::signal::Signal::SIGKILL);
    }
}

#[derive(Clone, PartialEq, Eq)]
struct ServerFingerprint {
    program: String,
    codex_home: Option<String>,
    login_mtime: Option<SystemTime>,
}

struct WarmServer {
    fingerprint: ServerFingerprint,
    stdin: Arc<tokio::sync::Mutex<ChildStdin>>,
    next_id: AtomicU64,
    pending_rpc: Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>,
    active_turns: Arc<Mutex<HashMap<String, mpsc::UnboundedSender<Value>>>>,
    idle_threads: Mutex<HashMap<(String, String), (String, u32)>>,
    last_used: Mutex<Instant>,
    alive: Arc<std::sync::atomic::AtomicBool>,
    _child: Mutex<Option<Child>>,
    _group: Option<ChildGroup>,
}

impl WarmServer {
    async fn spawn(fingerprint: ServerFingerprint) -> Result<Arc<Self>, String> {
        let mut args: Vec<String> = vec![
            "app-server".to_owned(),
            "-c".to_owned(),
            "analytics.enabled=false".to_owned(),
            "-c".to_owned(),
            "approval_policy=\"never\"".to_owned(),
            "-c".to_owned(),
            "web_search=\"disabled\"".to_owned(),
            "-c".to_owned(),
            "project_doc_max_bytes=0".to_owned(),
            "-c".to_owned(),
            "mcp_servers={}".to_owned(),
        ];
        for feature in NOTHING_TO_ACT_WITH {
            args.push("--disable".to_owned());
            args.push(feature.to_owned());
        }
        args.push("--enable".to_owned());
        args.push("skip_host_skill_discovery".to_owned());

        let program = Path::new(&fingerprint.program);
        let mut command = crate::child::one_off(program, Some(&KEPT_APART));
        command
            .process_group(0)
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let mut child = command
            .spawn()
            .map_err(|err| format!("spawn codex app-server failed: {err}"))?;
        let group = child
            .id()
            .map(|pid| ChildGroup(nix::unistd::Pid::from_raw(pid as i32)));
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "codex app-server stdin unavailable".to_owned())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "codex app-server stdout unavailable".to_owned())?;

        let pending_rpc: Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let active_turns: Arc<Mutex<HashMap<String, mpsc::UnboundedSender<Value>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let alive = Arc::new(std::sync::atomic::AtomicBool::new(true));

        let rpc_reader = Arc::clone(&pending_rpc);
        let turns_reader = Arc::clone(&active_turns);
        let alive_reader = Arc::clone(&alive);
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if let Some(id) = msg.get("id").and_then(Value::as_u64) {
                    let tx = rpc_reader
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .remove(&id);
                    if let Some(tx) = tx {
                        let _ = tx.send(msg);
                    }
                    continue;
                }
                if msg.get("method").is_some() {
                    let thread_id = msg
                        .pointer("/params/threadId")
                        .and_then(Value::as_str)
                        .or_else(|| msg.pointer("/params/turn/threadId").and_then(Value::as_str));
                    if let Some(tid) = thread_id {
                        let tx = turns_reader
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .get(tid)
                            .cloned();
                        if let Some(tx) = tx {
                            let _ = tx.send(msg);
                        }
                    }
                }
            }
            alive_reader.store(false, Ordering::Release);
            rpc_reader
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clear();
            turns_reader
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clear();
        });

        let server = Arc::new(Self {
            fingerprint,
            stdin: Arc::new(tokio::sync::Mutex::new(stdin)),
            next_id: AtomicU64::new(1),
            pending_rpc,
            active_turns,
            idle_threads: Mutex::new(HashMap::new()),
            last_used: Mutex::new(Instant::now()),
            alive,
            _child: Mutex::new(Some(child)),
            _group: group,
        });

        server
            .rpc(
                "initialize",
                json!({
                    "clientInfo": {
                        "name": "clarp-casual-director",
                        "version": "1.0",
                    }
                }),
                INIT_TIMEOUT,
            )
            .await?;

        Ok(server)
    }

    fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Acquire)
    }

    fn touch(&self) {
        *self
            .last_used
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Instant::now();
    }

    fn idle_elapsed(&self) -> Duration {
        self.last_used
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .elapsed()
    }

    async fn rpc(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        if !self.is_alive() {
            return Err("warm codex app-server is no longer alive".to_owned());
        }
        self.touch();
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending_rpc
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id, tx);

        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let mut line = payload.to_string();
        line.push('\n');
        {
            let mut stdin = self.stdin.lock().await;
            if let Err(err) = stdin.write_all(line.as_bytes()).await {
                self.pending_rpc
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&id);
                return Err(format!("codex app-server write failed: {err}"));
            }
            let _ = stdin.flush().await;
        }

        let response = match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(msg)) => msg,
            Ok(Err(_)) => return Err("codex app-server closed before responding".to_owned()),
            Err(_) => {
                self.pending_rpc
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&id);
                return Err(format!("codex app-server rpc `{method}` timed out"));
            }
        };
        if let Some(error) = response.get("error") {
            return Err(format!("codex app-server rpc `{method}` error: {error}"));
        }
        Ok(response.get("result").cloned().unwrap_or(Value::Null))
    }

    async fn start_thread(
        &self,
        model: Option<&str>,
        instructions: &str,
        timeout: Duration,
    ) -> Result<String, String> {
        let mut params = json!({
            "sandbox": "read-only",
            "approvalPolicy": "never",
            "ephemeral": true,
            "baseInstructions": instructions,
        });
        if let Some(m) = model.filter(|m| !m.trim().is_empty()) {
            params["model"] = Value::String(m.to_owned());
        }
        let result = self.rpc("thread/start", params, timeout).await?;
        result
            .pointer("/thread/id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| "codex app-server thread/start returned no thread id".to_owned())
    }

    fn take_idle_thread(&self, agent_id: &str, model: &str) -> Option<(String, u32)> {
        self.idle_threads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&(agent_id.to_owned(), model.to_owned()))
    }

    fn return_idle_thread(&self, agent_id: &str, model: &str, thread_id: String, turns_used: u32) {
        if turns_used >= MAX_TURNS_PER_THREAD {
            return;
        }
        self.idle_threads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert((agent_id.to_owned(), model.to_owned()), (thread_id, turns_used));
    }

    fn evict_agent(&self, agent_id: &str) {
        self.idle_threads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|(id, _), _| id != agent_id);
    }

    async fn read_turn(
        &self,
        agent_id: &str,
        reading: &Reading,
        timeout: Duration,
    ) -> Result<String, String> {
        let started = Instant::now();
        let model_key = reading.model.as_deref().unwrap_or("").trim().to_owned();
        let (thread_id, turns_used) = match self.take_idle_thread(agent_id, &model_key) {
            Some((tid, used)) => (tid, used),
            None => {
                let remaining = timeout.saturating_sub(started.elapsed());
                let tid = self
                    .start_thread(reading.model.as_deref(), &reading.instructions, remaining)
                    .await?;
                (tid, 0)
            }
        };

        let output_schema: Value = serde_json::from_str(&reading.schema)
            .map_err(|err| format!("invalid director output schema: {err}"))?;
        let (tx, mut rx) = mpsc::unbounded_channel();
        self.active_turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(thread_id.clone(), tx);

        let mut params = json!({
            "threadId": thread_id,
            "outputSchema": output_schema,
            "input": [{"type": "text", "text": reading.asked}],
        });
        if let Some(effort) = reading.effort.as_deref().filter(|e| !e.trim().is_empty()) {
            params["effort"] = Value::String(effort.to_owned());
        }

        let remaining = timeout.saturating_sub(started.elapsed());
        if let Err(err) = self.rpc("turn/start", params, remaining).await {
            self.active_turns
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&thread_id);
            return Err(err);
        }

        let mut last_message: Option<String> = None;
        let wait_result = tokio::time::timeout(timeout.saturating_sub(started.elapsed()), async {
            while let Some(msg) = rx.recv().await {
                let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
                match method {
                    "item/completed" => {
                        let item = msg.pointer("/params/item");
                        let item_type = item
                            .and_then(|i| i.get("type"))
                            .and_then(Value::as_str)
                            .unwrap_or("");
                        if matches!(item_type, "agentMessage" | "agent_message")
                            && let Some(text) = item
                                .and_then(|i| i.get("text"))
                                .and_then(Value::as_str)
                                .filter(|t| !t.trim().is_empty())
                        {
                            last_message = Some(text.to_owned());
                        }
                    }
                    "turn/completed" => {
                        let status = msg
                            .pointer("/params/turn/status")
                            .and_then(Value::as_str)
                            .unwrap_or("completed");
                        if status == "failed" {
                            let err = msg
                                .pointer("/params/turn/error/message")
                                .and_then(Value::as_str)
                                .unwrap_or("codex warm turn failed");
                            return Err(err.to_owned());
                        }
                        return Ok(());
                    }
                    _ => {}
                }
            }
            Err("codex app-server stream closed mid-turn".to_owned())
        })
        .await;

        self.active_turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&thread_id);

        match wait_result {
            Ok(Ok(())) => {
                self.touch();
                let answer = last_message
                    .ok_or_else(|| "codex app-server returned no agent message".to_owned())?;
                self.return_idle_thread(agent_id, &model_key, thread_id, turns_used + 1);
                Ok(answer)
            }
            Ok(Err(err)) => Err(err),
            Err(_) => Err("codex app-server turn timed out".to_owned()),
        }
    }
}

/// Shared warm read-only `codex app-server` pool held by `casual_director::Desk`.
#[derive(Default)]
pub(super) struct CodexWarmPool {
    server: tokio::sync::Mutex<Option<Arc<WarmServer>>>,
}

impl CodexWarmPool {
    async fn get_or_spawn(&self) -> Result<Arc<WarmServer>, String> {
        let fingerprint = current_fingerprint();
        let mut guard = self.server.lock().await;
        if let Some(existing) = guard.as_ref()
            && existing.is_alive()
            && existing.fingerprint == fingerprint
            && existing.idle_elapsed() < IDLE_EVICT_AFTER
        {
            return Ok(Arc::clone(existing));
        }
        *guard = None;
        let fresh = WarmServer::spawn(fingerprint).await?;
        *guard = Some(Arc::clone(&fresh));
        Ok(fresh)
    }

    async fn invalidate_if_same(&self, failed: &Arc<WarmServer>) {
        let mut guard = self.server.lock().await;
        if let Some(existing) = guard.as_ref()
            && Arc::ptr_eq(existing, failed)
            && !existing.is_alive()
        {
            *guard = None;
        }
    }

    /// Pre-warms the read-only `codex app-server` and one idle read-only thread for
    /// `(agent_id, model)` in the background when a busy Codex turn starts.
    pub(super) async fn prewarm(
        &self,
        app: &crate::edge::App,
        agent_id: &str,
        model: Option<&str>,
        instructions: &str,
    ) {
        let Ok(_login) = crate::pool::Service::use_login(app, "codex").await else {
            return;
        };
        let Ok(server) = self.get_or_spawn().await else {
            return;
        };
        let model_key = model.unwrap_or("").trim().to_owned();
        let has_idle = server
            .idle_threads
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(&(agent_id.to_owned(), model_key.clone()));
        if !has_idle
            && let Ok(tid) = server
                .start_thread(model, instructions, INIT_TIMEOUT)
                .await
        {
            server.return_idle_thread(agent_id, &model_key, tid, 0);
        }
    }

    /// Runs a strictly read-only `ConversationDirector` call on the warm `codex app-server`,
    /// falling back to `None` (caller uses `once::read_on`) if unavailable.
    pub(super) async fn read(
        &self,
        app: &crate::edge::App,
        agent_id: &str,
        reading: &Reading,
        timeout: Duration,
    ) -> Result<String, String> {
        let _login = crate::pool::Service::use_login(app, "codex")
            .await
            .map_err(|_| "The login lock is unavailable".to_owned())?;
        let server = self.get_or_spawn().await?;
        let result = server.read_turn(agent_id, reading, timeout).await;
        if result.is_err() {
            self.invalidate_if_same(&server).await;
        }
        result
    }

    /// Drops any idle warm read-only threads owned by `agent_id` once its busy turn finishes.
    pub(super) async fn evict_agent(&self, agent_id: &str) {
        let server = self.server.lock().await.clone();
        if let Some(server) = server {
            server.evict_agent(agent_id);
        }
    }
}

fn current_fingerprint() -> ServerFingerprint {
    let program = clarp_backend::program("codex").unwrap_or_else(|| "codex".to_owned());
    let codex_home = std::env::var(CODEX_HOME)
        .ok()
        .filter(|dir| !dir.trim().is_empty());
    let login_path = codex_home
        .as_deref()
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".codex"))
        })
        .map(|dir| dir.join("auth.json"));
    let login_mtime = login_path
        .as_deref()
        .and_then(|path| std::fs::metadata(path).ok())
        .and_then(|meta| meta.modified().ok());
    ServerFingerprint {
        program,
        codex_home,
        login_mtime,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    async fn warm_server_multiplexes_read_turns_and_reuses_agent_thread() {
        let dir = std::env::temp_dir().join(format!("clarp-codex-warm-{}", crate::ids::hex(8)));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake-codex");
        let thread_starts = dir.join("thread_starts.txt");
        let body = format!(
            r#"#!/usr/bin/env python3
import json, pathlib, sys

if sys.argv[1:2] != ["app-server"]:
    sys.exit(2)

counter = 0
for line in sys.stdin:
    msg = json.loads(line)
    method = msg.get("method")
    req_id = msg.get("id")
    if method == "initialize":
        print(json.dumps({{"jsonrpc":"2.0","id":req_id,"result":{{"ok":True}}}}), flush=True)
    elif method == "thread/start":
        counter += 1
        with open({starts:?}, "a") as fh:
            fh.write(f"thread-{{counter}}\n")
        print(json.dumps({{"jsonrpc":"2.0","id":req_id,"result":{{"thread":{{"id":f"thread-{{counter}}"}}}}}}), flush=True)
    elif method == "turn/start":
        tid = msg["params"]["threadId"]
        asked = msg["params"]["input"][0]["text"]
        print(json.dumps({{"jsonrpc":"2.0","id":req_id,"result":{{"turn":{{"id":"turn-1"}}}}}}), flush=True)
        reply = json.dumps({{"action":"reply_now","text":f"echo:{{tid}}:{{asked}}","reason":None,"mode":None,"updated_brief":None,"user_ack":None,"kind":None}})
        print(json.dumps({{"jsonrpc":"2.0","method":"item/completed","params":{{"threadId":tid,"item":{{"id":"item_0","type":"agentMessage","text":reply}}}}}}), flush=True)
        print(json.dumps({{"jsonrpc":"2.0","method":"turn/completed","params":{{"threadId":tid,"turn":{{"id":"turn-1","status":"completed"}}}}}}), flush=True)
"#,
            starts = thread_starts.to_string_lossy()
        );
        std::fs::write(&script, body).unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();

        let fp = ServerFingerprint {
            program: script.to_string_lossy().into_owned(),
            codex_home: None,
            login_mtime: None,
        };
        let server = WarmServer::spawn(fp).await.unwrap();
        let reading = Reading {
            instructions: "Read only.".into(),
            asked: "first".into(),
            schema: crate::casual_director::actions::ACTION_SCHEMA.into(),
            model: Some("gpt-6.3-astra".into()),
            effort: Some("low".into()),
            read_dir: None,
        };

        let first = server
            .read_turn("agent-a", &reading, Duration::from_secs(5))
            .await
            .unwrap();
        assert!(first.contains("echo:thread-1:first"), "{first}");

        // Second call for the same agent reuses `thread-1` without another `thread/start`.
        let second_reading = Reading {
            asked: "second".into(),
            ..reading.clone()
        };
        let second = server
            .read_turn("agent-a", &second_reading, Duration::from_secs(5))
            .await
            .unwrap();
        assert!(second.contains("echo:thread-1:second"), "{second}");

        // Different agent gets an isolated thread (`thread-2`), never reusing agent-a's thread.
        let other = server
            .read_turn("agent-b", &reading, Duration::from_secs(5))
            .await
            .unwrap();
        assert!(other.contains("echo:thread-2:first"), "{other}");

        let starts = std::fs::read_to_string(&thread_starts).unwrap();
        assert_eq!(starts.lines().count(), 2);

        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
