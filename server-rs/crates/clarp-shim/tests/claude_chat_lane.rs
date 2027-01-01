//! A kept Claude Code whose turns leave background commands behind: the lane stays for as long as
//! one runs, whatever else would make it leave, and a Stop ends the turn it was meant for.

#![allow(clippy::unwrap_used)]

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use clarp_shim::claude_lane::{Claim, Request};
use clarp_spool::{Entry, ShimEvent, SpoolReader};
use serde_json::{Value, json};

/// A stand-in Claude Code. The file `run` beside it names the background commands that run: each
/// change is told as Claude Code tells it, and it answers the end of one by itself, for as long
/// as the file `slow` is there. A message waits for that answer; its text says how it ends:
/// `hold` at an interrupt, `fail` in an error, `compact` after a compaction, others at once.
/// The model `late` is taken once the file `wait` is gone.
/// `together` is one it reads in one go with a Stop: dropped, with no result. A command named
/// `watch-…` is a watcher: each of its lines, two a second, has the model asked (`asked`).
const CLAUDE: &str = r#"#!/usr/bin/env python3
import json, pathlib, queue, sys, threading, time
root = pathlib.Path(__file__).resolve().parent
def say(kind, **fields):
    print(json.dumps({"type": kind, **fields}), flush=True)
def result(uuids, error=False):
    say("result", subtype="error_during_execution" if error else "success", is_error=error, user_message_uuids=uuids)
lines = queue.Queue()
def read():
    for line in sys.stdin:
        lines.put(json.loads(line))
    lines.put(None)
threading.Thread(target=read, daemon=True).start()
tasks, waiting, runs, together, spoke = [], [], None, None, 0
def listed():
    say("system", subtype="background_tasks_changed",
        tasks=[{"task_id": name, "ambient": name.startswith("ambient")} for name in tasks])
while True:
    try:
        line = lines.get(timeout=0.01)
    except queue.Empty:
        file = root / "run"
        now = file.read_text().split() if file.exists() else []
        if now != tasks:
            ended, new, tasks = set(tasks) - set(now), set(now) - set(tasks), now
            for name in new:
                if name.startswith("watch-"):
                    say("assistant", message={"id": "call-" + name, "content": [{"type": "tool_use", "name": "Monitor", "id": "tool-" + name}]})
            listed()
            for name in new:
                say("system", subtype="task_started", task_id=name, tool_use_id="tool-" + name)
            if ended:
                runs = {"uuid": None, "text": "notice"}
        if runs and runs["text"] == "notice" and not (root / "slow").exists():
            result(None)
            runs = None
        if not waiting and not runs and time.time() > spoke + 0.5 and any(name.startswith("watch-") for name in tasks):
            spoke = time.time()
            with (root / "asked").open("a") as asked:
                asked.write("request\n")
            say("assistant", message={"id": f"line-{spoke}", "content": []})
            result(None)
        if waiting and not runs:
            runs = waiting.pop(0)
            with (root / "began").open("a") as began:
                began.write(runs["text"] + "\n")
            if runs["text"] == "compact":
                say("system", subtype="compact_boundary")
            if runs["text"] != "hold":
                result([runs["uuid"]], runs["text"] == "fail")
                runs = None
        continue
    if line is None:
        break
    if line["type"] == "user" and line["message"]["content"] == "together":
        together = line["uuid"]
        continue
    if line["type"] == "user":
        waiting.append({"uuid": line["uuid"], "text": line["message"]["content"]})
        continue
    asked, answer = line["request"], {}
    if asked["subtype"] == "stop_task":
        tasks.remove(asked["task_id"])
        (root / "run.next").write_text(" ".join(tasks))
        (root / "run.next").rename(root / "run")
        listed()
    if asked["subtype"] == "cancel_async_message":
        left = [one for one in waiting if one["uuid"] != asked["message_uuid"]]
        answer = {"cancelled": len(left) < len(waiting)}
        waiting = left
        if asked["message_uuid"] == together:
            say("command_lifecycle", command_uuid=together, state="cancelled")
    while asked.get("model") == "late" and (root / "wait").exists():
        time.sleep(0.01)
    how = "error" if asked.get("model") == "made-up" else "success"
    say("control_response", response={"subtype": how, "request_id": line["request_id"], "response": answer, "error": "no such model"})
    if asked["subtype"] == "interrupt" and runs:
        result(runs["uuid"] and [runs["uuid"]], True)
        runs = None
"#;

const IDLE: Duration = Duration::from_millis(1500);

struct Lane {
    root: PathBuf,
    child: Child,
    turns: u64,
}

impl Drop for Lane {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn ask(socket: &Path, request: &Value) -> Value {
    let mut stream = UnixStream::connect(socket).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    writeln!(stream, "{request}").unwrap();
    let mut answer = String::new();
    BufReader::new(stream).read_line(&mut answer).unwrap();
    serde_json::from_str(&answer).unwrap()
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let limit = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < limit, "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

impl Lane {
    /// With these background commands running from its start.
    fn start(name: &str, idle: Duration, commands: &str) -> Self {
        let root = std::env::temp_dir().join(format!("clarp-claude-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir(&root).unwrap();
        let program = root.join("claude");
        fs::write(&program, CLAUDE).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        let options = root.join("options.json");
        let said = json!({
            "program": program,
            "cwd": root,
            "session": "s",
            "args": ["--model", "sonnet", "--effort", "low"],
            "_clarpCredentialsFile": root.join("login.json"),
            "_clarpIdleMs": u64::try_from(idle.as_millis()).unwrap(),
        });
        fs::write(&options, said.to_string()).unwrap();
        fs::write(root.join("run"), commands).unwrap();
        let login = json!({"claudeAiOauth": {"refreshToken": "r1", "accessToken": "a1"}});
        fs::write(root.join("login.json"), login.to_string()).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_clarp-shim"))
            .current_dir(&root)
            .arg("claude-lane")
            .arg(root.join("lane.sock"))
            .arg(&options)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut ready = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut ready)
            .unwrap();
        assert_eq!(ready.trim(), "ready");
        Self {
            root,
            child,
            turns: 0,
        }
    }

    fn state(&self) -> Value {
        ask(
            &self.root.join("lane.sock"),
            &serde_json::to_value(Request::Inspect).unwrap(),
        )["state"]
            .take()
    }

    /// The background commands that run from now on.
    fn runs(&self, commands: &str) {
        // Whole at once: what reads it never finds it empty meanwhile.
        let next = self.root.join("run.next");
        fs::write(&next, commands).unwrap();
        fs::rename(next, self.root.join("run")).unwrap();
    }

    fn works(&self) {
        until("the lane knows of the commands", || {
            self.state()["working"] == true
        });
    }

    fn sends(&mut self, text: &str) -> Claim {
        self.turns += 1;
        let claim = Claim {
            turn: self.turns,
            attempt: 1,
            spool: self.root.join(format!("{}.jsonl", self.turns)),
            socket: self.root.join(format!("{}.sock", self.turns)),
        };
        let line = json!({"type": "user", "uuid": format!("u-{}", self.turns),
            "message": {"role": "user", "content": text}});
        let prompt = Request::Prompt {
            claim: claim.clone(),
            text: line.to_string(),
            token: None,
        };
        let taken = ask(
            &self.root.join("lane.sock"),
            &serde_json::to_value(prompt).unwrap(),
        );
        assert_eq!(taken["ok"], true, "{taken}");
        claim
    }

    fn turn(&mut self, text: &str) {
        let claim = self.sends(text);
        assert_eq!(ended(&claim), (Some(0), None));
    }

    fn reads(&self, file: &str) -> String {
        fs::read_to_string(self.root.join(file)).unwrap_or_default()
    }

    fn began(&self, text: &str) -> bool {
        self.reads("began").lines().any(|began| began == text)
    }

    fn stays(&mut self, time: Duration) {
        std::thread::sleep(time);
        assert!(self.child.try_wait().unwrap().is_none(), "the lane left");
    }

    fn leaves(&mut self) {
        until("the lane leaves", || {
            self.child.try_wait().unwrap().is_some()
        });
    }
}

/// How the attempt ended.
fn ended(claim: &Claim) -> (Option<i32>, Option<i32>) {
    let mut how = None;
    until("the turn ends", || {
        let read = SpoolReader::new(claim.spool.clone()).read_from(0).unwrap();
        if let Some(Entry::Shim(ShimEvent::Exited { code, signal })) =
            read.records.last().map(|record| &record.entry)
        {
            how = Some((*code, *signal));
        }
        how.is_some()
    });
    how.unwrap()
}

fn stop(claim: &Claim) {
    let answer = ask(&claim.socket, &json!({"op": "stop", "grace_ms": 5000}));
    assert_eq!(answer["ok"], true, "{answer}");
}

const STOPPED: (Option<i32>, Option<i32>) = (None, Some(2));
const LONG: Duration = Duration::from_secs(600);
const SHORT: Duration = Duration::from_millis(400);

#[test]
fn an_idle_lane_stays_while_a_command_runs_and_leaves_after_the_last() {
    let mut lane = Lane::start("idle", IDLE, "build server");
    lane.works();
    lane.turn("first");
    lane.stays(IDLE * 2);
    assert_eq!(lane.state()["available"], true);
    // One ends and Claude Code answers that by itself: the other runs on in the same process.
    lane.runs("server");
    lane.stays(IDLE * 2);
    lane.turn("second");
    lane.runs("");
    lane.leaves();
}

#[test]
fn a_lane_says_whether_its_login_is_still_the_one_it_started_with() {
    let lane = Lane::start("login", LONG, "");
    let says = |refresh: &str, access: &str| {
        let said = json!({"claudeAiOauth": {"refreshToken": refresh, "accessToken": access}});
        fs::write(lane.root.join("login.json"), said.to_string()).unwrap();
        ask(
            &lane.root.join("lane.sock"),
            &serde_json::to_value(Request::CheckLogin).unwrap(),
        )
    };
    assert_eq!(says("r1", "a2")["state"]["claims"], 0);
    assert_eq!(says("r2", "a2")["code"], "lane-login-changed");
    // It was only asked.
    assert_eq!(says("r1", "a3")["ok"], true);
}

#[test]
fn another_model_or_effort_is_taken_by_the_same_process_or_refused() {
    let mut lane = Lane::start("choice", LONG, "server");
    lane.works();
    let choose = |model: Option<&str>, effort: Option<&str>| {
        let choice = Request::Choose {
            model: model.map(str::to_owned),
            effort: effort.map(str::to_owned),
        };
        ask(
            &lane.root.join("lane.sock"),
            &serde_json::to_value(choice).unwrap(),
        )
    };
    let has = |said: &Value| (said["model"].clone(), said["effort"].clone());
    assert_eq!(has(&lane.state()), (json!("sonnet"), json!("low")));
    let said = choose(Some("opus"), Some("high"));
    assert_eq!(has(&said["state"]), (json!("opus"), json!("high")));
    // What is refused says so, and what was taken with it is known.
    let said = choose(Some("made-up"), Some("low"));
    assert_eq!(said["error"], "no such model");
    assert_eq!(has(&lane.state()), (json!("opus"), json!("low")));
    assert_eq!(choose(None, Some("low"))["ok"], false);
    // Until Claude Code answers a change, the lane is not free: a turn or another change given
    // now would run on either model.
    fs::write(lane.root.join("wait"), "").unwrap();
    std::thread::scope(|scope| {
        let changing = scope.spawn(|| choose(Some("late"), Some("low")));
        until("the change is asked for", || {
            lane.state()["available"] == false
        });
        assert_eq!(choose(Some("opus"), Some("low"))["ok"], false);
        let claim = json!({"turn": 9, "attempt": 1, "spool": lane.root.join("9.jsonl"),
            "socket": lane.root.join("9.sock")});
        let line = json!({"type": "user", "uuid": "u-9", "message": {"content": "early"}});
        let prompt = Request::Prompt {
            claim: serde_json::from_value(claim).unwrap(),
            text: line.to_string(),
            token: None,
        };
        let prompt = serde_json::to_value(prompt).unwrap();
        assert_eq!(ask(&lane.root.join("lane.sock"), &prompt)["ok"], false);
        fs::remove_file(lane.root.join("wait")).unwrap();
        assert_eq!(changing.join().unwrap()["state"]["available"], true);
    });
    assert_eq!(has(&lane.state()), (json!("late"), json!("low")));
    assert!(!lane.began("early"));
    lane.turn("next");
    assert_eq!(lane.state()["working"], true);
}

#[test]
fn a_watcher_of_claude_codes_own_does_not_keep_the_lane() {
    let mut lane = Lane::start("ambient", IDLE, "ambient-watch");
    lane.leaves();
}

#[test]
fn a_watcher_has_the_model_asked_no_more_once_claude_code_answered_by_itself() {
    // With nothing else there it keeps no process, as a lane with no command.
    let mut lane = Lane::start("watcher", LONG, "watch-log");
    lane.leaves();
    assert_eq!(lane.reads("run"), "", "it was ended, not left behind");
    drop(lane);
    // A command keeps the process, and runs on without the watcher.
    let mut lane = Lane::start("watched", LONG, "watch-log server");
    until("the watcher is ended", || lane.reads("run") == "server");
    let asked = lane.reads("asked");
    lane.stays(IDLE);
    assert_eq!(lane.reads("asked"), asked);
    lane.turn("next");
    lane.runs("");
    lane.leaves();
}

#[test]
fn a_lane_leaves_after_an_error_or_a_compaction_once_no_command_runs() {
    for how in ["fail", "compact"] {
        let mut lane = Lane::start(how, LONG, "server");
        lane.works();
        lane.turn(how);
        lane.stays(SHORT);
        lane.turn("next");
        lane.stays(SHORT);
        lane.runs("");
        lane.leaves();
        // With none running it leaves at the end of the turn.
        drop(lane);
        let mut lane = Lane::start(how, LONG, "");
        lane.turn(how);
        lane.leaves();
    }
}

#[test]
fn a_stop_while_claude_code_answers_by_itself_ends_the_waiting_message_too() {
    let mut lane = Lane::start("stop", LONG, "build server");
    lane.works();
    fs::write(lane.root.join("slow"), "").unwrap();
    lane.runs("server");
    lane.stays(SHORT);
    let claim = lane.sends("stopped");
    stop(&claim);
    assert_eq!(ended(&claim), STOPPED);
    fs::remove_file(lane.root.join("slow")).unwrap();
    // One that runs is interrupted as before, and the process is the same.
    let claim = lane.sends("hold");
    until("the message runs", || lane.began("hold"));
    stop(&claim);
    assert_eq!(ended(&claim), STOPPED);
    lane.turn("last");
    assert!(!lane.began("stopped"), "a stopped message ran");
    assert_eq!(lane.state()["claims"], 3);
}

#[test]
fn a_stop_read_together_with_its_message_ends_the_turn_and_not_the_process() {
    let mut lane = Lane::start("together", LONG, "");
    let claim = lane.sends("together");
    stop(&claim);
    assert_eq!(ended(&claim), STOPPED);
    lane.turn("next");
    assert_eq!(lane.state()["claims"], 2);
}

#[test]
fn a_message_sent_while_claude_code_answers_by_itself_is_a_turn_of_its_own_after_it() {
    let mut lane = Lane::start("late", LONG, "build server");
    lane.works();
    fs::write(lane.root.join("slow"), "").unwrap();
    lane.runs("server");
    lane.stays(SHORT);
    let claim = lane.sends("hold");
    fs::remove_file(lane.root.join("slow")).unwrap();
    until("the message runs", || lane.began("hold"));
    // Its own result has not come: more words are still taken.
    let more =
        json!({"type": "user", "uuid": "u-more", "message": {"role": "user", "content": "x"}});
    let taken = ask(
        &claim.socket,
        &json!({"op": "stdin", "data": format!("{more}\n")}),
    );
    assert_eq!(taken["ok"], true, "{taken}");
    stop(&claim);
    assert_eq!(ended(&claim), STOPPED);
}
