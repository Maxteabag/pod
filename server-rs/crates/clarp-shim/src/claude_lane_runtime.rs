//! One process keeps an agent's Claude Code between its chat turns: the stream-json driver of
//! the lane layer (issue 761). What every lane keeps for itself (its options, locks, turn file,
//! idle clock, login and sockets) is in the `lane_*` modules.
//!
//! Claude Code is started once, `claude -p --input-format stream-json --resume <session>`, and
//! kept. Each attempt the Host gives the lane gets a spool of its own, written as a turn's own
//! shim writes one (`spawned`, `input-open`, every line Claude Code prints, `exited`), so the
//! Host reads a lane's turn as it reads any other:
//!
//! - the turn's message is written to Claude Code's input once its spool is made;
//! - more of the user's words come on the attempt's socket as a line for the input, while the
//!   input is open, until the turn's first `result`, as with `--stdin-until result`;
//! - the attempt ends at the `result` that settles every message written into it (its
//!   `user_message_uuids`): a message read after a `result` is a turn of its own in the same
//!   process, and its own `result` settles it;
//! - a Stop is Claude Code's interrupt on its input; it answers with the turn's `result` and
//!   keeps running. One that does not answer within the Stop's time is ended with its group.
//!
//! The lane leaves when it is retired or idle, when the login changed, when Claude Code exits,
//! after an answer of Claude Code's own (to the end of a background command), after a turn that
//! ended in an error (a usage limit among them: the pool takes it from there as today) and after
//! a compaction (the next turn starts a new process on the shortened conversation).
//!
//! How a background command ends is heard only by the process that started it. So while one runs
//! the lane is not idle, and of those reasons only a retirement, another login and Claude Code's
//! exit still end the process: the others wait for the last command, and turns go on running on
//! it meanwhile. A watcher, which has the model asked at each line it reads, keeps nothing: it is
//! ended at Claude Code's first answer of its own, and when the lane leaves.

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
use std::time::{Duration, Instant};

use clarp_shim::Reply;
use clarp_shim::claude_lane::{Claim, LOGIN_CHANGED, Request, Snapshot, key};
use clarp_spool::{MAX_OUTPUT_CHUNK, SpoolWriter};
use serde_json::{Value, json};

use crate::lane_login::Login;
use crate::lane_own::{Idle, Own, hold_owner, lock_exclusive, name_tool};
use crate::lane_socket::{Socket, TurnAsk, write};

mod attempt;
mod behind;
mod chosen;

use behind::Behind;
use chosen::Chosen;

/// How long a Stop that named no time gives Claude Code to answer its interrupt.
const STOP_GRACE: Duration = Duration::from_secs(5);
/// How long a lane that leaves gives Claude Code to end by itself once its input is closed.
const EXIT_LIMIT: Duration = Duration::from_secs(2);
/// How long a new lane waits for the conversation's own process (the turn that ran beside it)
/// to let the conversation go.
const THREAD_WAIT: Duration = Duration::from_secs(10);
const READ_AT_ONCE: usize = 64 * 1024;

pub(super) enum Input {
    /// A whole line Claude Code printed.
    Line(String),
    /// Claude Code closed its output: it has gone.
    Gone,
    Control(Request, UnixStream),
    Follow((u64, u32), UnixStream),
    /// A Stop on the attempt's socket, with how long Claude Code has to end the turn.
    Stop((u64, u32), u64, UnixStream),
    /// A line for Claude Code's input, for the attempt.
    Stdin((u64, u32), String, UnixStream),
    /// A request the Claude lane does not take.
    Refused(UnixStream),
}

impl Input {
    fn control(request: Request, stream: UnixStream) -> Self {
        Self::Control(request, stream)
    }

    fn turn(attempt: (u64, u32), ask: TurnAsk, stream: UnixStream) -> Self {
        match ask {
            TurnAsk::Follow => Self::Follow(attempt, stream),
            TurnAsk::Stop(grace_ms) => Self::Stop(attempt, grace_ms, stream),
            TurnAsk::Stdin(data) => Self::Stdin(attempt, data, stream),
            TurnAsk::Steer(..) => Self::Refused(stream),
        }
    }
}

/// The account Claude Code's own file says is logged in: a refreshed token of the same account
/// keeps the lane, a seat switch to another retires it. A key login names its key there
/// instead; a file that names neither is one account, whatever else in it changes, since Claude
/// Code rewrites that file at every start.
fn account(said: &Value) -> Option<&str> {
    said["oauthAccount"]["accountUuid"]
        .as_str()
        .or(said["primaryApiKey"].as_str())
        .or(Some(""))
}

/// The login Claude Code's credentials file holds: its refresh token, which a new login, a
/// pasted token or a switch that writes only this file changes, and an access token's refresh
/// does not. A file with none (a key login) is one login. Hashed by the login check, never
/// shown.
fn credentials(said: &Value) -> Option<&str> {
    said["claudeAiOauth"]["refreshToken"].as_str().or(Some(""))
}

pub(super) fn from_args(mut args: impl Iterator<Item = String>) -> io::Result<()> {
    let (Some(socket), Some(options), None) = (args.next(), args.next(), args.next()) else {
        return Err(io::Error::other("usage: claude-lane SOCKET OPTIONS_FILE"));
    };
    let options = serde_json::from_reader(fs::File::open(options)?).map_err(io::Error::other)?;
    run(Path::new(&socket), options)
}

fn run(path: &Path, mut options: Value) -> io::Result<()> {
    let _ = nix::unistd::setsid();
    let own = Own::take(&mut options);
    let owned: Vec<PathBuf> = options[key::OWNED_FILES]
        .as_array()
        .map(|files| {
            files
                .iter()
                .filter_map(|file| file.as_str().map(PathBuf::from))
                .collect()
        })
        .unwrap_or_default();
    let lock = hold_owner(path)?;
    let result = (|| {
        // One writer per conversation: the lane holds it from before Claude Code starts until
        // Claude Code has been reaped.
        let held_thread = own
            .thread_lock
            .as_deref()
            .map(wait_for_thread)
            .transpose()?;
        match fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let (send, input) = mpsc::sync_channel(256);
        let listener = Socket::control(path, send.clone(), Input::control)?;
        let login = Login::read(&mut options, |value| account(value).map(str::to_owned))?;
        // The credentials are a second login file, read the same way with no lock of its own.
        let credentials = Login::read(
            &mut json!({ clarp_shim::lane::key::LOGIN_FILE: options[key::CREDENTIALS_FILE].take() }),
            |value| credentials(value).map(str::to_owned),
        )?;
        let session = options[key::SESSION]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let cwd = options[key::CWD].as_str().map(PathBuf::from);
        let program = options[key::TOOL_PROGRAM]
            .as_str()
            .ok_or_else(|| io::Error::other("the Claude lane names no program"))?
            .to_owned();
        let args: Vec<String> = options[key::ARGS]
            .as_array()
            .map(|args| {
                args.iter()
                    .filter_map(|arg| arg.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        // Started through the shim's `tool-child`, so Claude Code ends with the lane's process.
        let mut command = crate::tool_child::command(&program);
        command
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0);
        if let Some(cwd) = &cwd {
            command.current_dir(cwd);
        }
        let mut child = command.spawn()?;
        // Claude Code leads a group of its own: named in the owner lock, so a lane that hangs on
        // its way out is ended with it.
        if let Err(error) = name_tool(&lock, child.id()) {
            eprintln!("clarp-shim: the lane could not name its tool in its owner lock: {error}");
        }
        let stdin = child.stdin.take();
        if let Some(stdout) = child.stdout.take() {
            let relay = send.clone();
            std::thread::Builder::new()
                .name("claude-lane-out".into())
                .spawn(move || lines(stdout, &relay))?;
        }
        if let Some(mut stderr) = child.stderr.take() {
            // What Claude Code says on its error stream is the lane's log, never a turn's.
            std::thread::Builder::new()
                .name("claude-lane-err".into())
                .spawn(move || {
                    let _ = io::copy(&mut stderr, &mut io::stderr());
                })?;
        }
        let idle = Idle::new(own.idle);
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        let agent = name.strip_suffix("-cll").unwrap_or(&name).to_owned();
        let mut lane = Lane {
            child,
            stdin,
            _thread_lock: held_thread,
            own,
            idle,
            login,
            credentials,
            stale_login: false,
            thread: session,
            cwd,
            send,
            input,
            turn: None,
            claims: 0,
            memory: None,
            revision: 0,
            watchers: Vec::new(),
            leave_after: false,
            renew: false,
            chosen: Chosen::of(&args),
            behind: Behind::default(),
            agent,
            stops: 0,
            retire_reply: None,
        };
        println!("ready");
        io::stdout().flush()?;
        let served = lane.serve();
        // No longer answered from here on: the socket goes first, so a Host that asks finds a
        // lane on its way out (nobody listens), never a busy one that is slow to answer.
        // Dropped under the owner lock so it can never remove a replacement's socket (issue #790).
        drop(listener);
        let retired = lane.leave();
        let state = lane.inspect();
        // The locks witness Claude Code's real lifetime: it has been reaped before either is
        // let go.
        drop(lane);
        Ok((served, retired.map(|stream| (stream, state))))
    })();
    for file in &owned {
        let _ = fs::remove_file(file);
    }
    drop(lock);
    let (served, retired) = result?;
    if let Some((mut stream, state)) = retired {
        let _ = write(&mut stream, &json!({"ok": true, "state": state}));
    }
    served
}

/// Takes the conversation's lock. The turn that ran beside a new lane may still be letting it
/// go: it is waited for, not long.
fn wait_for_thread(lock: &Path) -> io::Result<fs::File> {
    let until = Instant::now() + THREAD_WAIT;
    loop {
        match lock_exclusive(lock) {
            Ok(file) => return Ok(file),
            Err(_) if Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
            Err(error) => return Err(error),
        }
    }
}

/// Every whole line Claude Code prints, to the lane's loop.
fn lines(mut stdout: impl Read, relay: &SyncSender<Input>) {
    let mut held = Vec::new();
    let mut chunk = vec![0; READ_AT_ONCE];
    loop {
        let read = match stdout.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        held.extend_from_slice(&chunk[..read]);
        let went = clarp_shim::take_lines(&mut held, MAX_OUTPUT_CHUNK, |line| {
            relay.send(Input::Line(line)).is_ok()
        });
        if !went {
            return;
        }
    }
    if !held.is_empty() {
        let _ = relay.send(Input::Line(String::from_utf8_lossy(&held).into_owned()));
    }
    let _ = relay.send(Input::Gone);
}

/// The attempt the lane runs.
struct Turn {
    claim: Claim,
    writer: SpoolWriter,
    /// Its socket, for as long as the lane runs it.
    _socket: Socket,
    followers: Vec<UnixStream>,
    /// The messages written into it that no `result` has settled yet.
    unsettled: BTreeSet<String>,
    /// More words may be written: until its first `result`.
    open: bool,
    /// A Stop interrupted it, and when Claude Code is ended if it has not answered.
    stop_by: Option<Instant>,
}

struct Lane {
    child: Child,
    stdin: Option<ChildStdin>,
    /// Held, never read: let go only after Claude Code has been reaped.
    _thread_lock: Option<fs::File>,
    own: Own,
    idle: Idle,
    login: Login,
    credentials: Login,
    stale_login: bool,
    thread: String,
    cwd: Option<PathBuf>,
    send: SyncSender<Input>,
    input: Receiver<Input>,
    turn: Option<Turn>,
    claims: u64,
    /// What the lane held in memory when last weighed, in bytes ([`Lane::weigh`]).
    memory: Option<u64>,
    revision: u64,
    watchers: Vec<UnixStream>,
    /// Claude Code cannot be written to: the lane leaves once its attempt has ended.
    leave_after: bool,
    /// The next turn had better run in a new process (an error, a compaction): the lane leaves
    /// once its attempt has ended and no background command runs.
    renew: bool,
    /// The model and effort Claude Code has now.
    chosen: Chosen,
    /// What runs in Claude Code behind its turns, of any of them.
    behind: Behind,
    /// Whose lane it is, for its log.
    agent: String,
    stops: u64,
    retire_reply: Option<UnixStream>,
}

impl Lane {
    fn inspect(&mut self) -> Snapshot {
        self.revision = self.revision.saturating_add(1);
        Snapshot {
            thread: self.thread.clone(),
            instance: std::process::id(),
            revision: self.revision,
            available: self.is_free() && !self.stale_login,
            claim: self.turn.as_ref().map(|turn| turn.claim.clone()),
            options: self.own.digest.clone(),
            model: self.chosen.model.clone(),
            effort: self.chosen.effort.clone(),
            idle_ms: self.idle.ms(self.works()),
            claims: self.claims,
            memory_bytes: self.memory,
            working: Some(self.works()),
        }
    }

    /// Whether the lane can take a turn, or another model for the next one. Not while Claude Code
    /// has yet to answer a change of model or effort: a turn given now would run on either.
    fn is_free(&self) -> bool {
        self.turn.is_none() && !self.leave_after && !self.chosen.changes()
    }

    /// Whether something runs on the lane: an attempt, or a command an earlier one left behind.
    fn works(&self) -> bool {
        self.turn.is_some() || self.behind.commands()
    }

    /// Whether the lane, with no attempt running, has a reason to leave by itself now.
    fn leaves(&self) -> bool {
        self.turn.is_none() && (self.leave_after || self.renew && !self.behind.commands())
    }

    fn show(&mut self) {
        if self.watchers.is_empty() {
            return;
        }
        let snapshot = self.inspect();
        self.watchers
            .retain_mut(|stream| write(stream, &snapshot).is_ok());
    }

    fn hint(turn: &mut Turn) {
        turn.followers
            .retain_mut(|stream| match stream.write(b"\n") {
                Ok(_) => true,
                Err(error) => error.kind() == io::ErrorKind::WouldBlock,
            });
    }

    fn holds(&self, (turn, attempt): (u64, u32)) -> bool {
        self.turn
            .as_ref()
            .is_some_and(|held| (held.claim.turn, held.claim.attempt) == (turn, attempt))
    }

    /// When the lane next has something to do by itself: end a turn that did not answer a Stop,
    /// or leave after its idle time, which does not run while a background command does.
    fn deadline(&self) -> Option<Instant> {
        match &self.turn {
            Some(turn) => turn.stop_by,
            None => self.idle.deadline(!self.behind.commands()),
        }
    }

    fn serve(&mut self) -> io::Result<()> {
        loop {
            let input = match self.deadline() {
                None => self.input.recv().ok(),
                Some(at) => match self
                    .input
                    .recv_timeout(at.saturating_duration_since(Instant::now()))
                {
                    Ok(input) => Some(input),
                    Err(RecvTimeoutError::Disconnected) => None,
                    Err(RecvTimeoutError::Timeout) => {
                        if self.turn.is_some() {
                            return self.unanswered_stop();
                        }
                        if self.idle.over(!self.behind.commands()) {
                            return Ok(());
                        }
                        continue;
                    }
                },
            };
            match input {
                Some(Input::Line(line)) => {
                    if self.line(&line)? {
                        return Ok(());
                    }
                }
                Some(Input::Control(request, stream)) => {
                    if self.control(request, stream) {
                        return Ok(());
                    }
                }
                Some(Input::Follow(attempt, mut stream)) => {
                    let pid = self.child.id();
                    let held = self.holds(attempt);
                    if let Some(turn) = self.turn.as_mut().filter(|_| held)
                        && turn.followers.len() < 8
                    {
                        let _ = write(&mut stream, &Reply::ok(Some(pid)));
                        let _ = stream.set_nonblocking(true);
                        turn.followers.push(stream);
                    }
                }
                Some(Input::Stop(attempt, grace_ms, mut stream)) => {
                    let grace = Some(Duration::from_millis(grace_ms))
                        .filter(|grace| !grace.is_zero())
                        .unwrap_or(STOP_GRACE);
                    let reply = match self.stop(attempt, grace) {
                        Ok(()) => Reply::ok(Some(self.child.id())),
                        Err(error) => Reply::failed(error.to_string()),
                    };
                    let _ = write(&mut stream, &reply);
                }
                Some(Input::Stdin(attempt, data, mut stream)) => {
                    let reply = match self.steer(attempt, &data) {
                        Ok(()) => Reply::ok(Some(self.child.id())),
                        Err(error) => Reply::failed(error.to_string()),
                    };
                    let _ = write(&mut stream, &reply);
                }
                Some(Input::Refused(mut stream)) => {
                    let _ = write(&mut stream, &Reply::failed("Unsupported lane turn request"));
                }
                Some(Input::Gone) | None => return self.gone(),
            }
        }
    }

    /// True: the lane leaves.
    fn control(&mut self, request: Request, mut stream: UnixStream) -> bool {
        let result = match request {
            Request::Inspect | Request::Watch => {
                let _ = write(&mut stream, &json!({"ok": true, "state": self.inspect()}));
                if request == Request::Watch && self.watchers.len() < 4 {
                    let _ = stream.set_nonblocking(true);
                    self.watchers.push(stream);
                }
                return false;
            }
            Request::CheckLogin => {
                // A file that cannot be read now says nothing of another login: the Host asks
                // again once it is whole, and the next claim reads it in any case.
                let another = [&self.login, &self.credentials]
                    .iter()
                    .any(|login| matches!(login.same(), Ok(false)));
                let reply = if another {
                    json!({"ok": false, "error": "the Claude login changed", "code": LOGIN_CHANGED})
                } else {
                    json!({"ok": true, "state": self.inspect()})
                };
                let _ = write(&mut stream, &reply);
                return false;
            }
            Request::Choose { model, effort } => {
                self.choose(model, effort, stream);
                return self.leaves();
            }
            Request::Prompt { claim, text, token } => self.prompt(claim, &text, token.as_deref()),
            Request::EndTask { task } => self.end_task(&task),
            Request::Retire if self.turn.is_none() => {
                self.retire_reply = Some(stream);
                return true;
            }
            Request::Retire => Err(io::Error::other("the Claude lane still runs a turn")),
        };
        let reply = match result {
            Ok(()) => json!({"ok": true, "state": self.inspect()}),
            // A changed login is said with a code: nothing reached Claude Code, and the Host
            // gives the same attempt to the lane that starts after this one.
            Err(error) if self.stale_login => {
                json!({"ok": false, "error": error.to_string(), "code": LOGIN_CHANGED})
            }
            Err(error) => json!({"ok": false, "error": error.to_string()}),
        };
        let _ = write(&mut stream, &reply);
        self.show();
        self.stale_login || self.leaves()
    }

    fn kill(&mut self) {
        if let Ok(pid) = i32::try_from(self.child.id()) {
            let _ = nix::sys::signal::killpg(
                nix::unistd::Pid::from_raw(pid),
                nix::sys::signal::Signal::SIGKILL,
            );
        }
    }

    /// Ends Claude Code before the lane goes: its input is closed, it is given a moment to end
    /// by itself, and then its group is ended. What answers a retirement is given back.
    fn leave(&mut self) -> Option<UnixStream> {
        self.end_watchers();
        drop(self.stdin.take());
        // Without `/proc` the Host cannot follow a command that outlives this process. Asked
        // so, Claude Code ends its commands and writes their ends before it goes.
        if !cfg!(target_os = "linux")
            && self.behind.commands()
            && let Ok(pid) = i32::try_from(self.child.id())
        {
            let _ = nix::sys::signal::kill(
                nix::unistd::Pid::from_raw(pid),
                nix::sys::signal::Signal::SIGTERM,
            );
        }
        let until = Instant::now() + EXIT_LIMIT;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                _ => {
                    self.kill();
                    let _ = self.child.wait();
                    break;
                }
            }
        }
        // What the group left behind goes with it: a process of the lane must not outlive it.
        self.kill();
        let _ = self.end_turn(None, Some(nix::libc::SIGKILL));
        self.retire_reply.take()
    }
}

/// The id of a stream-json user line, which the `result` that answers it names.
fn uuid_of(line: &str) -> Option<String> {
    let said: Value = serde_json::from_str(line).ok()?;
    said["uuid"]
        .as_str()
        .filter(|uuid| !uuid.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
#[path = "claude_lane_runtime_tests.rs"]
mod tests;
