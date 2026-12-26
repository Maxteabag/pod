use super::*;

/// Answers an agent's turn (one file, after an `ls`) and a check, which it tells apart by the
/// check's `--no-session-persistence`: how each was started is kept, and a check
/// speaks, unless a file `silent` lies beside it or the words it checks are "Never mind.". While a file `hold` lies beside it, a check
/// answers only once a file `go` does too. Asked whether a finding still matters, it says so
/// unless a file `moot` lies beside it.
const CLAUDE: &str = r##"#!/usr/bin/env python3
import json
import os
import pathlib
import sys
import time
import uuid

if "--version" in sys.argv:
    print("2.1.320 (Claude Code)")
    raise SystemExit(0)

root = pathlib.Path(__file__).resolve().parent
if "--no-session-persistence" in sys.argv:
    prompt = sys.stdin.read()
    with (root / "checks.jsonl").open("a") as lines:
        told = {name: os.environ.get(name, "") for name in (
            "CLARP_SESSION", "CLARP_HOST_ADDR", "CLARP_PROVIDER_TURN", "CLARP_RUST_MANAGED_TURN")}
        lines.write(json.dumps({"argv": sys.argv[1:], "prompt": prompt, "cwd": os.getcwd(),
                                "pid": os.getpid(), "told": told}) + "\n")
    if "<since>" in prompt:
        speak = not (root / "moot").exists()
        print(json.dumps({"speak": speak, "private_note": "still open" if speak else "already settled",
                          "message": "Circling back to earlier: ask first." if speak else ""}))
        raise SystemExit(0)
    while (root / "hold").exists() and not (root / "go").exists():
        time.sleep(0.1)
    if "<notebook>" in prompt:
        chat = prompt.split("] #", 1)[1].split("\n", 1)[0]
        print(json.dumps({"messages": [{"chat": "#" + chat, "text": "Worth a look: the README."}],
                          "notebook": "# Notes\n- the user looked at the files", "private_note": "the README is new"}))
    elif (root / "silent").exists() or prompt.rsplit("User: ", 1)[1].startswith("Never mind."):
        print(json.dumps({"speak": False, "message": "", "private_note": "nothing new"}))
    else:
        print(json.dumps({"speak": True, "message": "On second thought: ask for the statement first.",
                          "private_note": "a new fact"}))
    raise SystemExit(0)

incoming = json.loads(sys.stdin.readline())
with (root / "turns.jsonl").open("a") as lines:
    lines.write(json.dumps(sys.argv[1:]) + "\n")
turn = uuid.uuid4().hex

def send(kind, **fields):
    print(json.dumps({"type": kind, "session_id": "proactive-fixture", **fields}), flush=True)

send("system", subtype="init")
send("assistant", message={"id": "msg_work_" + turn, "role": "assistant", "content": [
    {"type": "tool_use", "id": "toolu_ls_" + turn, "name": "Bash", "input": {"command": "ls"}}
]})
send("user", message={"role": "user", "content": [
    {"type": "tool_result", "tool_use_id": "toolu_ls_" + turn, "content": "a.txt"}
]})
send("assistant", message={"id": "msg_final_" + turn, "role": "assistant", "content": [
    {"type": "text", "text": "One file."}
]})
send("result", subtype="success", is_error=False, result="One file.")
"##;

fn row(host: &Host, session: &str) -> Value {
    host.get("/agents/snapshot")["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["session"] == session)
        .unwrap()
        .clone()
}

fn checks(place: &Place) -> Vec<Value> {
    std::fs::read_to_string(place.root.join("checks.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// The arguments of a start, as they were given.
fn words(argv: &Value) -> Vec<&str> {
    let argv = argv.as_array().unwrap();
    argv.iter().map(|word| word.as_str().unwrap()).collect()
}

/// A check of Claude Code's has all a turn has, and is outside every conversation.
fn assert_full_access(argv: &[&str]) {
    assert!(argv.contains(&"--dangerously-skip-permissions"), "{argv:?}");
    assert!(argv.contains(&"--no-session-persistence"), "{argv:?}");
    for held in [
        "--tools",
        "--allowedTools",
        "--strict-mcp-config",
        "--setting-sources",
        "--disable-slash-commands",
        "--permission-mode",
        "--system-prompt",
        "--resume",
        "--session-id",
    ] {
        assert!(!argv.contains(&held), "{held}: {argv:?}");
    }
}

/// A phone of the owner's that leaves the Host a token for alerts.
fn phone(host: &Host, session: &str) {
    let (phone, _) = pair(host, "Phone", "full");
    let grant = format!(
        "pg1.{}.{}.{}",
        "1".repeat(64),
        "2".repeat(16),
        "3".repeat(64)
    );
    let device = json!({ "token": "c3".repeat(32), "session": session, "push_grant": grant });
    assert_eq!(
        host.ask_as(&phone, "POST", "/devices", Some(&device)),
        (200, json!({ "ok": true }))
    );
}

/// The alerts the relay was handed for taps (event `update`), each one's payload.
fn tap_pushes(relay: &StandInRelay) -> Vec<Value> {
    relay
        .taken()
        .into_iter()
        .filter_map(|(path, _, body)| {
            let notification = &body["notifications"][0];
            (path == "/v1/push/send"
                && notification["pushType"] == "alert"
                && notification["payload"]["event"] == "update")
                .then(|| notification["payload"].clone())
        })
        .collect()
}

/// The ids of the chat's taps of this track, oldest first.
fn taps(host: &Host, session: &str, track: &str) -> Vec<String> {
    host.turns(session)
        .iter()
        .filter(|row| row["proactive"] == track)
        .map(|row| row["id"].as_str().unwrap().to_owned())
        .collect()
}

/// What a phone is shown of a tap: the agent's name over the tap's words, in the agent's thread,
/// and a touch opens that chat at the tap.
fn assert_tap_push(push: &Value, host: &Host, session: &str, row_id: &str, text: &str) {
    let agent = row(host, session);
    assert_eq!(push["session"], session, "{push}");
    assert_eq!(push["agent_id"], agent["agent_id"], "{push}");
    assert_eq!(push["message_id"], row_id, "{push}");
    assert_eq!(push["aps"]["alert"]["title"], agent["persona"], "{push}");
    assert_eq!(push["aps"]["alert"]["body"], text, "{push}");
    assert_eq!(push["aps"]["thread-id"], session, "{push}");
    assert_eq!(push["kind"], "user-notification", "{push}");
}

/// A delivered Second Thought reaches the owner's phone as a push that opens its chat; a check
/// that stays silent pushes nothing, and neither does a tap in a muted chat.
#[test]
fn a_delivered_second_thought_is_pushed_and_a_silent_check_or_a_muted_chat_pushes_nothing() {
    let place = Place::new("proactive-push");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE);
    let relay = StandInRelay::start();
    // The attention arbiter would ask the same stand-in of every push: here each push is sent.
    let world = [
        ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
        ("CLARP_ATTENTION_ARBITER", "off"),
    ];
    let host = place.start_in(
        "proactive-owner",
        &["--push-relay", &format!("http://{}", relay.address)],
        &world,
    );
    let made = host.post("/agents", json!({"name": "Reader", "backend": "claude"}));
    let session = made["session"].as_str().unwrap().to_owned();
    phone(&host, &session);
    let asked = json!({"second_thought_enabled": true, "quiet_hours_start": 0,
                       "quiet_hours_end": 0, "daily_budget": 10});
    let (status, changed) = host.ask("PUT", "/proactive-settings", Some(&asked));
    assert_eq!(status, 200, "{changed}");

    // A check that finds nothing writes nothing and pushes nothing.
    std::fs::write(place.root.join("silent"), "").unwrap();
    host.send(&session, "What is here?", "push-1");
    wait_for("the silent check", || checks(&place).len() == 1);
    std::thread::sleep(Duration::from_secs(4));
    assert!(taps(&host, &session, "second_thought").is_empty());
    assert!(tap_pushes(&relay).is_empty(), "{:?}", tap_pushes(&relay));
    assert_eq!(host.get("/proactive-settings")["taps_today"], 0);

    // A check that speaks: the tap is in the chat and on the phone.
    std::fs::remove_file(place.root.join("silent")).unwrap();
    host.send(&session, "And now?", "push-2");
    wait_for("the second thought in the chat", || {
        !taps(&host, &session, "second_thought").is_empty()
    });
    let tap = taps(&host, &session, "second_thought").remove(0);
    wait_for("the tap's push", || !tap_pushes(&relay).is_empty());
    let pushes = tap_pushes(&relay);
    assert_eq!(pushes.len(), 1, "{pushes:?}");
    assert_tap_push(
        &pushes[0],
        &host,
        &session,
        &tap,
        "On second thought: ask for the statement first.",
    );

    // Muted: the tap is written, and nobody is paged.
    host.post("/agent-mute", json!({ "session": session, "muted": true }));
    host.send(&session, "Once more?", "push-3");
    wait_for("the muted chat's tap", || {
        taps(&host, &session, "second_thought").len() == 2
    });
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!(tap_pushes(&relay).len(), 1, "{:?}", tap_pushes(&relay));
    assert_eq!(host.get("/proactive-settings")["taps_today"], 2);

    // Snoozed: the agent's own reply ends a snooze, so the chat is snoozed after it and before
    // the check answers. The tap is written, pages nobody, and the snooze outlasts it.
    host.post("/agent-mute", json!({ "session": session, "muted": false }));
    std::fs::write(place.root.join("hold"), "").unwrap();
    host.send(&session, "Last one?", "push-4");
    wait_for("the fourth check to begin", || checks(&place).len() == 4);
    std::thread::sleep(Duration::from_secs(1));
    let until = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
        + 3_600_000;
    host.post(
        "/agent-snooze",
        json!({ "session": session, "snoozed_until": until }),
    );
    assert_eq!(row(&host, &session)["snoozed_until"], until);
    std::fs::write(place.root.join("go"), "").unwrap();
    wait_for("the snoozed chat's tap", || {
        taps(&host, &session, "second_thought").len() == 3
    });
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!(tap_pushes(&relay).len(), 1, "{:?}", tap_pushes(&relay));
    assert_eq!(row(&host, &session)["snoozed_until"], until);
    assert_eq!(host.get("/proactive-settings")["taps_today"], 3);
}

#[test]
fn a_second_thought_runs_only_where_it_is_on_and_speaks_into_that_chat_with_the_turns_tools() {
    let place = Place::new("proactive");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE);
    let world = [("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap())];
    let host = place.start_in("", &[], &world);

    // Off until the owner turns it on, on a frontier model.
    let settings = host.get("/proactive-settings");
    assert_eq!(settings["second_thought_enabled"], false);
    assert_eq!(settings["lingering_enabled"], false);
    assert_eq!(settings["model"], "claude-opus-5-6");
    assert_eq!(settings["daily_budget"], 4);
    assert_eq!(settings["taps_today"], 0);
    assert_eq!(settings["audit_log"], false);

    let workspace = place.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let made = host.post(
        "/agents",
        json!({"name": "Reader", "backend": "claude", "cwd": workspace}),
    );
    let session = made["session"].as_str().unwrap().to_owned();
    let agent = row(&host, &session);
    assert_eq!(agent["second_thought"], "default");
    assert_eq!(agent["lingering"], "default");
    assert_eq!(agent["proactive_eligible"], true);

    // Never quiet in this test, whatever the hour; one tap a day.
    let (status, changed) = host.ask(
        "PUT",
        "/proactive-settings",
        Some(&json!({"quiet_hours_start": 0, "quiet_hours_end": 0, "daily_budget": 1})),
    );
    assert_eq!(status, 200, "{changed}");
    assert_eq!(changed["second_thought_enabled"], false);
    assert_eq!(changed["daily_budget"], 1);
    let (status, _) = host.ask(
        "PUT",
        "/proactive-settings",
        Some(&json!({"quiet_hours_start": 24})),
    );
    assert_eq!(status, 400);

    // Off: a finished turn is checked by nobody.
    host.send(&session, "What is here?", "proactive-1");
    wait_for("the first turn", || host.state(&session) == "done");
    std::thread::sleep(Duration::from_secs(4));
    assert!(checks(&place).is_empty());

    // On for this agent alone.
    let events = host.listen();
    let set = host.post(
        "/agent-proactive",
        json!({"session": session, "second_thought": "on"}),
    );
    assert_eq!(set["ok"], true);
    assert_eq!(set["second_thought"], "on");
    assert_eq!(set["lingering"], "default");
    assert_eq!(row(&host, &session)["second_thought"], "on");
    wait_for("the agent's change on the roster", || {
        events.lock().unwrap().iter().any(|event| {
            event["type"] == "agent-roster"
                && event["kind"] == "proactive"
                && event["session"] == session.as_str()
                && event["fields"]["second_thought"] == "on"
        })
    });
    let (status, _) = host.ask(
        "POST",
        "/agent-proactive",
        Some(&json!({"session": session, "second_thought": "sometimes"})),
    );
    assert_eq!(status, 400);

    host.send(&session, "And now?", "proactive-2");
    wait_for("the second thought in the chat", || {
        host.turns(&session)
            .iter()
            .any(|row| row["proactive"] == "second_thought")
    });
    let turns = host.turns(&session);
    let tap = turns
        .iter()
        .find(|row| row["proactive"] == "second_thought")
        .unwrap();
    assert_eq!(tap["origin"], "system");
    assert_eq!(
        tap["text"],
        "On second thought: ask for the statement first."
    );

    let asked = checks(&place);
    assert_eq!(asked.len(), 1);
    let prompt = asked[0]["prompt"].as_str().unwrap();
    assert!(prompt.contains("Silence is the default."), "{prompt}");
    assert!(prompt.contains("User: And now?"), "{prompt}");
    assert!(prompt.contains("- Bash [ok]: ls -> a.txt"), "{prompt}");
    assert!(
        prompt.contains("Agent (the quick reply): One file."),
        "{prompt}"
    );
    assert!(prompt.contains("You have full access"), "{prompt}");
    assert!(prompt.contains("`pod-sub-agent`"), "{prompt}");
    assert!(prompt.contains("send an email or message"), "{prompt}");
    let argv = words(&asked[0]["argv"]);
    assert!(
        argv.windows(2)
            .any(|pair| pair == ["--model", "claude-opus-5-6"])
    );
    assert_full_access(&argv);
    // In the agent's own folder and as the agent, whose hooks leave its state alone.
    assert_eq!(
        PathBuf::from(asked[0]["cwd"].as_str().unwrap()),
        workspace.canonicalize().unwrap()
    );
    let told = &asked[0]["told"];
    assert_eq!(told["CLARP_SESSION"], session.as_str());
    assert_eq!(told["CLARP_RUST_MANAGED_TURN"], "1");
    assert_ne!(told["CLARP_HOST_ADDR"], "");
    assert_ne!(told["CLARP_PROVIDER_TURN"], "");
    assert_eq!(host.get("/proactive-settings")["taps_today"], 1);

    // The day's one tap is spent: the next turn is not even checked.
    host.send(&session, "One more?", "proactive-3");
    wait_for("the third turn", || {
        host.turns(&session)
            .iter()
            .filter(|row| row["text"] == "One file.")
            .count()
            == 3
    });
    std::thread::sleep(Duration::from_secs(4));
    assert_eq!(checks(&place).len(), 1);
    // The agent's conversation goes on in its own session, which the check never touched.
    let turns = std::fs::read_to_string(place.root.join("turns.jsonl")).unwrap();
    let resumed: Vec<String> = turns
        .lines()
        .map(|line| {
            let argv: Value = serde_json::from_str(line).unwrap();
            let argv = words(&argv);
            let named = argv.windows(2).find(|pair| pair[0] == "--resume");
            named.map_or(String::new(), |pair| pair[1].to_owned())
        })
        .collect();
    assert_eq!(resumed.len(), 3);
    assert_eq!(resumed[1], "proactive-fixture");
    assert_eq!(resumed[2], resumed[1]);
    assert_eq!(
        host.turns(&session)
            .iter()
            .filter(|row| row["proactive"] == "second_thought")
            .count(),
        1
    );

    // A helper is never read.
    let helper = host.post(
        "/agents",
        json!({"name": "Helper", "backend": "claude", "parent": session, "role": "helper"}),
    );
    let helper = helper["session"].as_str().unwrap();
    assert_eq!(row(&host, helper)["proactive_eligible"], false);
    let (status, refused) = host.ask(
        "POST",
        "/agent-proactive",
        Some(&json!({"session": helper, "lingering": "on"})),
    );
    assert_eq!(status, 409, "{refused}");

    // What the owner chose outlives a restart.
    host.kill();
    let restarted = place.start_in("", &[], &world);
    assert_eq!(row(&restarted, &session)["second_thought"], "on");
    assert_eq!(restarted.get("/proactive-settings")["daily_budget"], 1);
}

/// In quiet hours nothing is checked. A check goes on when the user writes on, beside the agent's
/// next turn, and the model then judges from what was said since whether its finding still
/// matters: it speaks to where the chat is now, or says nothing.
#[test]
fn a_check_goes_on_when_the_chat_does_and_the_model_judges_whether_it_still_matters() {
    let place = Place::new("proactive-moved");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE);
    let host = place.start_in(
        "",
        &[],
        &[("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap())],
    );
    let made = host.post("/agents", json!({"name": "Reader", "backend": "claude"}));
    let session = made["session"].as_str().unwrap().to_owned();
    let put = |settings: Value| {
        let (status, changed) = host.ask("PUT", "/proactive-settings", Some(&settings));
        assert_eq!(status, 200, "{changed}");
    };
    // The Hosts of the tests live in UTC.
    let hour = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        / 3600
        % 24;
    put(
        json!({"second_thought_enabled": true, "quiet_hours_start": hour,
               "quiet_hours_end": (hour + 2) % 24, "audit_log": true}),
    );
    host.send(&session, "What is here?", "moved-1");
    wait_for("the turn in quiet hours", || host.state(&session) == "done");
    std::thread::sleep(Duration::from_secs(4));
    assert!(checks(&place).is_empty());

    put(json!({"quiet_hours_start": 0, "quiet_hours_end": 0}));
    std::fs::write(place.root.join("hold"), "").unwrap();
    host.send(&session, "And now?", "moved-2");
    wait_for("the check that is held", || checks(&place).len() == 1);
    // The agent answers the next words while the check of the ones before still looks.
    host.send(&session, "Now something else.", "moved-3");
    wait_for("the check of the newer turn", || checks(&place).len() == 2);
    let runs = |check: &Value| {
        let stat = std::fs::read_to_string(format!("/proc/{}/stat", check["pid"]));
        stat.is_ok_and(|stat| !stat.contains(") Z"))
    };
    std::thread::sleep(Duration::from_secs(2));
    assert!(checks(&place).iter().all(runs), "{:?}", checks(&place));
    std::fs::write(place.root.join("go"), "").unwrap();
    let judged = || -> Vec<Value> {
        let mut asked = checks(&place);
        asked.retain(|check| check["prompt"].as_str().unwrap().contains("<since>"));
        asked
    };
    let texts = || -> Vec<String> {
        let mut rows = host.turns(&session);
        rows.retain(|row| row["proactive"] == "second_thought");
        rows.iter()
            .map(|row| row["text"].as_str().unwrap().to_owned())
            .collect()
    };
    wait_for("both taps", || texts().len() == 2);
    assert!(
        texts().contains(&"Circling back to earlier: ask first.".to_owned()),
        "{:?}",
        texts()
    );
    let asked = judged();
    let first = asked
        .iter()
        .map(|check| check["prompt"].as_str().unwrap())
        .find(|prompt| {
            prompt.contains("Agent (the quick reply)") && {
                let checked = prompt.split("</checked>").next().unwrap();
                !checked.contains("Now something else.")
            }
        })
        .unwrap();
    let since = first.split("<since>").nth(1).unwrap();
    assert!(since.contains("User: Now something else."), "{first}");
    assert!(first.contains("ask for the statement first."), "{first}");
    // It is shown all it needs, and has nothing to act with.
    let argv = words(&asked[0]["argv"]);
    assert!(argv.windows(2).any(|pair| pair == ["--tools", ""]));
    assert!(!argv.contains(&"--dangerously-skip-permissions"));

    // The trail keeps what it found and why that still matters.
    let kept = |outcome: &str| -> Vec<Value> {
        let mut entries = host.get("/proactive-audit")["entries"].clone();
        let entries = entries.as_array_mut().unwrap();
        entries.retain(|entry| entry["outcome"] == outcome);
        std::mem::take(entries)
    };
    assert_eq!(kept("skipped: quiet hours").len(), 1);
    wait_for("both taps in the trail", || kept("spoke").len() == 2);
    let spoke = kept("spoke");
    let anew = spoke
        .iter()
        .find(|entry| entry["message_preview"] == "Circling back to earlier: ask first.")
        .unwrap();
    assert_eq!(anew["private_note"], "a new fact\nstill open");

    // Moot by now, as the model judges: the older finding is not said.
    std::fs::remove_file(place.root.join("go")).unwrap();
    std::fs::write(place.root.join("moot"), "").unwrap();
    let before = (checks(&place).len(), judged().len());
    host.send(&session, "And this?", "moved-4");
    wait_for("the next check", || checks(&place).len() == before.0 + 1);
    host.send(&session, "Never mind.", "moved-5");
    wait_for("the check of the last words", || {
        checks(&place).len() == before.0 + 2
    });
    std::fs::write(place.root.join("go"), "").unwrap();
    wait_for("the judgement", || judged().len() == before.1 + 1);
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(texts().len(), 2, "{:?}", texts());
    assert_eq!(host.get("/proactive-settings")["taps_today"], 2);

    let moot = kept("silent: no longer matters");
    assert_eq!(moot.len(), 1, "{moot:?}");
    assert_eq!(moot[0]["private_note"], "a new fact\nalready settled");
    assert_eq!(moot[0]["message_preview"], "");

    // Turned off while it looks: what it found is not said.
    std::fs::remove_file(place.root.join("go")).unwrap();
    let before = checks(&place).len();
    host.send(&session, "One more?", "moved-6");
    wait_for("the last check", || checks(&place).len() == before + 1);
    put(json!({"second_thought_enabled": false}));
    std::fs::write(place.root.join("go"), "").unwrap();
    wait_for("the end of the last check", || {
        !runs(&checks(&place)[before])
    });
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(texts().len(), 2, "{:?}", texts());
    let dropped = kept("dropped: turned off, quiet hours or budget");
    assert_eq!(dropped.len(), 1, "{dropped:?}");
    assert_eq!(dropped[0]["private_note"], "a new fact");
    assert_eq!(dropped[0]["message_preview"], "");
}

/// Codex and Antigravity check with the same full access, in the agent's folder, and keep no
/// conversation of it where the user's are.
#[test]
fn codex_and_antigravity_check_with_full_access_and_keep_no_conversation() {
    let place = Place::new("proactive-tools");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE);
    let codex = place.root.join("codex");
    program(
        &codex,
        r##"#!/usr/bin/env python3
import json, os, pathlib, sys
root = pathlib.Path(__file__).resolve().parent
argv = sys.argv[1:]
prompt = sys.stdin.read()
schema = json.load(open(argv[argv.index("--output-schema") + 1]))
with (root / "codex-checks").open("a") as out:
    out.write(json.dumps({"argv": argv, "cwd": os.getcwd(), "prompt": prompt, "schema": schema,
                          "session": os.environ.get("CLARP_SESSION")}) + "\n")
said = json.dumps({"speak": True, "message": "Codex looked.", "private_note": "n"})
print(json.dumps({"type": "item.completed", "item": {"type": "agent_message", "text": said}}))
"##,
    );
    let agy = host_acp_peer(&place, "check");
    let gemini = place.root.join(".gemini");
    std::fs::create_dir_all(gemini.join("config")).unwrap();
    std::fs::write(gemini.join("oauth_creds.json"), "{}").unwrap();
    let host = place.start_in(
        "",
        &[],
        &[
            ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
            ("CLARP_CODEX_PROGRAM", codex.to_str().unwrap()),
            ("CLARP_AGY_PROGRAM", agy.to_str().unwrap()),
            ("HOME", place.root.to_str().unwrap()),
        ],
    );
    let workspace = place.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let workspace = workspace.canonicalize().unwrap();
    let made = host.post(
        "/agents",
        json!({"name": "Reader", "backend": "claude", "cwd": workspace}),
    );
    let session = made["session"].as_str().unwrap().to_owned();
    let check = |provider: &str, model: &str, kept: &str| -> Value {
        let before = taps(&host, &session, "second_thought").len();
        let (status, changed) = host.ask(
            "PUT",
            "/proactive-settings",
            Some(
                &json!({"second_thought_enabled": true, "quiet_hours_start": 0,
                        "quiet_hours_end": 0, "provider": provider, "model": model}),
            ),
        );
        assert_eq!(status, 200, "{changed}");
        host.send(&session, "What is here?", &format!("tools-{provider}"));
        wait_for("the check's tap", || {
            taps(&host, &session, "second_thought").len() == before + 1
        });
        let kept = std::fs::read_to_string(place.root.join(kept)).unwrap();
        let started: Value = serde_json::from_str(kept.trim()).unwrap();
        assert_eq!(started["cwd"], json!(workspace), "{started}");
        assert_eq!(started["session"], session.as_str(), "{started}");
        started
    };

    let started = check("codex", "gpt-6-sol", "codex-checks");
    let argv = words(&started["argv"]);
    assert!(argv.contains(&"--dangerously-bypass-approvals-and-sandbox"));
    assert!(argv.contains(&"--ephemeral"));
    for held in ["--sandbox", "--ignore-user-config", "--disable", "resume"] {
        assert!(!argv.contains(&held), "{held}: {argv:?}");
    }
    assert_eq!(started["schema"]["required"][0], "speak");

    let started = check("agy-acp", "gemini-4-carbon-high", "agy-checks");
    let argv = words(&started["args"]);
    assert_eq!(
        argv[..3],
        ["acp", "--dangerously-skip-permissions", "--gemini-dir"]
    );
    // Its home is the user's; its conversation lies in a profile that is gone with it.
    assert_eq!(started["home"], json!(place.root));
    let profile = PathBuf::from(argv[3]);
    assert_ne!(profile, gemini);
    assert_eq!(started["linked"], json!([true, true]));
    wait_for("the end of the profile", || !profile.exists());
    assert!(gemini.join("oauth_creds.json").exists());
    assert!(gemini.join("config").is_dir());
}

#[test]
fn lingering_reads_the_new_exchanges_once_keeps_its_notebook_and_taps_the_chat_it_is_about() {
    let place = Place::new("lingering");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE);
    let relay = StandInRelay::start();
    let relayed = format!("http://{}", relay.address);
    let args = ["--push-relay", relayed.as_str()];
    let world = [
        ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
        ("CLARP_ATTENTION_ARBITER", "off"),
    ];
    let host = place.start_in("lingering-owner", &args, &world);
    let made = host.post("/agents", json!({"name": "Reader", "backend": "claude"}));
    let session = made["session"].as_str().unwrap().to_owned();
    phone(&host, &session);
    let (status, changed) = host.ask(
        "PUT",
        "/proactive-settings",
        Some(
            &json!({"lingering_enabled": true, "quiet_hours_start": 0, "quiet_hours_end": 0,
                     "audit_log": true}),
        ),
    );
    assert_eq!(status, 200, "{changed}");
    assert_eq!(changed["lingering_enabled"], true);
    assert_eq!(changed["second_thought_enabled"], false);
    host.send(&session, "What is here?", "lingering-1");
    wait_for("the turn", || host.state(&session) == "done");
    // It thinks when it starts, and then not again for hours.
    host.kill();
    let host = place.start_in("lingering-owner", &args, &world);
    wait_for("the tap in the chat", || {
        host.turns(&session)
            .iter()
            .any(|row| row["proactive"] == "lingering")
    });
    let turns = host.turns(&session);
    let tap = turns
        .iter()
        .find(|row| row["proactive"] == "lingering")
        .unwrap();
    assert_eq!(tap["text"], "Worth a look: the README.");
    assert_eq!(tap["origin"], "system");
    // The tap reaches the owner's phone and opens its chat.
    wait_for("the tap's push", || !tap_pushes(&relay).is_empty());
    let pushes = tap_pushes(&relay);
    assert_eq!(pushes.len(), 1, "{pushes:?}");
    let tap_id = tap["id"].as_str().unwrap();
    assert_tap_push(
        &pushes[0],
        &host,
        &session,
        tap_id,
        "Worth a look: the README.",
    );
    let asked = checks(&place);
    assert_eq!(
        asked.len(),
        1,
        "Second Thought is off: only Lingering asked"
    );
    // It has all an agent's turn has, as no agent: its tools reach this Host.
    let argv = words(&asked[0]["argv"]);
    assert_full_access(&argv);
    let told = &asked[0]["told"];
    assert_eq!(told["CLARP_SESSION"], "");
    assert_eq!(told["CLARP_PROVIDER_TURN"], "");
    assert_ne!(told["CLARP_HOST_ADDR"], "");
    let prompt = asked[0]["prompt"].as_str().unwrap();
    assert!(prompt.contains("`pod-sub-agent`"), "{prompt}");
    assert!(prompt.contains("send an email or message"), "{prompt}");
    let persona = row(&host, &session)["persona"].as_str().unwrap().to_owned();
    assert!(
        prompt.contains(&format!("#{session}: {persona}, in ")),
        "{prompt}"
    );
    assert!(
        prompt.contains(&format!("] #{session}\nUser: What is here?")),
        "{prompt}"
    );
    assert!(prompt.contains("Agent (excerpt): One file."), "{prompt}");
    let data = place.root.join("data");
    assert_eq!(
        std::fs::read_to_string(data.join("lingering-notebook.md")).unwrap(),
        "# Notes\n- the user looked at the files"
    );
    assert_eq!(host.get("/proactive-settings")["taps_today"], 1);
    let kept = &host.get("/proactive-audit")["entries"];
    assert_eq!(kept.as_array().unwrap().len(), 1, "{kept}");
    assert_eq!(kept[0]["track"], "lingering");
    assert_eq!(kept[0]["session"], session.as_str());
    assert_eq!(kept[0]["outcome"], "spoke");
    assert_eq!(kept[0]["private_note"], "the README is new");
    assert_eq!(kept[0]["message_preview"], "Worth a look: the README.");
    assert!(kept[0].get("turn_id").is_none(), "{kept}");
    host.kill();
    let host = place.start_in("lingering-owner", &args, &world);
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(checks(&place).len(), 1);
    assert_eq!(taps(&host, &session, "lingering").len(), 1);
    host.kill();
    // On another day it thinks again though the user said nothing more: what it remembers may
    // meet the date. It is told what it told them, and not what it has read.
    let state = data.join("proactive-state.json");
    let mut ledger: Value =
        serde_json::from_str(&std::fs::read_to_string(&state).unwrap()).unwrap();
    let last = ledger["last_sweep_ms"].as_i64().unwrap();
    ledger["last_sweep_ms"] = json!(last - 2 * 24 * 60 * 60 * 1000);
    std::fs::write(&state, ledger.to_string()).unwrap();
    let _host = place.start_in("lingering-owner", &args, &world);
    wait_for("the thought of a new day", || checks(&place).len() == 2);
    let asked = checks(&place);
    let prompt = asked[1]["prompt"].as_str().unwrap();
    assert!(
        prompt.contains(&format!(
            "] #{session}\nYou told the user: Worth a look: the README."
        )),
        "{prompt}"
    );
    assert!(!prompt.contains("User: What is here?"), "{prompt}");
    assert!(
        prompt.contains("- the user looked at the files"),
        "{prompt}"
    );
}

/// Off, a check leaves no trace of its reasoning on the disk; on, the model's own line is kept
/// for a check that stayed silent and for one that spoke, for the owner and no agent, until he
/// clears it.
#[test]
fn the_audit_trail_keeps_why_a_check_spoke_or_stayed_silent_only_while_the_owner_has_it_on() {
    let place = Place::new("proactive-audit");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE);
    let world = [("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap())];
    let host = place.start_in("proactive-audit-owner", &[], &world);
    let features = &host.get("/server-info")["capabilities"]["features"];
    assert!(
        features
            .as_array()
            .unwrap()
            .contains(&json!("proactive_audit_log"))
    );
    let made = host.post("/agents", json!({"name": "Reader", "backend": "claude"}));
    let session = made["session"].as_str().unwrap().to_owned();
    let on = json!({"second_thought_enabled": true, "quiet_hours_start": 0,
                    "quiet_hours_end": 0, "daily_budget": 10});
    assert_eq!(host.ask("PUT", "/proactive-settings", Some(&on)).0, 200);
    let file = place.root.join("data/proactive-audit.jsonl");

    host.send(&session, "What is here?", "audit-1");
    wait_for("the unrecorded tap", || {
        taps(&host, &session, "second_thought").len() == 1
    });
    std::thread::sleep(Duration::from_secs(1));
    assert!(!file.exists());
    assert_eq!(
        host.get("/proactive-audit"),
        json!({"audit_log": false, "entries": []})
    );

    let (status, changed) = host.ask(
        "PUT",
        "/proactive-settings",
        Some(&json!({"audit_log": true})),
    );
    assert_eq!((status, &changed["audit_log"]), (200, &json!(true)));
    let entries = || host.get("/proactive-audit")["entries"].clone();
    let count = || entries().as_array().unwrap().len();
    std::fs::write(place.root.join("silent"), "").unwrap();
    host.send(&session, "And now?", "audit-2");
    wait_for("the silent check's entry", || count() == 1);
    std::fs::remove_file(place.root.join("silent")).unwrap();
    host.send(&session, "Once more?", "audit-3");
    wait_for("the spoken check's entry", || count() == 2);

    let kept = entries();
    assert_eq!(kept[0]["outcome"], "spoke", "{kept}");
    assert_eq!(kept[0]["private_note"], "a new fact");
    assert_eq!(
        kept[0]["message_preview"],
        "On second thought: ask for the statement first."
    );
    assert_eq!(kept[1]["outcome"], "silent");
    assert_eq!(kept[1]["private_note"], "nothing new");
    assert_eq!(kept[1]["message_preview"], "");
    for entry in kept.as_array().unwrap() {
        assert_eq!(entry["track"], "second_thought");
        assert_eq!(entry["session"], session.as_str());
        assert_eq!(entry["agent_name"], row(&host, &session)["persona"]);
        assert_eq!(entry["provider"], "claude");
        assert_eq!(entry["model"], "claude-opus-5-6");
        assert!(entry["turn_id"].is_u64() && entry["duration_ms"].is_u64());
        assert!(entry["timestamp_ms"].as_i64().unwrap() > 0);
    }
    let newest = host.get("/proactive-audit?limit=1");
    assert_eq!(newest["entries"], json!([kept[0]]));

    let tools = clarp_host::tool_token(&host.token);
    let (limited, _) = pair(&host, "Guest", "limited");
    for stranger in [&tools, &limited] {
        for method in ["GET", "DELETE"] {
            let (status, _) = host.ask_as(stranger, method, "/proactive-audit", None);
            assert_eq!(status, 403, "{method}");
        }
    }
    assert_eq!(count(), 2);
    assert_eq!(host.ask("DELETE", "/proactive-audit", None).0, 200);
    assert!(!file.exists());
    assert_eq!(
        host.get("/proactive-audit"),
        json!({"audit_log": true, "entries": []})
    );
}
