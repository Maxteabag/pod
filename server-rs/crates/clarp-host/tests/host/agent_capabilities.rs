//! What agents may do from their own turn (features `agent_conversation_branch` and
//! `agent_expanded_capabilities`): branch a chat into an agent of its own, read lists while a
//! private agent exists, switch saved chats, start a Lockdown and write its notes, put a question
//! off, and change other agents, but no private one. What was once the owner's alone is in
//! `agent_in_charge.rs`.

use super::bound_privacy::{CODEX, agent_id, bound_agent, first_turn_token, own_home};
use super::*;

pub(super) use super::audio_artifacts::TOKEN;

/// A Host with an ordinary agent that has had a turn.
pub(super) struct Scene {
    pub(super) host: Host,
    pub(super) tools: String,
    pub(super) open: String,
    pub(super) turn: String,
}

pub(super) fn scene(place: &Place) -> Scene {
    scene_with(place, &[])
}

/// The same with more in the Host's environment.
pub(super) fn scene_with(place: &Place, more: &[(&str, &str)]) -> Scene {
    scene_started(place, &[], more)
}

/// The same with more on the Host's command line too.
pub(super) fn scene_started(place: &Place, args: &[&str], more: &[(&str, &str)]) -> Scene {
    let codex = place.root.join("codex");
    program(&codex, CODEX);
    let mut extras = vec![("CLARP_CODEX_PROGRAM", codex.to_str().unwrap())];
    extras.extend_from_slice(more);
    let peers = place.root.join("peers.json");
    let mut line = vec!["--peers", peers.to_str().unwrap()];
    line.extend_from_slice(args);
    let host = place.start_in(TOKEN, &line, &extras);
    let open = host.new_agent("Open");
    host.send(&open, "the first thing said", "open-1");
    wait_for("the open agent's turn", || host.state(&open) == "done");
    let turn = first_turn_token(place, &agent_id(&host, &open));
    Scene {
        tools: clarp_host::tool_token(TOKEN),
        host,
        open,
        turn,
    }
}

impl Scene {
    /// A private agent that has said something, by its session and the token of its turn.
    pub(super) fn private(&self, place: &Place) -> (String, String) {
        let session = bound_agent(&self.host, "Private", &own_home(place, "private-home"));
        self.host.send(&session, "begin", "private-1");
        wait_for("the private agent's turn", || {
            self.host.state(&session) == "done"
        });
        let turn = first_turn_token(place, &agent_id(&self.host, &session));
        (session, turn)
    }

    /// A request from this turn, with the token agents have.
    pub(super) fn from(&self, turn: &str, method: &str, path: &str, body: &Value) -> (u16, Value) {
        let mut headers = vec![("content-type", "application/json")];
        if !turn.is_empty() {
            headers.push(("x-clarp-turn", turn));
        }
        let body = if method == "GET" {
            Vec::new()
        } else {
            body.to_string().into_bytes()
        };
        let answered = fetch(&self.host, &self.tools, method, path, &headers, &body);
        let said = serde_json::from_slice(&answered.body).unwrap_or(Value::Null);
        (answered.status, said)
    }

    pub(super) fn ask(&self, method: &str, path: &str, body: &Value) -> (u16, Value) {
        self.from(&self.turn, method, path, body)
    }

    pub(super) fn done(&self, method: &str, path: &str, body: &Value) -> Value {
        let (status, said) = self.ask(method, path, body);
        assert_eq!(status, 200, "{method} {path}: {said}");
        said
    }

    /// A command of the agent's, from its turn.
    pub(super) fn tool(&self, place: &Place, args: &[&str]) -> (i32, String, String) {
        let mut command = sealed_command(&place.root, env!("CARGO_BIN_EXE_clarp-host"));
        command
            .arg("tool")
            .args(args)
            .current_dir(&place.root)
            .env("CLARP_HOST_ADDR", &self.host.address)
            .env_remove("CLARP_HOST_TOKEN")
            .env("CLARP_TOOL_TOKEN", &self.tools)
            .env("CLARP_PROVIDER_TURN", &self.turn)
            .env("CLARP_SESSION", &self.open)
            .env("CLAUDE_PWA_SESSION", &self.open);
        let out = command.ended();
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    /// What a command that must work prints.
    pub(super) fn said(&self, place: &Place, args: &[&str]) -> Value {
        let (code, out, err) = self.tool(place, args);
        assert_eq!(code, 0, "{args:?}: {out}{err}");
        serde_json::from_str(&out).unwrap_or_else(|why| panic!("{args:?}: {why}: {out}"))
    }

    pub(super) fn row(&self, session: &str) -> Value {
        self.host.get(&format!("/agents/{session}"))
    }
}

#[test]
fn an_agent_branches_chats_it_may_read_and_the_branch_says_who_made_it() {
    let place = Place::new("agent-branch");
    let at = scene(&place);
    let features = at.host.get("/server-info")["contract"]["features"].clone();
    for feature in ["agent_conversation_branch", "agent_expanded_capabilities"] {
        assert_eq!(features[feature], 319);
    }
    let route = format!("/agents/{}/branch", at.open);
    let by = json!({ "agent_id": agent_id(&at.host, &at.open), "session": at.open });

    // Without the proof of a turn nobody is named, and nothing is made.
    let (status, refused) = at.from("", "POST", &route, &json!({}));
    assert_eq!(status, 403, "{refused}");
    assert_eq!(refused["error"], "verified_turn_required");

    // Its own chat, in the middle of a turn.
    at.host.send(&at.open, "sleep 60", "open-2");
    wait_for("the second turn runs", || {
        at.host.turns(&at.open).len() >= 3
    });
    let made = at.done("POST", &route, &json!({ "name": "Plan B" }));
    assert_eq!(made["branched_by"], by, "{made}");
    let row = at.row(made["session"].as_str().unwrap());
    assert_eq!(row["persona"], "Plan B");
    assert_eq!(row["branched_by"], by);
    assert_eq!(row["branch_from"]["agent_id"], by["agent_id"]);
    assert!(row["parent_agent_id"].is_null(), "{row}");
    at.host.post("/stop", json!({ "session": at.open }));

    // Another agent's, up to a message; the user's own branch names no agent.
    let other = at.host.new_agent("Other");
    at.host.send(&other, "something else", "other-1");
    wait_for("the other's turn", || at.host.state(&other) == "done");
    let first = at.host.turns(&other)[0].clone();
    let route = format!("/agents/{other}/branch");
    let made = at.done("POST", &route, &json!({ "message_id": first["id"] }));
    assert_eq!(made["branched_by"], by);
    assert_eq!(made["branch_from"]["message_id"], first["id"]);

    // A private agent's chat is no more copied than read: not by a branch, nor by its session.
    let (private, _) = at.private(&place);
    let before = at.host.get("/agents/snapshot")["agents"]
        .as_array()
        .unwrap()
        .len();
    let (status, refused) = at.ask("POST", &format!("/agents/{private}/branch"), &json!({}));
    assert_eq!(status, 403, "{refused}");
    assert_eq!(refused["error"], "bound_conversation");
    let copy = json!({
        "name": "Copy", "backend": "codex",
        "fork_session_id": "019a0000-0000-7000-8000-0000000000b1",
    });
    let (status, refused) = at.ask("POST", "/agents", &copy);
    assert_eq!(status, 403, "{refused}");
    let after = at.host.get("/agents/snapshot")["agents"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(before, after);
}

#[test]
fn lists_leave_out_a_private_agents_rows_and_answer_the_rest() {
    let place = Place::new("agent-lists");
    let at = scene(&place);
    let (_, private) = at.private(&place);
    let page = |title: &str| json!({ "title": title, "kind": "html", "html": "<p>figures</p>" });
    let (status, said) = at.from(&private, "PUT", "/dashboards/hidden", &page("Hidden title"));
    assert_eq!(status, 200, "{said}");
    at.done("PUT", "/dashboards/shown", &page("Shown title"));

    let listed = at.done("GET", "/dashboards", &Value::Null);
    let rows = listed["dashboards"].as_array().unwrap();
    let row = |id: &str| rows.iter().find(|row| row["id"] == id).unwrap();
    assert_eq!(row("shown")["title"], "Shown title");
    assert_eq!(
        *row("hidden"),
        json!({ "id": "hidden", "words_withheld": true })
    );
    at.done("GET", "/dashboards/shown", &Value::Null);
    assert_eq!(at.ask("GET", "/dashboards/hidden", &Value::Null).0, 403);
    let whole = at.host.get("/dashboards");
    assert!(whole.to_string().contains("Hidden title"));

    // A sweep of Lingering looks into every chat, whichever it taps.
    let sweep = json!({"track": "lingering", "session": at.open, "outcome": "spoke",
                       "steps": [{"kind": "read", "tool": "Read", "detail": "/srv/private-home/a"}]});
    let trail = place.root.join("data/proactive-audit.jsonl");
    std::fs::write(trail, format!("{sweep}\n")).unwrap();
    let whole = at.host.get("/proactive-audit");
    assert!(whole.to_string().contains("private-home"));
    let said = at.done("GET", "/proactive-audit", &Value::Null);
    assert_eq!(said["entries"][0]["session"], at.open.as_str());

    for path in [
        "/widgets",
        "/past-sessions?scope=all",
        "/vocab/packs",
        "/vocab/profiles",
        "/vocab/assignments",
        "/vocab/runs",
        "/modules",
        "/proactive-audit",
    ] {
        let said = at.done("GET", path, &Value::Null);
        assert!(!said.to_string().contains("private-home"), "{path}: {said}");
    }
}

#[test]
fn saved_chats_are_switched_at_the_end_of_the_turn_and_never_a_private_agents() {
    let place = Place::new("agent-chats");
    let at = scene(&place);
    let (private, _) = at.private(&place);
    let conversation = || {
        at.host.get(&format!("/agents/{}/sessions", at.open))["active"]["conversation_id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let route = format!("/agents/{private}/sessions/new");
    for mode in ["compacted", "fresh"] {
        let (status, refused) = at.ask("POST", &route, &json!({ "mode": mode }));
        assert_eq!(status, 403, "{refused}");
        assert!(!refused.to_string().contains(super::bound_privacy::SECRET));
    }

    let before = conversation();
    at.host.send(&at.open, "sleep 60", "open-2");
    wait_for("the second turn runs", || {
        at.host.turns(&at.open).len() >= 3
    });
    let route = format!("/agents/{}/sessions/new", at.open);
    assert_eq!(at.ask("POST", &route, &json!({})).0, 409);
    let kept = at.said(&place, &["pod-admin", "chats", "new"]);
    assert_eq!(kept["scheduled"], true, "{kept}");
    assert_eq!(conversation(), before);
    at.host.post("/stop", json!({ "session": at.open }));
    wait_for("the chat is switched", || conversation() != before);
    // The first turn of the new chat: the turns of the chat before it prove nothing any more.
    at.host.send(&at.open, "a new start", "open-3");
    wait_for("the new chat's turn", || {
        at.host.turns(&at.open).len() >= 2 && at.host.state(&at.open) == "done"
    });

    let saved = at.said(&place, &["pod-admin", "chats", "list"]);
    let id = saved["sessions"][0]["history_id"].as_str().unwrap();
    at.said(&place, &["pod-admin", "chats", "show", id]);
    at.said(&place, &["pod-admin", "chats", "delete", id]);
    let left = at.said(&place, &["pod-admin", "chats", "list"]);
    assert_eq!(left["sessions"], json!([]));
}

#[test]
fn an_agent_starts_a_lockdown_and_writes_its_notes() {
    let place = Place::new("agent-lockdown");
    let at = scene(&place);
    let start = json!({ "duration_minutes": 5 });
    let (status, refused) = at.from("", "POST", "/lockdown/start", &start);
    assert_eq!(status, 403, "{refused}");
    assert_eq!(refused["error"], "verified_turn_required");

    let note = at.said(&place, &["pod-admin", "lockdown", "note-add", "call Kari"]);
    let id = note["note"]["id"].as_str().unwrap().to_owned();
    at.said(
        &place,
        &["pod-admin", "lockdown", "note-edit", &id, "call Ola"],
    );
    at.said(&place, &["pod-admin", "lockdown", "note-done", &id]);
    let notes = at.said(&place, &["pod-admin", "lockdown", "notes"]);
    assert_eq!(notes["notes"][0]["text"], "call Ola", "{notes}");
    assert_eq!(notes["notes"][0]["processed"], true, "{notes}");
    at.said(
        &place,
        &["pod-admin", "lockdown", "start", "--minutes", "5"],
    );
    let until = at.host.get("/lockdown")["until_ms"].as_i64().unwrap();
    at.said(
        &place,
        &["pod-admin", "lockdown", "extend", "--minutes", "5"],
    );
    let extended = at.host.get("/lockdown")["until_ms"].as_i64().unwrap();
    assert!(extended > until);
}

#[test]
fn an_agent_puts_a_question_off_and_answers_none_in_silence() {
    let place = Place::new("agent-snoozes-question");
    let at = scene(&place);
    let asked = json!({ "session": at.open, "question": "Should we ship?" });
    let (status, asked) = at.host.ask("POST", "/decisions", Some(&asked));
    assert_eq!(status, 201, "{asked}");
    let id = asked["artifact"]["decision"]["decision_id"]
        .as_str()
        .unwrap();
    let route = format!("/decisions/{id}/snooze");
    let hour = json!({ "duration_secs": 3_600 });
    assert_eq!(at.from("", "POST", &route, &hour).0, 403);
    at.said(
        &place,
        &["pod-admin", "decision", "snooze", id, "--minutes", "60"],
    );
    assert_eq!(at.host.get("/attention")["count"], 0);
    let resolve = format!("/decisions/{id}/resolve");
    // An answer that does not say it is given for the user is none.
    let unsaid = json!({ "answer": { "text": "Yes" }, "expected_revision": 2 });
    let (status, refused) = at.ask("POST", &resolve, &unsaid);
    assert_eq!(status, 403, "{refused}");
    at.said(&place, &["pod-admin", "decision", "snooze", id, "--clear"]);
    let inbox = at.host.get("/attention");
    assert_eq!(inbox["count"], 1, "{inbox}");
}

#[test]
fn an_agent_changes_agents_it_may_read_and_no_private_one() {
    let place = Place::new("agent-changes-agents");
    let at = scene(&place);
    let (private, _) = at.private(&place);
    let other = at.host.new_agent("Other");
    let far = 4_102_444_800_000_i64;
    for (path, change) in [
        ("/agent-rename", json!({ "name": "Renamed" })),
        ("/agent-profile", json!({ "personality": "Another." })),
        ("/agent-mute", json!({ "muted": true })),
        ("/agent-snooze", json!({ "snoozed_until": far })),
        ("/agent-llm", json!({ "model": "another-model" })),
        ("/agent-mcp", json!({ "mcp_servers": [] })),
        ("/agent-proactive", json!({ "second_thought": "off" })),
        (
            "/notification-settings",
            json!({ "events": { "turn_done": false } }),
        ),
    ] {
        let of = |session: &str| {
            let mut asked = change.clone();
            let key = if path == "/notification-settings" {
                "agent"
            } else {
                "session"
            };
            asked[key] = json!(session);
            asked
        };
        let (status, refused) = at.ask("POST", path, &of(&private));
        assert_eq!(status, 403, "{path}: {refused}");
        assert_eq!(refused["error"], "bound_conversation", "{path}");
        let (status, said) = at.ask("POST", path, &of(&other));
        // The catalog of events is the kernel's; only who may ask is of interest here.
        if path != "/notification-settings" {
            assert_eq!(status, 200, "{path}: {said}");
        }
    }
    let row = at.row(&other);
    assert_eq!(row["persona"], "Renamed", "{row}");
    assert_eq!(row["muted"], true);
    assert_eq!(at.row(&private)["persona"], "Private");
    let (code, _, err) = at.tool(
        &place,
        &["pod-admin", "model", "a-model", "--session", &private],
    );
    assert_ne!(code, 0);
    assert!(err.contains("403"), "{err}");
}

#[test]
fn the_commands_do_what_their_routes_do() {
    let place = Place::new("agent-commands");
    let at = scene(&place);
    let said = |args: &[&str]| at.said(&place, args);

    let made = said(&["pod-admin", "agent", "branch", "--name", "Side"]);
    let side = made["session"].as_str().unwrap();
    assert_eq!(made["branched_by"]["session"], at.open.as_str());
    said(&["pod-admin", "agent", "rename", side, "Aside"]);
    said(&["pod-admin", "agent", "mute", side, "on"]);
    said(&["pod-admin", "agent", "snooze", side, "--minutes", "30"]);
    let row = at.row(side);
    assert_eq!(row["persona"], "Aside");
    assert_eq!(row["muted"], true);
    assert!(row["snoozed_until"].as_i64().is_some(), "{row}");
    said(&[
        "pod-admin",
        "agent",
        "proactive",
        side,
        "--lingering",
        "off",
    ]);
    said(&["pod-admin", "agent", "tools", side, "--none"]);
    said(&["pod-admin", "agent", "archived", "--limit", "5"]);
    assert_eq!(
        said(&["pod-admin", "agent", "cost"])["session"],
        at.open.as_str()
    );

    said(&["pod-admin", "persona", "create", "Nora", "--no-picture"]);
    let words = "Short and dry.";
    said(&[
        "pod-admin",
        "persona",
        "edit",
        "nora",
        "--personality",
        words,
    ]);
    let nora = || {
        let listed = said(&["pod-admin", "persona", "list"]);
        let mut rows = listed.as_array().unwrap().clone().into_iter();
        rows.find(|persona| persona["name"] == "Nora")
    };
    assert_eq!(nora().unwrap()["personality"], words);
    said(&["pod-admin", "persona", "delete", "Nora"]);
    assert!(nora().is_none());

    let (code, out, err) = at.tool(
        &place,
        &[
            "pod-admin",
            "schedule",
            "add",
            &at.open,
            "--name",
            "Morning",
            "--cron",
            "0 8 * * *",
            "--prompt",
            "Look at the mail",
        ],
    );
    assert_eq!(code, 0, "{out}{err}");
    let id = out.split(['(', ')']).nth(1).unwrap();
    let edited = said(&["pod-admin", "schedule", "edit", id, "--cron", "0 9 * * *"]);
    assert_eq!(edited["schedule"]["cron_expression"], "0 9 * * *");
    assert_eq!(edited["schedule"]["prompt"], "Look at the mail");

    said(&["pod-admin", "modules", "list"]);
    said(&["pod-admin", "notifications", "show"]);
    said(&["pod-admin", "playback-history", "--limit", "3"]);
    said(&["pod-admin", "proactive", "audit"]);
    said(&[
        "pod-admin",
        "proactive",
        "settings",
        "--set",
        r#"{"quiet_hours_start": 21}"#,
    ]);
    assert_eq!(
        said(&["pod-admin", "proactive", "settings"])["quiet_hours_start"],
        21
    );
    let (code, _, err) = at.tool(&place, &["pod-admin", "agent", "mute", side]);
    assert_eq!(code, 2, "{err}");
    assert!(err.contains("usage: pod-admin agent mute"), "{err}");
}

#[test]
fn an_agent_deletes_a_recording_and_keeps_libraries_in_order() {
    let place = Place::new("agent-libraries");
    let at = scene(&place);
    let heard = fetch(
        &at.host,
        TOKEN,
        "POST",
        "/recordings",
        &[("content-type", "audio/wav")],
        b"audio",
    );
    let recording: Value = serde_json::from_slice(&heard.body).unwrap();
    let id = recording["id"]
        .as_str()
        .unwrap_or_else(|| panic!("{recording}"));
    at.said(&place, &["pod-admin", "recording", "delete", id]);
    assert_eq!(at.host.get("/recordings")["total"], 0);

    let library = |args: &[&str]| {
        let mut line = vec!["pod-agent-artifacts", "library"];
        line.extend(args);
        at.said(&place, &line)
    };
    let id_of = |made: &Value| {
        made["library"]["library_id"]
            .as_str()
            .unwrap_or_else(|| panic!("{made}"))
            .to_owned()
    };
    let shelf = id_of(&library(&["create", "Shelf"]));
    let box_in_it = id_of(&library(&["create", "Box", "--parent", &shelf]));
    library(&["rename", &box_in_it, "Crate"]);
    let rows = |id: &str| {
        let listed = library(&["list"]);
        let mut rows = listed["libraries"].as_array().unwrap().clone().into_iter();
        rows.find(|row| row["library_id"] == id)
    };
    let row = rows(&box_in_it).unwrap();
    assert_eq!(row["name"], "Crate");
    assert_eq!(row["parent_library_id"], shelf.as_str());

    let made = at.said(
        &place,
        &[
            "pod-agent-artifacts",
            "create",
            &at.open,
            "document",
            "Findings",
            "What was found",
            r#"{"content": "Nothing."}"#,
        ],
    );
    let artifact = made["artifact_id"].as_str().unwrap();
    library(&["add", &box_in_it, artifact]);
    assert_eq!(rows(&box_in_it).unwrap()["artifact_count"], 1);
    library(&["move", &box_in_it, "--top"]);
    assert!(rows(&box_in_it).unwrap()["parent_library_id"].is_null());
    library(&["delete", &shelf]);
    assert!(rows(&shelf).is_none());
}

#[test]
fn one_offs_from_a_private_agent_stay_private_when_another_agent_knows_the_id() {
    let place = Place::new("prompt-private");
    let at = scene(&place);
    let (private, _) = at.private(&place);
    let (code, out, err) = tool(
        &at.host,
        &place.root,
        None,
        &[
            "pod-admin",
            "prompt",
            "--from",
            &private,
            "--to",
            &at.open,
            "--delay",
            "45m",
            "--text",
            "private reminder",
        ],
    );
    assert_eq!(code, 0, "{err}");
    let id = out.lines().find_map(|s| s.strip_prefix("id=")).unwrap();
    let listed = at
        .said(&place, &["pod-admin", "prompt", "--list"])
        .to_string();
    assert!(!listed.contains("private reminder") && !listed.contains(id));
    assert_ne!(
        at.tool(&place, &["pod-admin", "prompt", "--cancel", id]).0,
        0
    );
    let owner = at
        .host
        .get(&format!("/agent-schedules/one-offs?session={private}"));
    assert_eq!(owner["prompts"][0]["id"], id);
}

#[test]
fn a_personal_turn_manages_another_chats_queue_with_its_name_in_the_history() {
    let place = Place::new("queue-actions");
    let at = scene(&place);
    let target = at.host.new_agent("Busy");
    at.host.send(&target, "sleep 60", "working");
    wait_for("the turn to start", || at.host.state(&target) == "thinking");
    at.host.send(&target, "draft", "later");
    let list = || at.said(&place, &["pod-admin", "queue", "list", &target]);
    assert_eq!(list()["items"][0]["id"], "later");
    let action = |args: &[&str]| at.said(&place, &[&["pod-admin", "queue"][..], args].concat());
    assert_eq!(
        action(&["edit", "later", "--text", "new words"])["ok"],
        true
    );
    let edited = &list()["items"][0];
    assert_eq!(edited["text"], "new words");
    assert_eq!(edited["origin"], "agent");
    assert_eq!(edited["sender"]["agent_id"], agent_id(&at.host, &at.open));
    assert_eq!(action(&["withdraw", "later"])["ok"], true);
    assert_eq!(list()["items"], json!([]));
    let log = at.said(&place, &["pod-admin", "actions"]);
    assert_eq!(log["actions"][0]["action"], "queue withdraw");
    assert_eq!(log["actions"][1]["action"], "queue edit");
    assert_eq!(log["actions"][0]["session"], at.open);
    assert!(!log.to_string().contains("new words"));
    let (private, _) = at.private(&place);
    assert_ne!(
        at.tool(&place, &["pod-admin", "queue", "list", &private]).0,
        0
    );
}

#[test]
fn jobs_are_discoverable_by_id_with_their_timeline_and_scrubbed_output() {
    let place = Place::new("jobs-admin");
    let at = scene(&place);
    let worker = at.host.new_agent("Builder");
    let bg = |args: &[&str]| {
        let (code, out, err) = tool(
            &at.host,
            &place.root,
            None,
            &[&["pod-agent-bg", worker.as_str()][..], args].concat(),
        );
        assert_eq!(code, 0, "{err}");
        out.trim().to_string()
    };
    let handle = bg(&["job-upsert", "compile", "test", "Build"]);
    let log = place.root.join("work/build.log");
    std::fs::write(&log, "starting\npassword=example-only\nfinished\n").unwrap();
    bg(&["job-log", &handle, log.to_str().unwrap()]);
    let jobs = |args: &[&str]| at.said(&place, &[&["pod-admin", "jobs"][..], args].concat());
    let listed = jobs(&["list"]);
    assert!(
        listed["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["job_id"] == "compile" && r["session"] == worker)
    );
    bg(&["job-finish", &handle]);
    assert_eq!(jobs(&["show", "compile"])["job"]["is_terminal"], true);
    assert!(
        !jobs(&["timeline", "compile"])["timeline"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let output = jobs(&["log", "compile"]);
    let text = output["log"]["text"].as_str().unwrap();
    assert!(
        text.contains("finished") && !text.contains("example-only"),
        "{output}"
    );
    let (private, _) = at.private(&place);
    let (exit, _, _) = tool(
        &at.host,
        &place.root,
        None,
        &[
            "pod-agent-bg",
            &private,
            "job-upsert",
            "exclusive",
            "test",
            "Confidential",
        ],
    );
    assert_eq!(exit, 0);
    assert!(!jobs(&["list"]).to_string().contains("Confidential"));
    assert_ne!(
        at.tool(&place, &["pod-admin", "jobs", "log", "exclusive"])
            .0,
        0
    );
}

#[test]
fn a_verified_personal_turn_can_warm_only_a_readable_chat() {
    let place = Place::new("warm-by-turn");
    let at = scene(&place);
    let target = at.host.new_agent("Ready");
    let answer = at.said(&place, &["pod-admin", "agent", "warm", &target]);
    assert_eq!(answer["ok"], true);
    let log = at.said(&place, &["pod-admin", "actions"]);
    assert_eq!(log["actions"][0]["action"], "agent warm");
    let (private, _) = at.private(&place);
    assert_ne!(
        at.tool(&place, &["pod-admin", "agent", "warm", &private]).0,
        0
    );
}

#[test]
fn the_profile_commands_edit_one_agent_and_leave_a_private_agent_alone() {
    let place = Place::new("profile-commands");
    let at = scene(&place);
    let target = at.host.new_agent("Guide");
    let say = |args: &[&str]| at.said(&place, &[&["pod-admin"][..], args].concat());
    say(&["agent", "personality", &target, "Use short sentences."]);
    assert_eq!(
        say(&["agent", "profile", &target])["personality"],
        "Use short sentences."
    );
    assert_eq!(say(&["voice", "providers"]), at.host.get("/tts/providers"));
    assert_eq!(
        say(&["agent", "voice", &target, "cartesia", "example-voice"])["ok"],
        true
    );
    assert_eq!(say(&["actions"])["actions"][0]["action"], "agent voice");
    let (private, _) = at.private(&place);
    assert_ne!(
        at.tool(
            &place,
            &["pod-admin", "agent", "personality", &private, "Other"]
        )
        .0,
        0
    );
}

#[test]
fn vocabulary_commands_assign_a_profile_to_the_requested_readable_agent() {
    let place = Place::new("dictation-commands");
    let at = scene(&place);
    let target = at.host.new_agent("Guide");
    let vocab = |args: &[&str]| at.said(&place, &[&["pod-admin", "vocab"][..], args].concat());
    let pack = vocab(&["new-pack", "Locations"]);
    let pk = pack["pack_id"].as_str().unwrap();
    vocab(&["add", pk, "Wrenfield"]);
    assert_eq!(vocab(&["terms", pk])["terms"][0]["text"], "Wrenfield");
    let profile = vocab(&["new-profile", "Trips"]);
    let id = profile["profile_id"].as_str().unwrap();
    vocab(&["attach", id, pk, "--position", "2"]);
    vocab(&["assign", &target, id]);
    let actual = vocab(&["profile", id]);
    assert_eq!(
        actual["assignments"][0]["agent_id"],
        agent_id(&at.host, &target)
    );
    assert_eq!(actual["packs"][0]["position"], 2);
    let (private, _) = at.private(&place);
    assert_ne!(
        at.tool(&place, &["pod-admin", "vocab", "assign", &private, id])
            .0,
        0
    );
    vocab(&["unassign", &target]);
    assert_eq!(vocab(&["assignments"])["assignments"], json!([]));
}
