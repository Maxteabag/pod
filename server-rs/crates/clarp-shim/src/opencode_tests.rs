//! A turn on a server that falls silent, against a stand-in for `opencode serve`.
#![allow(clippy::unwrap_used)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use super::*;

/// Tells a prompt's events and then, while `SILENT` starts of it are not over, nothing more, not
/// even its heartbeat; a later start answers. It never heeds a TERM. `CALLS` names what the
/// first answer holds beside its words, and whether the events tell of it.
const STAND_IN: &str = r##"#!/usr/bin/env python3
import json, os, pathlib, signal, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
root = pathlib.Path(__file__).parent
SILENT, CALLS = @SILENT@, "@CALLS@"
signal.signal(signal.SIGTERM, signal.SIG_IGN)
def note(line):
    with open(root / "log", "a") as f: f.write(line + "\n")
starts = root / "starts"
nth = int(starts.read_text()) + 1 if starts.exists() else 1
starts.write_text(str(nth))
note(f"start {nth} {os.getpid()}")
prompted = threading.Event()
def message(role, **more):
    return {"type": "message.updated", "properties": {"info": {"sessionID": "ses_a", "role": role, **more}}}
def part(kind, **more):
    return {"type": "message.part.updated", "properties": {"part": {
        "type": kind, "sessionID": "ses_a", "messageID": f"msg_a{nth}", **more}}}
def events():
    yield message("user", id=f"msg_u{nth}")
    yield message("assistant", id=f"msg_a{nth}", parentID=f"msg_u{nth}")
    yield part("step-start", id=f"prt_s{nth}")
    yield part("text", id=f"prt_t{nth}", text=f"words {nth}")
    if nth <= SILENT:
        if CALLS == "told": yield part("tool", id="prt_c", tool="bash", state={"status": "running"})
        if CALLS == "answered": yield part("step-finish", id="prt_f", reason="stop")
        time.sleep(60)
    yield part("step-finish", id=f"prt_f{nth}", reason="stop")
    yield {"type": "session.status", "properties": {"sessionID": "ses_a", "status": {"type": "idle"}}}
class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a): pass
    def answer(self, value, code=200):
        raw = json.dumps(value).encode()
        self.send_response(code); self.send_header("Content-Length", str(len(raw))); self.end_headers()
        self.wfile.write(raw)
    def do_GET(self):
        path = self.path.split("?")[0]
        if path == "/event":
            self.send_response(200); self.send_header("Content-Type", "text/event-stream")
            self.send_header("Connection", "close"); self.end_headers()
            prompted.wait(10)
            for event in events():
                self.wfile.write(b"data: " + json.dumps(event).encode() + b"\n\n"); self.wfile.flush()
            time.sleep(60)
        if path.endswith("/message"):
            called = [{"type": "tool"}] if CALLS == "stored" else []
            return self.answer([
                {"info": {"id": "msg_before", "role": "user"}, "parts": []},
                {"info": {"id": "msg_u1", "role": "user"}, "parts": []},
                {"info": {"id": "msg_a1", "role": "assistant", "parentID": "msg_u1"}, "parts": called}])
        self.answer({"id": "ses_a"})
    def do_POST(self):
        self.rfile.read(int(self.headers.get("Content-Length") or 0))
        if self.path.split("?")[0].endswith("/prompt_async"): note("prompt"); prompted.set()
        self.answer({"id": "ses_a"})
    def do_DELETE(self):
        note("delete " + self.path.split("?")[0].split("/")[-1]); self.answer(True)
server = ThreadingHTTPServer(("127.0.0.1", 0), H); server.daemon_threads = True
print(f"opencode server listening on http://127.0.0.1:{server.server_address[1]}", flush=True)
server.serve_forever()
"##;

struct Ran {
    ended: std::result::Result<(), String>,
    /// The record's lines of the answer: each part's id and its words.
    words: Vec<(String, String)>,
    /// What the servers were asked, without their process ids.
    log: Vec<String>,
    /// The processes of the servers that were started.
    servers: Vec<i32>,
}

fn ran(name: &str, silent: u32, calls: &str) -> Ran {
    let dir: PathBuf =
        std::env::temp_dir().join(format!("opencode-silent-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let program = dir.join("opencode");
    let script = STAND_IN
        .replace("@SILENT@", &silent.to_string())
        .replace("@CALLS@", calls);
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let stop = Arc::new(Mutex::new(Stop::default()));
    let binary = program.to_str().unwrap();
    let (server, listens) = start_server(binary, "word", &stop).unwrap();
    let mut words = Vec::new();
    let ended = turn(
        binary,
        "word",
        (server, listens.unwrap()),
        &json!({"prompt": "hi", "session": "ses_a"}),
        &stop,
        Duration::from_millis(1500),
        &mut |line| {
            let part = &line["properties"]["part"];
            if part["type"] == "text" {
                let word = |name: &str| part[name].as_str().unwrap().to_owned();
                words.push((word("id"), word("text")));
            }
            Ok(())
        },
    )
    .map_err(|why| why.to_string());
    let said = std::fs::read_to_string(dir.join("log")).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let mut servers = Vec::new();
    let log = said
        .lines()
        .map(|line| match line.strip_prefix("start ") {
            Some(start) => {
                let (nth, pid) = start.split_once(' ').unwrap();
                servers.push(pid.parse().unwrap());
                format!("start {nth}")
            }
            None => line.to_owned(),
        })
        .collect();
    Ran {
        ended,
        words,
        log,
        servers,
    }
}

fn told(words: &[(&str, &str)]) -> Vec<(String, String)> {
    let owned = |(id, text): &(&str, &str)| ((*id).to_owned(), (*text).to_owned());
    words.iter().map(owned).collect()
}

#[test]
fn a_turn_whose_server_falls_silent_is_given_once_more_and_told_once() {
    let began = Instant::now();
    let ran = ran("again", 1, "");
    assert_eq!(ran.ended, Ok(()));
    // The first try's messages leave the session, the answer before the prompt, and its words
    // leave the record: what is left is the second answer.
    assert_eq!(
        ran.log,
        [
            "start 1",
            "prompt",
            "start 2",
            "delete msg_a1",
            "delete msg_u1",
            "prompt"
        ]
    );
    assert_eq!(
        ran.words,
        told(&[("prt_t1", "words 1"), ("prt_t1", ""), ("prt_t2", "words 2")])
    );
    // The silent server is killed, not asked for the five seconds a TERM is given.
    assert!(!Path::new(&format!("/proc/{}", ran.servers[0])).exists());
    assert!(began.elapsed() < Duration::from_secs(20));
}

#[test]
fn a_turn_that_may_have_run_a_tool_is_not_given_again() {
    // By the events, and by what the session stored without an event.
    for (name, calls, starts) in [("told", "told", 1), ("stored", "stored", 2)] {
        let ran = ran(name, 1, calls);
        assert_eq!(ran.ended, Err(SILENT.to_owned()), "{name}");
        let prompts = ran.log.iter().filter(|line| *line == "prompt").count();
        assert_eq!((ran.servers.len(), prompts), (starts, 1), "{name}");
        assert!(!ran.log.iter().any(|line| line.starts_with("delete")));
    }
}

#[test]
fn silence_after_the_answer_ends_the_turn_and_a_second_silence_is_said() {
    let ran_once = ran("answered", 1, "answered");
    assert_eq!(ran_once.ended, Ok(()));
    assert_eq!(ran_once.log, ["start 1", "prompt"]);
    let twice = ran("twice", 2, "");
    assert_eq!(twice.ended, Err(SILENT.to_owned()));
    assert_eq!(twice.servers.len(), 2, "one retry, not more");
}
