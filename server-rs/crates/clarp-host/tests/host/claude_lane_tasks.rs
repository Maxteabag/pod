//! Issue 1040. A kept Claude Code runs several turns, and the background commands of all of them
//! are that process's: each runs on after its turn, while the process answers later ones and
//! across a restart of the Host, and ends with its own notice or with the process.

use super::claude_chat_lane::{CLAUDE, Lanes, lane_said, noted};
use super::*;

const SESSION: &str = "kept";

/// A Claude agent whose turns run on a lane, and the transcript its Claude Code would write.
struct World {
    host: Host,
    _lanes: Lanes,
    place: Place,
    agent: String,
    native: String,
}

fn started(place: &Place) -> Host {
    started_with(place, &[])
}

fn started_with(place: &Place, more: &[&str]) -> Host {
    let path = |name: &str| place.root.join(name).to_str().unwrap().to_owned();
    place.start_in(
        "",
        &[&["--janitors-checked-every-ms", "100"], more].concat(),
        &[
            ("CLARP_CLAUDE_PROGRAM", &path("claude")),
            ("XDG_CONFIG_HOME", &path("config")),
            ("HOME", &path("home")),
        ],
    )
}

fn logged_in(place: &Place, refresh: &str, access: &str) {
    let said = json!({"claudeAiOauth": {"refreshToken": refresh, "accessToken": access}});
    let file = place.root.join("home/.claude/.credentials.json");
    std::fs::write(file, said.to_string()).unwrap();
}

impl World {
    /// Its first turn is held: the process is there, and runs.
    fn new(name: &str) -> Self {
        Self::with(name, &[])
    }

    fn with(name: &str, more: &[&str]) -> Self {
        let place = Place::new(name);
        let lanes = Lanes(place.root.clone());
        program(&place.root.join("claude"), CLAUDE);
        let config = place.root.join("config/clarp-host");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("config.toml"), "claude_chat_lane = true\n").unwrap();
        std::fs::create_dir_all(place.root.join("home/.claude")).unwrap();
        logged_in(&place, "r1", "a");
        let host = started_with(&place, more);
        host.post(
            "/agents",
            json!({"name": "Kept", "session": SESSION, "backend": "claude"}),
        );
        let mut world = Self {
            host,
            _lanes: lanes,
            place,
            agent: String::new(),
            native: String::new(),
        };
        world.holds("one");
        let row = world.row();
        world.agent = row["agent_id"].as_str().unwrap().to_owned();
        world.native = row["backend_session_id"].as_str().unwrap().to_owned();
        world
    }

    fn row(&self) -> Value {
        self.host.get("/agents/snapshot")["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|agent| agent["session"] == SESSION)
            .cloned()
            .unwrap()
    }

    /// Starts a turn that runs until it is released.
    fn holds(&self, word: &str) {
        self.host.send(SESSION, &format!("hold-{word}"), word);
        let holding = self.place.root.join(format!("holding-{word}"));
        wait_for("the turn to run", || holding.exists());
    }

    fn released(&self, word: &str) {
        std::fs::write(self.place.root.join(format!("release-{word}")), "").unwrap();
        let answer = format!("said-hold-{word}");
        wait_for("the turn's answer", || {
            let told = self.host.conversation(SESSION);
            told.iter().any(|(_, text)| *text == answer)
        });
        wait_for("the turn to end", || {
            self.row()["live_activity"]["state"] == "idle"
        });
    }

    fn append(&self, rows: &[Value]) {
        let cwd = self.row()["cwd"].as_str().unwrap().to_owned();
        let project = self
            .place
            .root
            .join("home/.claude/projects")
            .join(clarp_backend::past::claude_project(&cwd));
        std::fs::create_dir_all(&project).unwrap();
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(project.join(format!("{}.jsonl", self.native)))
            .unwrap();
        for row in rows {
            writeln!(file, "{row}").unwrap();
        }
    }

    /// A background command is started, and the Host sees it run.
    fn launches(&self, tool: &str) {
        let at = clarp_host::wire::iso(now_ms() + 1);
        self.append(&[
            json!({"type":"assistant","timestamp":at,"sessionId":self.native,"message":{
                "role":"assistant","content":[{"type":"tool_use","name":"Bash","id":tool,
                "input":{"run_in_background":true,"description":tool}}]}}),
            json!({"type":"user","timestamp":at,"sessionId":self.native,"message":{"content":[
                {"type":"tool_result","tool_use_id":tool}]},
                "toolUseResult":{"backgroundTaskId":format!("{tool}-task")}}),
        ]);
        wait_for("the command to run", || {
            self.job(tool)["progress_text"].is_string()
        });
        self.runs(&[tool]);
    }

    fn ends(&self, tool: &str, how: &str) {
        self.append(&[json!({"type":"queue-operation","operation":"enqueue",
            "timestamp":clarp_host::wire::iso(now_ms() + 1),"sessionId":self.native,
            "content":format!("<task-notification><task-id>{tool}-task</task-id>\
            <tool-use-id>{tool}</tool-use-id><status>{how}</status></task-notification>")})]);
        self.ended(tool, &format!("provider_{how}"));
    }

    fn job(&self, tool: &str) -> Value {
        self.host.get("/background-jobs")["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|job| job["metadata"]["tool_use_id"] == tool)
            .cloned()
            .unwrap_or(Value::Null)
    }

    fn runs(&self, tools: &[&str]) {
        for tool in tools {
            let job = self.job(tool);
            assert_eq!(job["status"], "running", "{job}");
        }
    }

    fn ended(&self, tool: &str, reason: &str) {
        wait_for("the command to end", || {
            !self.job(tool)["terminal_at"].is_null()
        });
        let job = self.job(tool);
        assert_eq!(job["terminal_reason"], reason, "{job}");
    }

    fn lane(&self) -> PathBuf {
        let run = self.place.root.join("run");
        run.join(format!("{}-cll.sock", self.agent))
    }
}

/// Claude Code dies, as of a crash: its group is ended, and its lane leaves.
fn claude_code_dies(lane: &std::path::Path) {
    let ids = std::fs::read_to_string(lane.with_extension("lock")).unwrap();
    let group = ids.split_whitespace().nth(1).unwrap();
    let killed = sealed_command(lane.parent().unwrap(), "kill")
        .args(["-KILL", "--", &format!("-{group}")])
        .status()
        .unwrap();
    assert!(killed.success());
}

/// No process is the command's: it is in the transcript alone.
const GONE: &str = "provider_task_not_followed";

#[test]
fn a_command_runs_on_after_its_turn_and_ends_with_its_notice_or_its_process() {
    let mut world = World::new("claude-lane-tasks");
    world.launches("first");
    world.released("one");
    // Two more turns on the same process, each with a command of its own.
    for (word, tool) in [("two", "second"), ("three", "third")] {
        world.holds(word);
        world.launches(tool);
        world.runs(&["first"]);
        world.released(word);
    }
    assert_eq!(noted(&world.place, "launches").lines().count(), 1);
    world.ends("second", "completed");
    world.runs(&["first", "third"]);

    // The Host is killed and started again: the process is still there, and so are they.
    world.host.kill();
    world.host = started(&world.place);
    world.runs(&["first", "third"]);
    world.ends("third", "failed");
    world.runs(&["first"]);
    assert!(lane_said(&world.lane(), "inspect").is_some());

    claude_code_dies(&world.lane());
    world.ended("first", GONE);
    assert_eq!(world.job("first")["outcome_state"], "unknown");

    // The next turn starts another process, whose commands are its own.
    world.holds("four");
    world.launches("fourth");
    world.released("four");
    world.runs(&["fourth"]);
    assert_eq!(noted(&world.place, "launches").lines().count(), 2);

    // And one that dies while the Host is away is seen to have ended when it is back.
    let lane = world.lane();
    world.host.kill();
    claude_code_dies(&lane);
    wait_for("the lane to leave", || {
        lane_said(&lane, "inspect").is_none()
    });
    world.host = started(&world.place);
    world.ended("fourth", GONE);
}

/// Claude Code dies in the middle of a later turn than the one that started the command.
#[test]
fn a_command_ends_with_its_process_in_the_middle_of_a_later_turn() {
    let world = World::new("claude-lane-tasks-dies");
    world.launches("first");
    world.released("one");
    world.holds("two");
    world.launches("second");
    claude_code_dies(&world.lane());
    world.ended("first", GONE);
    world.ended("second", GONE);
}

/// Another model or effort is given to the running process between two turns: its commands run on.
#[test]
fn a_command_runs_on_when_the_agent_gets_another_model_or_effort() {
    let world = World::new("claude-lane-tasks-model");
    world.launches("first");
    world.released("one");
    for (word, model, effort) in [
        ("two", "claude-sonnet-5-6", "low"),
        ("three", "claude-opus-5-6", "low"),
        ("four", "claude-opus-5-6", "high"),
    ] {
        let change = json!({"session": SESSION, "model": model, "effort": effort});
        world.host.post("/agent-llm", change);
        world.holds(word);
        world.released(word);
    }
    world.runs(&["first"]);
    let chosen = "claude-sonnet-5-6\nlow\nclaude-opus-5-6\nhigh\n";
    assert_eq!(noted(&world.place, "chosen"), chosen);
    assert_eq!(noted(&world.place, "launches").lines().count(), 1);
}

/// A terminal on the conversation ends the idle process first. Its commands end there, and one
/// that is started in the terminal runs while the terminal is open.
#[test]
fn a_terminal_ends_the_process_and_its_commands_and_keeps_its_own() {
    let world = World::new("claude-lane-tasks-terminal");
    world.launches("first");
    world.released("one");
    world.runs(&["first"]);
    let terminal = socket_at(&world.host, "", &format!("/terminal/{SESSION}"));
    assert!(terminal.is_ok(), "the terminal opens: {:?}", terminal.err());
    world.ended("first", GONE);
    world.launches("by-hand");
    wait_for("the lane to leave", || {
        lane_said(&world.lane(), "inspect").is_none()
    });
    world.runs(&["by-hand"]);
    drop(terminal);
    wait_for("the terminal's end to be seen", || {
        world.job("by-hand")["metadata"]["provider_state"] == "unknown"
    });
}

/// Issue 1043. The Host ends an idle process when the login file changes. One that runs a
/// command stays for a token refreshed for the same login, and leaves for another login.
#[test]
fn a_refreshed_token_leaves_a_process_with_a_command_and_another_login_ends_it() {
    let follow = ["--accounts", "follow", "--logins-checked-every-ms", "50"];
    let world = World::with("claude-lane-tasks-login", &follow);
    std::fs::write(world.place.root.join("behind"), "server").unwrap();
    world.released("one");
    let lane = world.lane();
    wait_for("the lane to know of the command", || {
        lane_said(&lane, "inspect").is_some_and(|said| said["state"]["working"] == true)
    });
    logged_in(&world.place, "r1", "b");
    std::thread::sleep(Duration::from_secs(1));
    assert!(lane_said(&lane, "inspect").is_some(), "the process left");
    logged_in(&world.place, "r2", "c");
    wait_for("the lane to leave", || {
        lane_said(&lane, "inspect").is_none()
    });
}

#[path = "claude_lane_again.rs"]
mod claude_lane_again;

#[path = "claude_lane_follows.rs"]
mod claude_lane_follows;
