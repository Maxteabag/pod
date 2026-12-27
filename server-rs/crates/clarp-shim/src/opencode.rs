//! Driver for a single OpenCode server. Only the driver knows the server's password.
use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use clarp_tool_args::opencode;
use nix::sys::signal::{SigSet, Signal, kill};
use nix::unistd::Pid;
use serde_json::{Value, json};

use crate::opencode_follow as follow;
use crate::opencode_http::{Client, Result, component, port};

struct Server(Child, Arc<Mutex<Stop>>);

fn leave_stop_to_shim(stop: &Mutex<Stop>) {
    if stop
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .requested
    {
        // The abort thread ends this process by signal. In particular an idle
        // event caused by that abort must not let main return success.
        loop {
            std::thread::park();
        }
    }
}
impl Server {
    /// Ends a server whose event loop is stuck: it never gets to a TERM, and grows by hundreds
    /// of megabytes a second while it is asked. Dropped after this, it is only waited for.
    fn kill(&self) {
        let _ = kill(Pid::from_raw(self.0.id() as i32), Signal::SIGKILL);
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        // TERM lets the server close the MCP and language servers it started.
        // The observer leaves the pid waitable until the watchdog has finished.
        leave_stop_to_shim(&self.1);
        let pid = self.0.id();
        let server = Pid::from_raw(pid as i32);
        let _ = kill(server, Signal::SIGTERM);
        std::thread::scope(|scope| {
            let (ended, wait) = mpsc::channel::<()>();
            scope.spawn(move || {
                if matches!(
                    wait.recv_timeout(Duration::from_secs(5)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ) {
                    let _ = kill(server, Signal::SIGKILL);
                }
            });
            let _ = super::observe_exit(pid);
            let _ = ended.send(());
        });
        let _ = self.0.wait();
        leave_stop_to_shim(&self.1);
    }
}

#[derive(Default)]
struct Stop {
    requested: bool,
    session: Option<(Client, String)>,
}

fn stop_handle() -> Result<Arc<Mutex<Stop>>> {
    let mut signals = SigSet::empty();
    signals.add(Signal::SIGUSR1);
    signals.thread_block()?;
    let stop = Arc::new(Mutex::new(Stop::default()));
    let watched = stop.clone();
    std::thread::spawn(move || {
        if signals.wait().is_ok() {
            let session = {
                let mut state = watched
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state.requested = true;
                state.session.clone()
            };
            if let Some((client, path)) = session {
                let _ = client.post(&format!("{path}/abort"), None, 3);
            }
            // Ending the driver releases the outer shim's wait immediately.
            // The shim terminates the server and any other members of this group.
            let _ = kill(Pid::this(), Signal::SIGTERM);
            // If the kernel could not deliver TERM, the outer shim still owns escalation.
            loop {
                std::thread::park();
            }
        }
    });
    Ok(stop)
}

/// Where a line of the turn's record goes.
type Emit<'a> = &'a mut dyn FnMut(&Value) -> Result<()>;

fn emit(value: &Value) -> Result<()> {
    let mut out = io::stdout().lock();
    serde_json::to_writer(&mut out, value)?;
    out.write_all(b"\n")?;
    out.flush()?;
    Ok(())
}

/// Opens the turn's session, new or `prior`: its id, and the client of the folder it runs in.
fn open(client: Client, prior: &str) -> Result<(String, Client)> {
    let (sid, folder) = client.open_session(prior)?;
    // A session made in another folder is run, and heard from, only there (issue 921).
    let client = match client.for_session(&folder) {
        Some(moved) => {
            eprintln!(
                "clarp-shim: OpenCode: session {sid} runs in {folder}, not in {}; the turn follows it there",
                client.directory()
            );
            moved
        }
        None => client,
    };
    Ok((sid, client))
}

/// How following a turn on one server ended.
enum Heard {
    /// The turn is over.
    Done,
    /// The server fell silent, with what the turn had done by then.
    Silent(Seen),
}

/// Prompts the session and follows it until the turn is over or the server falls silent.
fn follow(
    client: &Client,
    sid: &str,
    request: &Value,
    stop: &Mutex<Stop>,
    silence: Duration,
    emit: Emit<'_>,
) -> Result<Heard> {
    let session = format!("/session/{}", component(sid));
    let stream = client.subscribe()?;
    let body = follow::body(
        request["prompt"].as_str().unwrap_or_default(),
        request["model"].as_str().unwrap_or_default(),
        request["effort"].as_str().unwrap_or_default(),
    );
    {
        let mut state = stop
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.requested {
            return Err("turn stopped".into());
        }
        state.session = Some((client.clone(), session.clone()));
    }
    client.post(&format!("{session}/prompt_async"), Some(&body), 30)?;
    let mut turn = follow::Follow::new(sid);
    let mut seen = Seen::default();
    loop {
        let ev = match stream.recv_timeout(silence) {
            Ok(ev) => ev,
            Err(mpsc::RecvTimeoutError::Timeout) => return Ok(Heard::Silent(seen)),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(SERVER_ENDED.into()),
        };
        seen.note(sid, &ev);
        if turn.see(client, &ev, emit)? {
            return Ok(Heard::Done);
        }
    }
}

/// What the events of a turn told of it, for when its server falls silent.
#[derive(Default)]
struct Seen {
    /// The message OpenCode stored the prompt as.
    prompt: Option<String>,
    /// A tool was called, by the session or one it started.
    tool: bool,
    /// The model's answer ended, and nothing began after it.
    answered: bool,
    /// The parts of the answer that were told, by their ids, each with its message.
    texts: BTreeMap<String, String>,
}

impl Seen {
    fn note(&mut self, sid: &str, ev: &Value) {
        let props = &ev["properties"];
        let (info, part) = (&props["info"], &props["part"]);
        match ev["type"].as_str() {
            Some("message.updated") if info["sessionID"] == sid && info["role"] == "user" => {
                if self.prompt.is_none() {
                    self.prompt = info["id"].as_str().map(str::to_owned);
                }
            }
            // The server runs this turn alone: any call on it is the turn's.
            Some("message.part.updated") if part["type"] == "tool" => self.tool = true,
            Some("message.part.updated") if part["sessionID"] == sid => {
                match part["type"].as_str() {
                    Some("step-start") => self.answered = false,
                    Some("step-finish") => self.answered = part["reason"] == "stop",
                    Some("text") => {
                        if let (Some(id), Some(message)) =
                            (part["id"].as_str(), part["messageID"].as_str())
                        {
                            self.texts.insert(id.to_owned(), message.to_owned());
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// Takes the turn's messages out of the session on a new server, and what was told of the
    /// answer out of the turn's record, so that the prompt can be given once more. False, with
    /// nothing changed, where a tool may have run or the session is not as the events told it.
    fn take_back(&self, client: &Client, sid: &str, emit: Emit<'_>) -> Result<bool> {
        let Some(prompt) = self.prompt.as_deref().filter(|_| !self.tool) else {
            return Ok(false);
        };
        let path = format!("/session/{}/message", component(sid));
        let stored = client.get(&format!("{path}?limit=50"), 30)?;
        let stored = stored.as_array().map_or(&[][..], Vec::as_slice);
        let Some(at) = stored.iter().position(|m| m["info"]["id"] == prompt) else {
            return Ok(false);
        };
        // Everything from the prompt on is the turn's. A call it stored but never told of may
        // have run.
        let turn = &stored[at..];
        let called = |m: &Value| {
            let parts = m["parts"].as_array().map_or(&[][..], Vec::as_slice);
            parts.iter().any(|part| part["type"] == "tool")
        };
        let answers = |m: &Value| m["info"]["parentID"] == prompt;
        if turn.iter().any(called) || !turn[1..].iter().all(answers) {
            return Ok(false);
        }
        for id in turn.iter().rev().filter_map(|m| m["info"]["id"].as_str()) {
            let status = client.delete(&format!("{path}/{}", component(id)), 30)?;
            if !(200..300).contains(&status) {
                return Err(format!("OpenCode kept a message of the turn (HTTP {status})").into());
            }
        }
        for (id, message) in self.texts.iter().filter(|(_, message)| *message != prompt) {
            emit(
                &json!({"type":"message.part.updated", "properties":{"part":{
                "id":id, "sessionID":sid, "messageID":message, "type":"text", "text":""}}}),
            )?;
        }
        Ok(true)
    }
}

/// Runs the turn on `server`. A server that falls silent is killed. If the answer had ended, so
/// has the turn; if no tool was called, the turn is given once more to a new server.
fn turn(
    binary: &str,
    password: &str,
    (server, port): (Server, u16),
    request: &Value,
    stop: &Arc<Mutex<Stop>>,
    silence: Duration,
    emit: Emit<'_>,
) -> Result<()> {
    let directory = std::env::current_dir()?.display().to_string();
    let prior = request["session"].as_str().unwrap_or_default();
    let (sid, client) = open(Client::new(port, password, directory.clone()), prior)?;
    let sid = if request["fork"] == true {
        client.fork_session(&sid)?
    } else {
        sid
    };
    emit(&json!({"type":"session", "sessionID":sid}))?;
    let Heard::Silent(seen) = follow(&client, &sid, request, stop, silence, emit)? else {
        return Ok(());
    };
    // A Stop that comes from here on finds no session to abort, and ends the driver at once.
    stop.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .session = None;
    server.kill();
    drop(server);
    if seen.answered {
        eprintln!("clarp-shim: OpenCode: the server fell silent after its answer, and was killed");
        return Ok(());
    }
    if seen.tool || stop_requested(stop) {
        return Err(SILENT.into());
    }
    eprintln!("clarp-shim: OpenCode: the server fell silent and was killed; the turn starts again");
    let (server, Some(port)) = start_server(binary, password, stop)? else {
        return Err(SILENT.into());
    };
    let (sid, client) = open(Client::new(port, password, directory), &sid)?;
    if !seen.take_back(&client, &sid, emit)? {
        return Err(SILENT.into());
    }
    match follow(&client, &sid, request, stop, silence, emit)? {
        Heard::Done => Ok(()),
        Heard::Silent(seen) => {
            server.kill();
            if seen.answered {
                Ok(())
            } else {
                Err(SILENT.into())
            }
        }
    }
}

/// How long a turn waits for its server's next event. OpenCode sends `server.heartbeat` every
/// 10 s whatever its session does (a long tool call included), so three missed ones mean its
/// event loop is stuck.
const SILENCE: Duration = Duration::from_secs(30);

/// What the turn ends with when its server's event stream ended: the server went away.
const SERVER_ENDED: &str = "OpenCode server stopped before the turn finished";
/// What the turn ends with when its server still ran but stopped answering.
const SILENT: &str = "OpenCode stopped answering: it sent nothing for 30 seconds, not even its \
                      heartbeat, so the turn was ended. Send the message again.";

/// How long the turn's server waits before each new start after one that ended before it said
/// where it listens: two servers opening OpenCode's database at the same moment (the lane's,
/// started beside the agent's turn, and the turn's own) can find it locked, and one of them ends
/// at once (issue 908 for the lane's).
const START_AGAIN_AFTER: [Duration; 2] = [Duration::from_millis(500), Duration::from_secs(1)];

fn stop_requested(stop: &Mutex<Stop>) -> bool {
    stop.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .requested
}

/// Starts `opencode serve` behind `password`: the server, and where it listens if it said so.
fn start_server(
    binary: &str,
    password: &str,
    stop: &Arc<Mutex<Stop>>,
) -> Result<(Server, Option<u16>)> {
    let child = Command::new(binary)
        .args(["serve", "--hostname", "127.0.0.1", "--port", "0"])
        .env("OPENCODE_SERVER_PASSWORD", password)
        .envs(opencode::without_audit())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut server = Server(child, stop.clone());
    let stdout = server.0.stdout.take().ok_or("missing server stdout")?;
    let listens = port(stdout);
    Ok((server, listens))
}

pub fn run(binary: &str) -> Result<u8> {
    let stop = stop_handle()?;
    let req: Value = serde_json::from_reader(io::stdin().lock())?;
    let mut random = [0u8; 24];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
    let password = STANDARD.encode(random);
    let (mut server, mut listens) = start_server(binary, &password, &stop)?;
    // A server that ended before it listened is started again before the turn falls back to
    // `opencode run`, which tells nothing of OpenCode's retries: a provider's refusal of the
    // account (a free tier's limit) would keep that turn waiting out OpenCode's retry, told
    // nothing, where the server's events end it at once (issue 923).
    for wait in START_AGAIN_AFTER {
        if listens.is_some() || stop_requested(&stop) {
            break;
        }
        drop(server);
        eprintln!(
            "clarp-shim: OpenCode: the turn's server ended before it listened; started once more"
        );
        std::thread::sleep(wait);
        (server, listens) = start_server(binary, &password, &stop)?;
    }
    if let Some(port) = listens {
        turn(
            binary,
            &password,
            (server, port),
            &req,
            &stop,
            SILENCE,
            &mut emit,
        )?;
        Ok(0)
    } else {
        drop(server);
        if stop_requested(&stop) {
            return Err("turn stopped".into());
        }
        let mut args = opencode::command(
            req["session"].as_str().unwrap_or(""),
            req["model"].as_str().unwrap_or(""),
            req["effort"].as_str().unwrap_or(""),
            true,
        );
        args.push(req["prompt"].as_str().ok_or("missing prompt")?.to_owned());
        use std::os::unix::process::CommandExt;
        Err(Command::new(binary)
            .args(args)
            .envs(opencode::without_audit())
            .stdin(Stdio::null())
            .exec()
            .into())
    }
}

#[cfg(test)]
#[path = "opencode_tests.rs"]
mod tests;
