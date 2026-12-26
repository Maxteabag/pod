use super::*;

/// Answers an agent's turn (one file, after an `ls`) and a read-only check, which it tells apart
/// by the check's `--no-session-persistence`: the check's prompt and arguments are kept, and it
/// speaks, unless a file `silent` lies beside it. While a file `hold` lies beside it, a check
/// answers only once a file `go` does too.
const CLAUDE: &str = r##"#!/usr/bin/env python3
import json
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
        lines.write(json.dumps({"argv": sys.argv[1:], "prompt": prompt}) + "\n")
    while (root / "hold").exists() and not (root / "go").exists():
        time.sleep(0.1)
    if "<notebook>" in prompt:
        chat = prompt.split("] #", 1)[1].split("\n", 1)[0]
        print(json.dumps({"messages": [{"chat": "#" + chat, "text": "Worth a look: the README."}],
                          "notebook": "# Notes\n- the user looked at the files", "private_note": "n"}))
    elif (root / "silent").exists():
        print(json.dumps({"speak": False, "message": "", "private_note": "nothing new"}))
    else:
        print(json.dumps({"speak": True, "message": "On second thought: ask for the statement first.",
                          "private_note": "a new fact"}))
    raise SystemExit(0)

incoming = json.loads(sys.stdin.readline())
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

    let made = host.post("/agents", json!({"name": "Reader", "backend": "claude"}));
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
    let argv: Vec<&str> = asked[0]["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|arg| arg.as_str().unwrap())
        .collect();
    assert!(
        argv.windows(2)
            .any(|pair| pair == ["--model", "claude-opus-5-6"])
    );
    assert!(
        argv.windows(2)
            .any(|pair| pair == ["--tools", "WebSearch,WebFetch"])
    );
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
        Some(&json!({"lingering_enabled": true, "quiet_hours_start": 0, "quiet_hours_end": 0})),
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
    let prompt = asked[0]["prompt"].as_str().unwrap();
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
    host.kill();
    let host = place.start_in("lingering-owner", &args, &world);
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(checks(&place).len(), 1);
    assert_eq!(taps(&host, &session, "lingering").len(), 1);
}
