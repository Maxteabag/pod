//! An optional transport shared by consecutive attempts of the same agent.
//! The ordinary driver still owns every ACP decision, including permissions,
//! steering and cancellation. Only a clean response may return a transport.
use super::*;
use crate::lane_login::Login;
use crate::lane_own::{self, Idle, Own};
use crate::lane_socket::{Socket, write};
use clarp_shim::lane::{Claim, Status, thread_lock};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::sync::mpsc::SyncSender;

const LEASE: &str = "CLARP_AGY_LANE";
const TOKEN: &str = "CLARP_PROVIDER_TURN";
/// The token of a start that is ahead of any turn.
const NO_TURN: &str = "none";
const RELEASE: &str = "_pod_release";

pub(super) struct Lease {
    stream: UnixStream,
    pub(super) initialized: Option<Value>,
}

impl Lease {
    pub(super) fn claim(order: &Order, read_only: bool) -> Result<Option<Self>> {
        let Some(raw) = std::env::var_os(LEASE) else {
            return Ok(None);
        };
        if read_only || order.bound_profile.is_some() {
            return Err("ineligible ACP lane request".into());
        }
        let mut request: Value = serde_json::from_str(&raw.to_string_lossy())?;
        let path = request["socket"].as_str().ok_or("missing ACP lane path")?;
        let mut stream = match UnixStream::connect(path) {
            Ok(stream) => stream,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) && lane_own::lock_exclusive(&clarp_shim::lane::owner_lock(Path::new(
                    path,
                )))
                .is_ok() =>
            {
                // An idle retirement won the race. No work has been written.
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        };
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        request["op"] = json!("claim");
        request["session"] = json!(order.session);
        request["token"] = json!(std::env::var(TOKEN)?);
        write(&mut stream, &request)?;
        let mut reply = String::new();
        io::BufReader::new(&stream).read_line(&mut reply)?;
        let mut reply: Value = serde_json::from_str(&reply)?;
        if reply["ok"] != true {
            return Err("ACP lane refused the attempt".into());
        }
        stream.set_read_timeout(None)?;
        let initialized = reply["initialized"]
            .is_object()
            .then(|| reply["initialized"].take());
        Ok(Some(Self {
            stream,
            initialized,
        }))
    }

    pub(super) fn connect(&self, tx: Sender<Inbound>) -> io::Result<UnixStream> {
        client::read_into(self.stream.try_clone()?, tx);
        self.stream.try_clone()
    }

    pub(super) fn finish(mut self, reuse: Option<(String, Value)>) -> io::Result<()> {
        if let Some((session, initialized)) = reuse {
            write(
                &mut self.stream,
                &json!({ RELEASE: true, "session": session, "initialized": initialized }),
            )?;
        }
        self.stream.shutdown(Shutdown::Write)?;
        // The remote end closes after it has consumed the release. Do not
        // let a queued turn race a still-claimed successful attempt.
        self.stream.set_read_timeout(Some(Duration::from_secs(2)))?;
        let mut byte = [0u8; 1];
        io::Read::read(&mut self.stream, &mut byte).map(|_| ())
    }
}

enum Input {
    Control(Value, UnixStream),
    Driver(u64, Option<Value>),
    Agent(Option<Value>),
}

fn lines(input: impl io::Read + Send + 'static, tx: SyncSender<Input>, generation: Option<u64>) {
    use std::io::Read;
    std::thread::spawn(move || {
        let mut reader = io::BufReader::new(input);
        loop {
            let mut bytes = Vec::new();
            let data = (&mut reader)
                .take(client::LINE_MOST as u64 + 1)
                .read_until(b'\n', &mut bytes)
                .ok()
                .filter(|_| bytes.last() == Some(&b'\n'))
                .and_then(|_| serde_json::from_slice::<Value>(&bytes).ok())
                .filter(Value::is_object);
            let eof = data.is_none();
            let event = match generation {
                Some(id) => Input::Driver(id, data),
                None => Input::Agent(data),
            };
            if tx.send(event).is_err() || eof {
                break;
            }
        }
    });
}

// A large prompt may fill the pipe of a stalled provider. The keeper
// must still see the driver disappear on Stop and reap the entire group.
// The sole writer preserves order. Backpressure never drops a frame into
// the next turn: a blocked transport is discarded as one unit.
fn writer(mut stdin: std::process::ChildStdin, tx: SyncSender<Input>) -> SyncSender<Value> {
    let (send, receive) = mpsc::sync_channel::<Value>(64);
    std::thread::spawn(move || {
        for frame in receive {
            if serde_json::to_writer(&mut stdin, &frame).is_err()
                || stdin.write_all(b"\n").is_err()
                || stdin.flush().is_err()
            {
                let _ = tx.send(Input::Agent(None));
                break;
            }
        }
    });
    send
}

struct Running {
    stream: UnixStream,
    claim: Claim,
    cancelled: bool,
    pending: BTreeMap<u64, u64>,
}

struct Runtime {
    own: Own,
    login: Login,
    program: String,
    idle: Idle,
    thread: String,
    thread_guard: Option<File>,
    child: Option<Agent>,
    input: Option<SyncSender<Value>>,
    current: Option<Running>,
    initialized: Option<Value>,
    generation: u64,
    serial: u64,
    tx: SyncSender<Input>,
    weight: Option<u64>,
    // This last field must outlive the thread lock.
    owner: File,
}

impl Runtime {
    fn status(&self) -> Status {
        let working = self.current.is_some();
        Status {
            thread: self.thread.clone(),
            available: !working,
            claim: self.current.as_ref().map(|r| r.claim.clone()),
            options: self.own.digest.clone(),
            model: None,
            effort: None,
            idle_ms: self.idle.ms(working),
            memory_bytes: self.weight,
            working: Some(working),
        }
    }

    fn hold(&mut self, session: &str) -> Result<()> {
        if !session.is_empty() && self.thread_guard.is_none() {
            let dir = self
                .own
                .thread_locks
                .as_ref()
                .ok_or("no ACP thread directory")?;
            self.thread_guard = Some(lane_own::lock_exclusive(&thread_lock(dir, session))?);
            self.thread = session.to_owned();
        }
        Ok(())
    }

    fn claim(&mut self, request: &Value, mut stream: UnixStream) -> Result<()> {
        let session = request["session"].as_str().ok_or("missing session")?;
        if self.current.is_some()
            || request["digest"] != self.own.digest
            || (self.child.is_some() && (session.is_empty() || self.thread != session))
        {
            write(
                &mut stream,
                &json!({"ok":false,"error":"ACP lane changed or busy"}),
            )?;
            return Ok(());
        }
        if !self.login.acquire()? {
            return Err("ACP login changed".into());
        }
        self.hold(session)?;
        let claim = serde_json::from_value(request["claim"].clone())?;
        let token = request["token"]
            .as_str()
            .filter(|token| !token.is_empty())
            .ok_or("missing turn identity")?;
        let path = self.own.turn_file.as_ref().ok_or("missing turn file")?;
        // The file stays when the turn is over: what it left running, such as a detached job, shows
        // the Host by it whose it is. So a start ahead of a turn leaves the last turn's there.
        if token != NO_TURN {
            lane_own::write_whole(path, token)?;
        }
        if self.child.is_none() {
            let mut child = command(&self.program, &std::env::current_dir()?, false, None)
                .env_remove(TOKEN)
                .env_remove(LEASE)
                .process_group(0)
                .spawn()?;
            let output = child.stdout.take().ok_or("missing ACP stdout")?;
            let input = child.stdin.take().ok_or("missing ACP stdin")?;
            let group = child.id();
            self.child = Some(Agent { child });
            lane_own::name_tool(&self.owner, group)?;
            self.input = Some(writer(input, self.tx.clone()));
            lines(output, self.tx.clone(), None);
        }
        self.generation += 1;
        stream.set_read_timeout(None)?;
        write(
            &mut stream,
            &json!({"ok":true,"initialized":self.initialized}),
        )?;
        lines(stream.try_clone()?, self.tx.clone(), Some(self.generation));
        self.current = Some(Running {
            stream,
            claim,
            cancelled: false,
            pending: BTreeMap::new(),
        });
        Ok(())
    }

    fn release(&mut self, frame: &Value) -> Result<bool> {
        let running = self.current.take().ok_or("release without a claim")?;
        if running.cancelled || !running.pending.is_empty() {
            return Ok(false);
        }
        let session = frame["session"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("missing session")?;
        self.hold(session)?;
        if self.thread != session || !frame["initialized"].is_object() {
            return Ok(false);
        }
        self.initialized = Some(frame["initialized"].clone());
        self.login.release();
        self.idle.reset();
        if let Some(agent) = &self.child {
            self.weight = crate::lane_memory::held(std::process::id(), agent.child.id());
        }
        let _ = running.stream.shutdown(Shutdown::Both);
        Ok(true)
    }

    fn serve(&mut self, events: mpsc::Receiver<Input>) -> Result<Option<UnixStream>> {
        while !self.idle.over(self.current.is_none()) {
            let event = match self.idle.deadline(self.current.is_none()) {
                Some(end) => events
                    .recv_timeout(end.saturating_duration_since(Instant::now()))
                    .ok(),
                None => events.recv().ok(),
            };
            let Some(event) = event else { break };
            match event {
                Input::Control(request, mut stream) => match request["op"].as_str() {
                    Some("inspect") => {
                        let _ = write(&mut stream, &json!({"ok":true,"state":self.status()}));
                    }
                    Some("retire") if self.current.is_none() => return Ok(Some(stream)),
                    Some("claim") => self.claim(&request, stream)?,
                    _ => {
                        let _ = write(&mut stream, &json!({"ok":false,"error":"ACP lane is busy"}));
                    }
                },
                Input::Driver(id, _) if id != self.generation || self.current.is_none() => {}
                Input::Driver(_, Some(frame)) if frame[RELEASE] == true => {
                    if !self.release(&frame)? {
                        break;
                    }
                }
                Input::Driver(_, Some(mut frame)) => {
                    let running = self.current.as_mut().ok_or("missing ACP claim")?;
                    running.cancelled |= frame["method"] == method::SESSION_CANCEL;
                    if frame["method"].is_string()
                        && let Some(id) = frame["id"].as_u64()
                    {
                        // Each per-attempt client numbers from one. Keep ids
                        // unique for the life of the provider connection.
                        self.serial += 1;
                        running.pending.insert(self.serial, id);
                        frame["id"] = json!(self.serial);
                    }
                    self.input
                        .as_ref()
                        .ok_or("missing ACP input")?
                        .try_send(frame)
                        .map_err(|_| "ACP provider input unavailable")?;
                }
                Input::Agent(Some(mut frame)) => {
                    // The peer can announce its menus after a response. Such
                    // metadata is never work on the next prompt.
                    if frame["method"] == method::SESSION_UPDATE
                        && self.current.as_ref().is_none_or(|r| r.pending.is_empty())
                        && matches!(
                            frame["params"]["update"]["sessionUpdate"].as_str(),
                            Some(
                                "available_commands_update"
                                    | "session_info_update"
                                    | "usage_update"
                            )
                        )
                    {
                        continue;
                    }
                    // Never pass unsolicited idle traffic to a later driver.
                    let Some(running) = self.current.as_mut() else {
                        break;
                    };
                    if running.pending.is_empty() {
                        break;
                    }
                    if !self.thread.is_empty()
                        && frame["params"]["sessionId"]
                            .as_str()
                            .is_some_and(|id| id != self.thread)
                    {
                        break;
                    }
                    if !frame["method"].is_string() {
                        let Some(id) = frame["id"]
                            .as_u64()
                            .and_then(|id| running.pending.remove(&id))
                        else {
                            break;
                        };
                        frame["id"] = json!(id);
                    }
                    if frame["error"].is_object() {
                        running.cancelled = true;
                    }
                    write(&mut running.stream, &frame)?;
                }
                Input::Agent(None) | Input::Driver(_, None) => break,
            }
        }
        Ok(None)
    }

    fn shutdown(&mut self) {
        if let Some(running) = self.current.take() {
            let _ = running.stream.shutdown(Shutdown::Both);
        }
        drop(self.input.take());
        if let Some(agent) = &mut self.child {
            let group = Pid::from_raw(-(agent.child.id() as i32));
            if !agent.leaves_within(Duration::from_millis(250)) {
                let _ = kill(group, Signal::SIGTERM);
                if !agent.leaves_within(TERM_WAIT) {
                    let _ = kill(group, Signal::SIGKILL);
                    let _ = agent.child.wait();
                }
            }
        }
    }
}

pub(crate) fn run(mut args: impl Iterator<Item = String>) -> Result<()> {
    let socket = PathBuf::from(args.next().ok_or("missing ACP socket")?);
    let program = args.next().ok_or("missing ACP program")?;
    let mut options: Value =
        serde_json::from_slice(&fs::read(args.next().ok_or("missing ACP options")?)?)?;
    let own = Own::take(&mut options);
    let login = Login::read(&mut options, |_| None)?;
    let idle = Idle::new(Some(own.idle.ok_or("unbounded ACP lane")?));
    let _ = nix::unistd::setsid();
    let owner = lane_own::hold_owner(&socket)?;
    if let Err(error) = fs::remove_file(&socket)
        && error.kind() != io::ErrorKind::NotFound
    {
        return Err(error.into());
    }
    let (tx, events) = mpsc::sync_channel(64);
    let mut runtime = Runtime {
        own,
        login,
        program,
        idle,
        owner,
        thread: String::new(),
        thread_guard: None,
        child: None,
        input: None,
        current: None,
        initialized: None,
        generation: 0,
        serial: 0,
        tx: tx.clone(),
        weight: None,
    };
    let listener = Socket::control(&socket, tx, Input::Control)?;
    println!("ready");
    let result = runtime.serve(events);
    drop(listener);
    runtime.shutdown();
    let state = runtime.status();
    // Reap first, then release the thread and owner locks. Only then can
    // a replacement writer take over or a retirement be acknowledged.
    drop(runtime);
    if let Some(mut reply) = result? {
        let _ = write(&mut reply, &json!({"ok":true,"state":state}));
    }
    Ok(())
}
