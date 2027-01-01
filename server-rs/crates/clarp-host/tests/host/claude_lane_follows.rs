//! A kept Claude process goes, by another login, a crash or someone's order, while commands of its
//! agent run (issue 1040). The Host follows them by themselves, says that one has ended only once
//! nothing of it is left, and tells the agent, which it wakes for it where it rests.
use super::*;

/// A stand-in that starts real commands as Claude Code 2.1.358 was seen to: each leads a session of
/// its own, writes to `/tmp/claude-<uid>/<project>/<session>/tasks/<task>.output` and has the
/// session's name in its environment. The end of its input does not end it while one runs; SIGTERM
/// makes it end them and write their notices first; SIGKILL leaves them running. Resumed, it closes
/// for itself each command that has no end in the transcript: "stopped", though it may run.
const RUNS: &str = r#"#!/usr/bin/env python3
import datetime, json, os, pathlib, queue, re, shlex, signal, subprocess, sys, threading, time

root = pathlib.Path(__file__).resolve().parent
flag = "--resume" if "--resume" in sys.argv else "--session-id"
session = sys.argv[sys.argv.index(flag) + 1]
project = re.sub(r"[^a-zA-Z0-9]", "-", os.getcwd())
home = pathlib.Path(os.environ["HOME"])
place = pathlib.Path(f"/tmp/claude-{os.getuid()}") / project / session / "tasks"

def note(name, text):
    with (root / name).open("a") as f:
        f.write(text + "\n")

def say(kind, **fields):
    print(json.dumps({"type": kind, "session_id": session, **fields}), flush=True)

def answer(text, uids, error=False):
    if not error:
        say("assistant", message={"id": "msg_" + text, "role": "assistant",
            "content": [{"type": "text", "text": text}]})
    say("result", subtype="error_during_execution" if error else "success", is_error=error,
        result="" if error else text, user_message_uuids=uids)

note("launches", f"{flag} turn={'set' if os.environ.get('CLARP_PROVIDER_TURN') else 'absent'} {session}")
commands = {}

def ended(task, how):
    at = datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="milliseconds").replace("+00:00", "Z")
    row = {"type": "queue-operation", "operation": "enqueue", "timestamp": at, "sessionId": session,
           "content": f"<task-notification>\n<task-id>{task}</task-id>\n<tool-use-id>{task.removesuffix('-task')}"
                      f"</tool-use-id>\n<status>{how}</status>\n</task-notification>"}
    with (home / ".claude/projects" / project / (session + ".jsonl")).open("a") as f:
        f.write(json.dumps(row) + "\n")

def asked_to_end(*_):
    for task, one in commands.items():
        if one.poll() is None:
            os.killpg(one.pid, signal.SIGKILL)
            one.wait()
            ended(task, "stopped")
    note("asked-to-end", str(len(commands)))
    os._exit(143)
signal.signal(signal.SIGTERM, asked_to_end)

def stopped(task):
    """`stop_task`: everything under the command is sent SIGTERM, and is then no task any more, whether it heeds that or not."""
    one, under = commands.pop(task), []
    def below(pid):
        under.append(pid)
        for child in subprocess.run(["ps", "-o", "pid=", "--ppid", str(pid)], stdout=subprocess.PIPE).stdout.split():
            below(int(child))
    below(one.pid)
    for pid in under:
        try:
            os.kill(pid, signal.SIGTERM)
        except ProcessLookupError:
            pass
    threading.Thread(target=one.wait, daemon=True).start()
    ended(task, "killed")
    listed()

def left_over():
    """A resumed Claude Code closes, for itself, each command that has no end in the transcript, whether it runs or not."""
    path = home / ".claude/projects" / project / (session + ".jsonl")
    opened, told = {}, set()
    for line in path.read_text().splitlines() if path.exists() else []:
        row = json.loads(line)
        task = (row.get("toolUseResult") or {}).get("backgroundTaskId")
        if task:
            opened[task] = row["message"]["content"][0]["tool_use_id"]
        if row["type"] == "queue-operation":
            told |= set(re.findall(r"<task-id>([^<]+)</task-id>", row["content"]))
    left = {task: tool for task, tool in opened.items() if task not in told}
    if not left:
        return
    for task, tool in left.items():
        say("system", subtype="task_notification", task_id=task, tool_use_id=tool, status="stopped",
            reason="unfinished_at_resume", output_file="",
            summary="Background shell command didn't finish before the previous session ended")
    if len(left) == 1:
        text = (f"<task-id>{task}</task-id>\n<tool-use-id>{tool}</tool-use-id>\n<status>stopped</status>\n"
                "<summary>Background shell command didn't finish before the previous session ended</summary>")
    else:
        text = ("".join(f"<task-id>{task}</task-id>\n" for task in left) + "<task-id>__orphan_summary__:shell</task-id>\n"
                f"<status>stopped</status>\n<summary>{len(left)} background shell command tasks didn't finish before the "
                f"previous session ended. Task ids: {', '.join(left)}.</summary>")
    at = datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="milliseconds").replace("+00:00", "Z")
    row = {"type": "queue-operation", "operation": "enqueue", "timestamp": at, "sessionId": session,
           "content": f"<task-notification>\n{text}\n</task-notification>"}
    with path.open("a") as f:
        f.write(json.dumps(row) + "\n")
    note("left-over", " ".join(left))

lines = queue.Queue()
def read():
    for line in sys.stdin:
        lines.put(json.loads(line))
    lines.put(None)
threading.Thread(target=read, daemon=True).start()
held, over, looked = None, False, flag == "--session-id"

def listed():
    say("system", subtype="background_tasks_changed",
        tasks=[{"task_id": t, "task_type": "local_bash"} for t, one in commands.items()])

while True:
    for task, one in list(commands.items()):
        if one.poll() is not None:
            del commands[task]
            ended(task, "completed" if one.returncode == 0 else "failed")
            listed()
            if not held:
                answer("by-itself", [])
    if over and not commands:
        break
    try:
        record = lines.get(timeout=0.02)
    except queue.Empty:
        # Only the process whose turn is held starts one: other agents run this program too.
        for wish in list(root.glob("start-*")) if held else []:
            text, task = wish.read_text(), wish.name.removeprefix("start-") + "-task"
            wish.unlink()
            place.mkdir(parents=True, exist_ok=True)
            with (place / f"{task}.output").open("wb") as out:
                commands[task] = subprocess.Popen(["/bin/bash", "-c", "source /dev/null 2>/dev/null || true && eval " + shlex.quote(text)], start_new_session=True,
                    stdin=subprocess.DEVNULL, stdout=out, stderr=out,
                    env={**os.environ, "CLAUDE_CODE_SESSION_ID": session, "CLAUDE_PID": str(os.getpid()),
                         "CLAUDECODE": "1", "CLAUDE_CODE_CHILD_SESSION": "1"})
            listed()
            (root / ("out-" + task.removesuffix("-task"))).write_text(str(place / f"{task}.output"))
            (root / ("pid-" + task.removesuffix("-task"))).write_text(str(commands[task].pid))
        if held and (root / ("release-" + held["word"].removeprefix("hold-"))).exists():
            answer("said-" + held["word"], held["uids"])
            held = None
        continue
    if record is None:
        over = True
        continue
    if record["type"] == "control_request":
        if record["request"]["subtype"] == "stop_task" and record["request"]["task_id"] in commands:
            stopped(record["request"]["task_id"])
        say("control_response", response={"subtype": "success", "request_id": record["request_id"],
            "response": {}})
        if held and record["request"]["subtype"] == "interrupt":
            answer("", held["uids"], error=True)
            held = None
        continue
    uid, text = record["uuid"], "\n".join(b["text"] for b in record["message"]["content"])
    # By conversation: janitors run this program too.
    note("texts-" + session, json.dumps(text))
    if not looked:
        looked = True
        left_over()
    say("system", subtype="init")
    say("user", isReplay=True, uuid=uid, message={"role": "user", "content": []})
    word = re.search(r"\bhold-[a-z0-9]+", text)
    if word:
        held = {"word": word.group(0), "uids": [uid]}
        (root / ("holding-" + held["word"].removeprefix("hold-"))).write_text("")
    else:
        answer("noted", [uid])
"#;

const LONG: &str = "sleep 613";

/// The processes of the session that still run.
fn of_session(session: u32) -> Vec<u32> {
    let pids = std::fs::read_dir("/proc").unwrap().flatten();
    pids.filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| {
            std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
                let rest: Vec<&str> = stat
                    .rsplit(')')
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .collect();
                rest.first().is_some_and(|state| *state != "Z")
                    && rest.get(3).is_some_and(|of| *of == session.to_string())
            })
        })
        .collect()
}

/// What is left of a test's commands goes with it, and their output files.
struct Commands {
    world: World,
    sessions: std::cell::RefCell<Vec<u32>>,
    output: PathBuf,
}

impl Drop for Commands {
    fn drop(&mut self) {
        for session in self.sessions.borrow().iter() {
            for pid in of_session(*session) {
                let _ = self.kill("-KILL", &pid.to_string()).output();
            }
        }
        let _ = std::fs::remove_dir_all(&self.output);
    }
}

impl Commands {
    /// An agent on a lane, its first turn over and its second one held: commands can be started.
    fn new(name: &str) -> Self {
        let world = World::on(name, RUNS);
        world.released("one");
        let cwd = world.row()["cwd"].as_str().unwrap().to_owned();
        let meta = std::fs::metadata(&world.place.root).unwrap();
        let uid = std::os::unix::fs::MetadataExt::uid(&meta);
        let output = PathBuf::from(format!("/tmp/claude-{uid}"))
            .join(clarp_backend::past::claude_project(&cwd))
            .join(&world.native);
        world.holds("two");
        Self {
            world,
            sessions: Default::default(),
            output,
        }
    }

    fn kill(&self, signal: &str, what: &str) -> Command {
        let mut kill = sealed_command(&self.world.place.root, "kill");
        kill.args([signal, "--", what]);
        kill
    }

    fn file(&self, name: &str) -> PathBuf {
        self.world.place.root.join(name)
    }

    /// Starts a command in the turn that is held. Its session.
    fn starts(&self, tool: &str, command: &str) -> u32 {
        let world = &self.world;
        std::fs::write(self.file(&format!("part-{tool}")), command).unwrap();
        std::fs::rename(
            self.file(&format!("part-{tool}")),
            self.file(&format!("start-{tool}")),
        )
        .unwrap();
        let named = self.file(&format!("pid-{tool}"));
        wait_for("the command's process", || {
            std::fs::read_to_string(&named).is_ok_and(|text| !text.is_empty())
        });
        let session = std::fs::read_to_string(&named).unwrap().parse().unwrap();
        self.sessions.borrow_mut().push(session);
        let output = std::fs::read_to_string(self.file(&format!("out-{tool}"))).unwrap();
        self.says_it_started(tool, command, &output);
        world.runs(&[tool]);
        session
    }

    /// What a Claude Code writes of a command it started.
    fn says_it_started(&self, tool: &str, command: &str, output: &str) {
        let world = &self.world;
        let at = clarp_host::wire::iso(now_ms() + 1);
        world.append(&[
            json!({"type":"assistant","timestamp":at,"sessionId":world.native,"message":{
                "role":"assistant","content":[{"type":"tool_use","name":"Bash","id":tool,
                "input":{"run_in_background":true,"description":tool,"command":command}}]}}),
            json!({"type":"user","timestamp":at,"sessionId":world.native,"message":{"role":"user",
                "content":[{"type":"tool_result","tool_use_id":tool,"is_error":false,
                "content":"Command running in background"}]},
                "toolUseResult":{"stdout":"","stderr":"","interrupted":false,
                "backgroundTaskId":format!("{tool}-task"),"backgroundOutputPath":output}}),
        ]);
        wait_for("the Host to find the command", || {
            world.job(tool)["can_cancel"] == true
        });
    }

    /// The same by a Claude Code that is none of the Host's: the user went on with the
    /// conversation in a terminal of their own.
    fn the_user_starts(&self, tool: &str) -> std::process::Child {
        let tasks = self.output.join("tasks");
        std::fs::create_dir_all(&tasks).unwrap();
        let output = tasks.join(format!("{tool}-task.output"));
        let file = std::fs::File::create(&output).unwrap();
        let child = sealed_command(&self.world.place.root, "setsid")
            .args(["bash", "-c", "exec sleep 615"])
            .env("CLAUDE_CODE_SESSION_ID", &self.world.native)
            .stdin(std::process::Stdio::null())
            .stdout(file.try_clone().unwrap())
            .stderr(file)
            .spawn()
            .unwrap();
        self.sessions.borrow_mut().push(child.id());
        self.says_it_started(tool, LONG, output.to_str().unwrap());
        child
    }

    fn archived(&self) {
        let away = json!({"session": SESSION, "archived": true});
        self.world.host.post("/agent-archive", away);
    }

    fn stop_on_job(&self, tool: &str) {
        let id = self.world.job(tool)["job_id"].as_str().unwrap().to_owned();
        let path = format!("/background-jobs/{id}");
        assert_eq!(self.world.host.ask("DELETE", &path, None).0, 200);
    }

    /// Looks until nothing of the command is left and its job says so: never the job first.
    fn goes(&self, tool: &str, session: u32) -> Value {
        let start = Instant::now();
        loop {
            let job = self.world.job(tool);
            // The job was read before the processes: what lives now lived then.
            let lives = !of_session(session).is_empty();
            if !job["terminal_at"].is_null() {
                assert!(!lives, "{tool} runs, and its job says it ended: {job}");
                return job;
            }
            assert!(
                start.elapsed() < Duration::from_secs(40),
                "{tool} {}, and its job says {job}",
                if lives { "runs" } else { "is gone" }
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// What was said to the agent, a line for each message.
    fn texts(&self) -> String {
        noted(&self.world.place, &format!("texts-{}", self.world.native))
    }

    /// The Host's own words to the agent that name the command, one entry for each message.
    fn told_of(&self, tool: &str) -> Vec<String> {
        let texts = self.texts();
        let of_it = texts.lines().filter(|line| line.contains(tool));
        of_it.map(str::to_owned).collect()
    }

    fn whole_turn(&self, word: &str) {
        self.world.holds(word);
        self.world.released(word);
    }

    /// Two commands run, or one where `alone`, then something ends their process, and a turn
    /// starts the next one. Each runs on and its job says so. The short one ends by itself, with
    /// a code nobody can know: the agent is woken for it, once, and no later turn is told again.
    fn live_on(name: &str, alone: bool, swap: impl FnOnce(&mut World)) {
        let mut this = Self::new(name);
        let end = this.file("end-short");
        let wait = format!("until [ -e {} ]; do sleep 0.2; done", end.display());
        // Its shell ends first, and what it started in its session runs on for a while.
        let short = format!("({wait}; sleep 3; echo made-up) & {wait}; exit 3");
        let of_short = this.starts("kolibri", &short);
        let of_long = (!alone).then(|| this.starts("mammut", LONG));
        this.world.released("two");
        swap(&mut this.world);
        this.whole_turn("after");
        assert_ne!(noted(&this.world.place, "left-over"), "", "a new process");
        let long = ["mammut"].into_iter().filter(|_| !alone);
        for tool in ["kolibri"].into_iter().chain(long) {
            let told = this.told_of(tool);
            assert!(told.len() == 1, "{told:?}");
            assert!(
                told[0].contains(&format!("Still running: {tool}")),
                "{told:?}"
            );
        }
        // Time for the Host to read what the new process wrote of them.
        std::thread::sleep(Duration::from_secs(2));
        this.world.runs(&["kolibri"]);
        std::fs::write(&end, "").unwrap();
        let job = this.goes("kolibri", of_short);
        assert!(job["metadata"]["exit_code"].is_null(), "{job}");
        assert_eq!(job["outcome_state"], "unknown");
        wait_for("the agent to be woken", || {
            this.told_of("kolibri").len() == 2
        });
        for more in ["later", "last"] {
            this.whole_turn(more);
        }
        let told = this.told_of("kolibri");
        assert_eq!(told.len(), 2, "{told:?}");
        assert!(
            told[1].contains("outcome and exit code unknown"),
            "{told:?}"
        );
        assert!(told[1].contains("  | made-up"), "{told:?}");
        assert!(told[1].contains("kolibri-task.output"), "{told:?}");
        let prompts = this.world.host.conversation(SESSION);
        let shown = |text: &str| prompts.iter().any(|(_, said)| said.contains(text));
        assert!(!shown("Go on with what waited for it"), "{prompts:?}");
        if let Some(of_long) = of_long {
            this.world.runs(&["mammut"]);
            assert!(!of_session(of_long).is_empty());
        }
    }

    /// Two commands, one of them deaf to SIGTERM, and a third that started something detached.
    /// Someone ends them: each job says so only once its command is gone, the agent is not woken,
    /// and what was detached runs on.
    fn ended_by(name: &str, reason: &str, ends: impl FnOnce(&World)) -> Self {
        let this = Self::new(name);
        let apart = format!(
            "setsid bash -c 'echo $$ > {}; exec sleep 614' & sleep 613",
            this.file("detached").display()
        );
        let deaf = "trap '' TERM INT HUP; while true; do sleep 1; done";
        let commands = [("linde", LONG), ("eiche", deaf), ("ahorn", &apart)]
            .map(|(tool, command)| (tool, this.starts(tool, command)));
        wait_for("the detached one", || {
            !noted(&this.world.place, "detached").is_empty()
        });
        let detached = noted(&this.world.place, "detached").trim().parse().unwrap();
        this.sessions.borrow_mut().push(detached);
        this.world.released("two");
        let texts = this.texts();
        assert!(!texts.is_empty());
        ends(&this.world);
        for (tool, session) in commands {
            let job = this.goes(tool, session);
            assert_eq!(job["terminal_reason"], reason, "{job}");
            assert_eq!(job["status"], "cancelled", "{job}");
        }
        assert!(!of_session(detached).is_empty(), "the detached one ended");
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!(this.texts(), texts, "the agent was woken");
        this
    }
}

fn lane_gone(lane: &std::path::Path) {
    wait_for("the lane to leave", || lane_said(lane, "inspect").is_none());
}

fn host_dies(world: &mut World) {
    world.host.process.kill().unwrap();
    world.host.process.wait().unwrap();
}

#[test]
fn commands_live_on_when_the_agent_gets_another_login() {
    Commands::live_on("follow-login", false, |world| {
        logged_in(&world.place, "r2", "b");
    });
}

/// The notice of the resumed process then names the call of the command, and says "stopped".
#[test]
fn a_single_command_lives_on_when_the_agent_gets_another_login() {
    Commands::live_on("follow-one", true, |world| {
        logged_in(&world.place, "r2", "b");
    });
}

#[test]
fn commands_live_on_when_claude_code_is_killed_and_then_the_host() {
    Commands::live_on("follow-killed", false, |world| {
        let lane = world.lane();
        claude_code_dies(&lane);
        lane_gone(&lane);
        std::thread::sleep(Duration::from_secs(1));
        host_dies(world);
        world.host = started(&world.place);
    });
}

#[test]
fn commands_live_on_when_claude_code_is_killed_while_the_host_is_away() {
    Commands::live_on("follow-away", false, |world| {
        let lane = world.lane();
        host_dies(world);
        claude_code_dies(&lane);
        lane_gone(&lane);
        world.host = started(&world.place);
    });
}

#[test]
fn commands_live_on_when_a_terminal_takes_the_conversation() {
    Commands::live_on("follow-terminal", false, |world| {
        let terminal = socket_at(&world.host, "", &format!("/terminal/{SESSION}"));
        assert!(terminal.is_ok(), "the terminal opens: {:?}", terminal.err());
        lane_gone(&world.lane());
    });
}

#[test]
fn a_stop_on_a_job_ends_its_command() {
    Commands::ended_by("end-job", "provider_ended_by_user", |world| {
        for tool in ["linde", "eiche", "ahorn"] {
            let id = world.job(tool)["job_id"].as_str().unwrap().to_owned();
            let path = format!("/background-jobs/{id}");
            let (status, said) = world.host.ask("DELETE", &path, None);
            assert_eq!((status, &said["ok"]), (200, &json!(true)), "{said}");
        }
    });
}

#[test]
fn a_stop_on_a_job_ends_its_command_when_its_process_has_gone() {
    let this = Commands::ended_by("end-job-later", "provider_ended_by_user", |world| {
        let lane = world.lane();
        claude_code_dies(&lane);
        lane_gone(&lane);
        for tool in ["linde", "eiche", "ahorn"] {
            wait_for("the Host to follow it", || {
                world.job(tool)["metadata"]["followed"] == true
            });
            let id = world.job(tool)["job_id"].as_str().unwrap().to_owned();
            let path = format!("/background-jobs/{id}");
            assert_eq!(world.host.ask("DELETE", &path, None).0, 200);
        }
    });
    // Nobody woke the agent for it, and its next turn hears of it, once.
    for turn in ["next", "last"] {
        this.whole_turn(turn);
        for tool in ["linde", "eiche", "ahorn"] {
            let told = this.told_of(tool);
            assert_eq!(told.len(), 1, "{told:?}");
            let words = format!("The user ended it: {tool}");
            assert!(told[0].contains(&words), "{told:?}");
        }
    }
}

#[test]
fn commands_end_when_the_agent_is_archived() {
    Commands::ended_by("end-archived", "provider_ended_with_agent", |world| {
        let away = json!({"session": SESSION, "archived": true});
        world.host.post("/agent-archive", away);
    });
}

/// Archiving ends what the agent's own processes started. What the user started in a terminal of
/// their own, in the same conversation, goes on, until the user asks for the end of just that.
#[test]
fn what_the_users_own_claude_code_started_outlives_an_archived_agent() {
    let this = Commands::new("end-not-theirs");
    let of_agent = this.starts("linde", LONG);
    this.world.released("two");
    let mut child = this.the_user_starts("own");
    let own = child.id();
    this.archived();
    let job = this.goes("linde", of_agent);
    assert_eq!(job["terminal_reason"], "provider_ended_with_agent", "{job}");
    std::thread::sleep(Duration::from_secs(3));
    assert!(!of_session(own).is_empty(), "the user's own was ended");
    let job = this.world.job("own");
    assert!(job["terminal_at"].is_null(), "{job}");
    assert!(job["metadata"]["ended_by"].is_null(), "{job}");
    this.stop_on_job("own");
    let job = this.goes("own", own);
    assert_eq!(job["terminal_reason"], "provider_ended_by_user", "{job}");
    let _ = child.wait();
}

/// The agent's process goes, and with it nothing of the user's: the agent is told nothing of that.
#[test]
fn the_agent_is_told_nothing_of_what_the_users_own_claude_code_started() {
    let this = Commands::new("follow-not-theirs");
    this.world.released("two");
    let mut child = this.the_user_starts("own");
    let lane = this.world.lane();
    claude_code_dies(&lane);
    lane_gone(&lane);
    std::thread::sleep(Duration::from_secs(3));
    let job = this.world.job("own");
    assert!(job["terminal_at"].is_null(), "{job}");
    assert!(job["metadata"]["followed"].is_null(), "{job}");
    let texts = this.texts();
    child.kill().unwrap();
    child.wait().unwrap();
    this.goes("own", child.id());
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(this.texts(), texts, "the agent was woken");
    this.whole_turn("after");
    assert_eq!(this.told_of("own-task.output"), Vec::<String>::new());
}

/// A goal waits for a command that outlived its process. Its end costs one turn: the goal's, which
/// is told of the command too.
#[test]
fn a_goal_that_waits_for_a_command_wakes_the_agent_once() {
    let this = Commands::new("follow-goal");
    let end = this.file("end-short");
    let script = format!("until [ -e {} ]; do sleep 0.2; done", end.display());
    let of_it = this.starts("kolibri", &script);
    let (host, dir) = (&this.world.host, &this.world.place.root);
    let job = this.world.job("kolibri");
    let handle = format!(
        "bg1:{}:{}",
        job["generation"],
        job["job_id"].as_str().unwrap()
    );
    let commitment =
        r#"{"outcome":"Deliver","criteria":["Checked"],"limits":"Local","enroll":true}"#;
    let made = ["create", SESSION, "fixture", "Fixture", "[]", commitment];
    let plan = goal(host, dir, &made);
    let id = plan["plan_id"].as_str().unwrap().to_owned();
    let waits = json!({"progress": "It runs", "next_work": "Read its result",
        "continuation": {"kind": "dependency", "key": "tests", "reason": "Waiting for it",
            "due_at": now_ms() + 600_000, "job_handle": handle}});
    let revision = plan["revision"].to_string();
    let plan = goal(
        host,
        dir,
        &["checkpoint", &id, &revision, &waits.to_string()],
    );
    assert_eq!(plan["goal"]["continuation"]["state"], "waiting", "{plan}");
    this.world.released("two");
    logged_in(&this.world.place, "r2", "b");
    this.whole_turn("after");
    let known = this.texts().lines().count();
    std::fs::write(&end, "").unwrap();
    this.goes("kolibri", of_it);
    wait_for("the agent to be woken", || {
        this.texts().lines().count() > known
    });
    std::thread::sleep(Duration::from_secs(4));
    let texts = this.texts();
    let told: Vec<&str> = texts.lines().skip(known).collect();
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains(&id), "{told:?}");
    assert!(
        told[0].contains("outcome and exit code unknown: kolibri"),
        "{told:?}"
    );
    let after = goal(host, dir, &["get", &id]);
    let result = &after["goal"]["continuation"]["dependency_result"];
    assert_eq!(result["outcome"], "unknown", "{after}");
}

/// A command ends while a terminal is open, so that nobody is woken, and the Host goes before the
/// terminal does: the next Host wakes the agent.
#[test]
fn an_end_that_is_owed_is_told_by_the_next_host() {
    let mut this = Commands::new("follow-owed");
    let end = this.file("end-short");
    let script = format!("until [ -e {} ]; do sleep 0.2; done", end.display());
    let of_it = this.starts("kolibri", &script);
    this.world.released("two");
    logged_in(&this.world.place, "r2", "b");
    this.whole_turn("after");
    assert_eq!(this.told_of("kolibri").len(), 1);
    let terminal = socket_at(&this.world.host, "", &format!("/terminal/{SESSION}")).unwrap();
    lane_gone(&this.world.lane());
    std::fs::write(&end, "").unwrap();
    this.goes("kolibri", of_it);
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(this.told_of("kolibri").len(), 1, "a terminal is open");
    host_dies(&mut this.world);
    drop(terminal);
    this.world.host = started(&this.world.place);
    wait_for("the agent to be woken", || {
        this.told_of("kolibri").len() == 2
    });
    this.whole_turn("last");
    assert_eq!(this.told_of("kolibri").len(), 2);
}

/// The Host goes before it has killed a command that ignores SIGTERM: the next Host does it, also
/// for an agent that is put away and that nobody opens.
#[test]
fn an_archived_agents_command_ends_though_the_host_restarts() {
    let mut this = Commands::new("end-restart");
    let deaf = "trap '' TERM INT HUP; while true; do sleep 1; done";
    let of_it = this.starts("eiche", deaf);
    this.world.released("two");
    this.archived();
    wait_for("it to be asked to end", || {
        this.world.job("eiche")["progress_text"] == "Asked to end"
    });
    host_dies(&mut this.world);
    assert!(!of_session(of_it).is_empty(), "it ended too soon");
    this.world.host = started(&this.world.place);
    wait_for("the command to end", || of_session(of_it).is_empty());
    let job = this.goes("eiche", of_it);
    assert_eq!(job["terminal_reason"], "provider_ended_with_agent", "{job}");
}
