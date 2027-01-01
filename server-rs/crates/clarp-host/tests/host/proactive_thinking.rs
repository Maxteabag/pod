use super::*;

mod proactive_audit;
mod proactive_lingering;
mod proactive_piggyback;
mod proactive_self_edit;

/// Answers an agent's turn (one file, after an `ls`) and a check, which it tells apart by the
/// check's `--no-session-persistence`: how each was started is kept, and a check speaks, unless a
/// file `silent` lies beside it or the words it checks are "Never mind.". While a file `hold` lies
/// beside it, a check answers only once a file `go` does too. Where it may correct the reply and a
/// file `revised` lies beside it, it answers with that text too. Asked whether a finding still
/// matters, it says so unless a file `moot` lies beside it. The deep research after a correction
/// is kept apart (`research.jsonl`), and says only what a file `deeper` has. While a file `urgent`
/// lies there, what a check says is for the agent to act on now. What a turn was sent is kept
/// (`prompts.jsonl`). With what it says it has a word for the agent alone.
/// While a file `mute` lies there it gives no answer to that. Of what waits for a call it makes one
/// message, and has it said now.
/// What a file `said` holds takes the place of what it answers there, or of all its `messages`. While a file `busy` lies there a turn does not get to its answer.
pub(crate) const CLAUDE: &str = r##"#!/usr/bin/env python3
import json
import os
import pathlib
import re
import sys
import time
import uuid

if "--version" in sys.argv:
    print("2.1.320 (Claude Code)")
    raise SystemExit(0)

root = pathlib.Path(__file__).resolve().parent
if sys.argv[1:] == ["auth", "status"]:
    print(json.dumps({"loggedIn": not (root / "signed-out").exists()}))
    raise SystemExit(0)
if "--print" in sys.argv and "--input-format" in sys.argv and "--disable-slash-commands" in sys.argv:
    assert json.loads(sys.argv[sys.argv.index("--settings")+1])["disableAllHooks"] is True
    request = json.loads(sys.stdin.readline())
    if request.get("request", {}).get("subtype") == "initialize":
        offers = root / "installed-models"
        login = root / "test-login" / ".credentials.json"
        if login.is_file():
            auth = json.loads(login.read_text())
            auth["claudeAiOauth"]["accessToken"] = str(uuid.uuid4())
            login.write_text(json.dumps(auth))
        print(json.dumps({"type":"control_response","response":{"subtype":"success",
          "request_id":request["request_id"],"response":{"models":json.loads(offers.read_text()) if offers.exists() else []}}}))
        raise SystemExit(0)
    raise SystemExit(2)
if "--no-session-persistence" in sys.argv:
    prompt = sys.stdin.read()
    deep = "You just had to correct yourself here" in prompt
    with (root / ("research.jsonl" if deep else "checks.jsonl")).open("a") as lines:
        told = {name: os.environ.get(name, "") for name in (
            "CLARP_SESSION", "CLARP_HOST_ADDR", "CLARP_PROVIDER_TURN", "CLARP_RUST_MANAGED_TURN")}
        lines.write(json.dumps({"argv": sys.argv[1:], "prompt": prompt, "cwd": os.getcwd(),
                                "pid": os.getpid(), "told": told}) + "\n")
    if (root / "refuse-models").exists() and "--model" in sys.argv:
        selected = sys.argv[sys.argv.index("--model") + 1]
        if selected in json.loads((root / "refuse-models").read_text()):
            reason = f"There's an issue with the selected model ({selected}). It may not exist or you may not have access to it."
            print(json.dumps({"type":"system","subtype":"init"}))
            print(json.dumps({"type":"system","subtype":"status"}))
            print(json.dumps({"type":"assistant","error":"model_not_found","message":{
                "model":"<synthetic>", "content":[{"type":"text","text":reason}]}}))
            print(json.dumps({"type":"result","subtype":"success","is_error":True,"result":reason}))
            raise SystemExit(1)
    if deep:
        found = (root / "deeper").read_text() if (root / "deeper").exists() else ""
        print(json.dumps({"speak": bool(found), "message": found,
                          "private_note": "more to it" if found else "covered"}))
        raise SystemExit(0)
    if "<since>" in prompt:
        if (root / "mute").exists():
            raise SystemExit(1)
        speak = not (root / "moot").exists()
        said = json.loads((root / "said").read_text()) if speak and (root / "said").exists() else {}
        if "<findings>" in prompt:
            one = {"findings": [int(id) for id in re.findall(r'<finding id="(\d+)"', prompt)], "delivery": "now",
                   "message": "Circling back to earlier: ask first.", "language": "",
                   "note_for_agent": "The new form is in /srv/anew.",
                   "wake_agent": (root / "urgent").exists(), **said}
            print(json.dumps({"messages": said.get("messages", [one] if speak else []),
                              "private_note": "still open" if speak else "already settled"}))
            raise SystemExit(0)
        print(json.dumps({"speak": speak, "wake_agent": speak and (root / "urgent").exists(),
                          "private_note": "still open" if speak else "already settled",
                          "message": "Circling back to earlier: ask first." if speak else "",
                          "note_for_agent": "The new form is in /srv/anew." if speak else "", **said}))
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
        answer = {"speak": True, "message": "On second thought: ask for the statement first.",
                  "note_for_agent": "The form is in /srv/forms.",
                  "wake_agent": (root / "urgent").exists(), "private_note": "a new fact"}
        if "<reply_to_revise>" in prompt and (root / "revised").exists():
            answer.update(revised_message=(root / "revised").read_text(), edit_reason="counted again")
        if (root / "looks").exists():
            for at, (name, given) in enumerate([
                    ("WebSearch", {"query": "example form"}),
                    ("WebFetch", {"url": "https://example.com/form", "prompt": "When?"}),
                    ("Read", {"file_path": "/srv/example/notes.md"})]):
                print(json.dumps({"type": "assistant", "message": {"id": f"msg_{at}", "content": [
                    {"type": "tool_use", "id": f"toolu_{at}", "name": name, "input": given}]}}))
                print(json.dumps({"type": "user", "message": {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": f"toolu_{at}", "content": "what it gave back"}]}}))
            print(json.dumps({"type": "result", "is_error": False, "result": json.dumps(answer)}))
        else:
            print(json.dumps(answer))
    raise SystemExit(0)

incoming = json.loads(sys.stdin.readline())
with (root / "turns.jsonl").open("a") as lines:
    lines.write(json.dumps(sys.argv[1:]) + "\n")
with (root / "prompts.jsonl").open("a") as lines:
    lines.write(json.dumps(incoming) + "\n")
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
while (root / "busy").exists():
    time.sleep(0.1)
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

pub(crate) fn checks(place: &Place) -> Vec<Value> {
    kept(place, "checks.jsonl")
}

/// What the stand-in wrote into this file, but for a line it is still writing.
pub(crate) fn kept(place: &Place, name: &str) -> Vec<Value> {
    let kept = std::fs::read_to_string(place.root.join(name)).unwrap_or_default();
    let whole = kept.rfind('\n').map_or("", |end| &kept[..end]);
    let lines = whole.lines();
    lines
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
pub(crate) fn phone(host: &Host, session: &str) {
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
pub(crate) fn tap_pushes(relay: &StandInRelay) -> Vec<Value> {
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
pub(crate) fn taps(host: &Host, session: &str, track: &str) -> Vec<String> {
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
    // There is no cap on taps a day; an app that knows one reads the highest it can show.
    assert_eq!(settings["daily_budget"], 50);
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

    // Never quiet in this test, whatever the hour. An older app's cap is taken and ignored.
    let (status, changed) = host.ask(
        "PUT",
        "/proactive-settings",
        Some(&json!({"quiet_hours_start": 0, "quiet_hours_end": 0, "daily_budget": 1})),
    );
    assert_eq!(status, 200, "{changed}");
    assert_eq!(changed["second_thought_enabled"], false);
    assert_eq!(changed["daily_budget"], 50);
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

    // The next turn is checked too, and speaks: no number of taps is too many.
    host.send(&session, "One more?", "proactive-3");
    wait_for("the third turn", || {
        host.turns(&session)
            .iter()
            .filter(|row| row["text"] == "One file.")
            .count()
            == 3
    });
    wait_for("the check of the third turn", || checks(&place).len() == 2);
    wait_for("the second tap", || {
        host.get("/proactive-settings")["taps_today"] == 2
    });
    assert!(!place.root.join("data/proactive-held.json").exists());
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
        2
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
    assert_eq!(restarted.get("/proactive-settings")["quiet_hours_start"], 0);
}

/// A check goes on when the user writes on, beside the agent's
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
    put(
        json!({"second_thought_enabled": true, "quiet_hours_start": 0, "quiet_hours_end": 0,
               "audit_log": true}),
    );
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
    let dropped = kept("dropped: turned off");
    assert_eq!(dropped.len(), 1, "{dropped:?}");
    assert_eq!(dropped[0]["private_note"], "a new fact");
    assert_eq!(
        dropped[0]["message_preview"],
        "On second thought: ask for the statement first."
    );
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
if argv == ["login", "status"]:
    raise SystemExit(0)
prompt = sys.stdin.read()
schema = json.load(open(argv[argv.index("--output-schema") + 1]))
if "You just had to correct yourself here" in prompt:
    said = json.dumps({"speak": False, "message": "", "private_note": "covered"})
    print(json.dumps({"type": "item.completed", "item": {"type": "agent_message", "text": said}}))
    raise SystemExit(0)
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

    // A tool can be present without a working account. No proactive tool
    // is pinned yet, so the check should go to the signed-in one.
    std::fs::write(place.root.join("signed-out"), "").unwrap();
    let (status, _) = host.ask(
        "PUT",
        "/proactive-settings",
        Some(&json!({
            "second_thought_enabled": true, "quiet_hours_start": 0, "quiet_hours_end": 0
        })),
    );
    assert_eq!(status, 200);
    host.send(&session, "Check my draft.", "auto-tool");
    wait_for("a signed-in tool to complete the check", || {
        !taps(&host, &session, "second_thought").is_empty()
    });
    assert!(
        !place.root.join("checks.jsonl").exists(),
        "used the signed-out tool"
    );
    let selected = std::fs::read_to_string(place.root.join("codex-checks")).unwrap();
    assert!(selected.contains("Check my draft."), "{selected}");
    std::fs::remove_file(place.root.join("codex-checks")).unwrap();
    std::fs::remove_file(place.root.join("signed-out")).unwrap();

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
fn proactive_settings_in_the_admin_tool_round_trip_without_replacing_the_deep_backend() {
    let place = Place::new("proactive-admin");
    let at = super::agent_capabilities::scene(&place);
    let set = |fields: &str| {
        at.said(
            &place,
            &["pod-admin", "proactive", "settings", "--set", fields],
        )
    };
    set(r#"{"provider":"codex","model":"gpt-5.5","effort":"medium"}"#);
    let deep = at.host.get("/janitors/defaults")["deep"].clone();
    let answer = set(r#"{"provider":"agent"}"#);
    assert_eq!(answer["provider"], "agent");
    assert_eq!(answer["fallback_provider"], "codex");
    assert_eq!(answer["effort"], "medium");
    assert_eq!(at.host.get("/janitors/defaults")["deep"], deep);
    assert_eq!(
        at.said(&place, &["pod-admin", "proactive", "settings"]),
        answer
    );
    let bad = json!({"provider":"claude","effort":"invalid"});
    assert_eq!(at.host.ask("PUT", "/proactive-settings", Some(&bad)).0, 400);
    assert_eq!(at.host.get("/proactive-settings"), answer);
    assert_eq!(set(r#"{"provider":"codex","effort":""}"#)["effort"], "");
}

/// Both tools are installed. The agent uses Claude and the saved Deep
/// default uses Codex. Only the agent's selected tool should get the check.
fn agent_with_codex_default(place: &Place) -> (Host, String) {
    let claude = place.root.join("claude");
    program(&claude, CLAUDE);
    let codex = place.root.join("codex");
    program(
        &codex,
        r#"#!/bin/sh
if [ "$1" = login ] && [ "$2" = status ]; then exit 0; fi
if [ "$1" = exec ]; then touch "$(dirname "$0")/codex-launched"; fi
exit 1
"#,
    );
    // The CLI resolves aliases and withholds the model that needs an upgrade.
    std::fs::write(place.root.join("installed-models"),json!([
        {"value":"sonnet","resolvedModel":"claude-sonnet-5-6","supportedEffortLevels":["low","high"]},
        {"value":"fable","resolvedModel":"claude-fable-5-2","disabled":true},
        {"value":"opus","resolvedModel":"claude-opus-5-6","supportedEffortLevels":["high","max"]}
    ]).to_string()).unwrap();
    let login = place.root.join("test-login");
    std::fs::create_dir_all(&login).unwrap();
    let identity = login.join(".claude.json");
    let world = [
        ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
        ("CLARP_CODEX_PROGRAM", codex.to_str().unwrap()),
        ("CLARP_MODULES_DISABLE", "stories,intentions"),
        ("CLAUDE_CONFIG_DIR", login.to_str().unwrap()),
        ("CLAUDE_CONFIG_FILE", identity.to_str().unwrap()),
    ];
    let host = place.start_in("proactive-agent-owner", &[], &world);
    let made = host.post(
        "/agents",
        json!({"name":"Reader","backend":"claude",
        "model":"claude-sonnet-5-6","effort":"low"}),
    );
    let session = made["session"].as_str().unwrap();
    let explicit = json!({"provider":"codex","model":"gpt-5.5"});
    assert_eq!(
        host.ask("PUT", "/proactive-settings", Some(&explicit)).0,
        200
    );
    let settings = json!({"second_thought_enabled":true, "audit_log":true,
        "quiet_hours_start":0, "quiet_hours_end":0, "provider":"agent", "effort":"medium"});
    let (status, answer) = host.ask("PUT", "/proactive-settings", Some(&settings));
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["provider"], "agent");
    assert_eq!(answer["effort"], "medium");
    assert_eq!(host.get("/proactive-settings"), answer);
    assert_eq!(answer["fallback_provider"], "codex");
    (host, session.to_owned())
}

#[test]
fn an_unavailable_agent_tool_does_not_redirect_a_check_to_deep() {
    let place = Place::new("proactive-agent-signed-out");
    std::fs::write(place.root.join("signed-out"), "").unwrap();
    let (host, session) = agent_with_codex_default(&place);
    host.send(&session, "Check this reply.", "agent-signed-out");
    let entries = || host.get("/proactive-audit")["entries"].clone();
    wait_for("the agent's failed check", || entries()[0].is_object());
    let entry = &entries()[0];
    assert_eq!(entry["provider"], "claude", "{entry}");
    assert_eq!(entry["outcome"], "error: tool unavailable", "{entry}");
    assert!(
        entry["private_note"]
            .as_str()
            .unwrap()
            .contains("needs sign-in")
    );
    assert!(!place.root.join("checks.jsonl").exists());
    assert!(!place.root.join("codex-launched").exists());
}

#[test]
fn strongest_account_model_and_effort_reach_both_launches_and_their_audit_entries() {
    let place = Place::new("proactive-agent-model");
    // Both menu requests refresh the same account while the Host is
    // discovering offers. Neither should fall back to the chat model.
    let login = place.root.join("test-login");
    std::fs::create_dir(&login).unwrap();
    let credentials = login.join(".credentials.json");
    std::fs::write(
        &credentials,
        r#"{"claudeAiOauth":{"accessToken":"before","subscriptionType":"plus"}}"#,
    )
    .unwrap();
    let identity = login.join(".claude.json");
    std::fs::write(
        &identity,
        r#"{"oauthAccount":{"accountUuid":"one","organizationUuid":"org"}}"#,
    )
    .unwrap();
    let (host, session) = agent_with_codex_default(&place);
    host.send(&session, "What is here?", "proactive-agent-1");
    let entries = || host.get("/proactive-audit")["entries"].clone();
    wait_for("both proactive checks", || {
        entries().as_array().unwrap().len() == 2
    });
    assert!(!place.root.join("codex-launched").exists());
    assert!(
        !std::fs::read_to_string(&credentials)
            .unwrap()
            .contains("before")
    );
    for (track, file) in [
        ("second_thought", "checks.jsonl"),
        ("deep_research", "research.jsonl"),
    ] {
        let entries = entries();
        let entry = entries
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["track"] == track)
            .unwrap();
        assert_eq!(entry["provider"], "claude");
        assert_eq!(entry["model"], "claude-opus-5-6");
        assert_eq!(entry["effort"], "max");
        let launches = kept(&place, file);
        let args = words(&launches[0]["argv"]);
        assert!(
            args.windows(2).any(|a| a == ["--model", "claude-opus-5-6"]),
            "{args:?}"
        );
        assert!(
            args.windows(2).any(|a| a == ["--effort", "max"]),
            "{args:?}"
        );
    }
}

fn deep_codex(place: &Place) -> PathBuf {
    let codex = place.root.join("codex");
    program(
        &codex,
        r##"#!/usr/bin/env python3
import json, pathlib, sys
if sys.argv[1:] == ["login","status"]:
    raise SystemExit(0)
if sys.argv[1:3] == ["debug","models"]:
    print(json.dumps({"models":[{"visibility":"list","slug":"test-deep",
        "supported_reasoning_levels":[{"effort":"high"}, {"effort":"ultra"}]}]}))
    raise SystemExit(0)
if sys.argv[1:2] != ["exec"]:
    raise SystemExit(1)
prompt = sys.stdin.read()
with (pathlib.Path(__file__).resolve().parent / "shared.jsonl").open("a") as out:
    print(json.dumps(sys.argv[1:]),file=out)
deep = "You just had to correct yourself here" in prompt
said = {"speak":not deep,"message":"Check the statement." if not deep else "", "private_note":"verified"}
print(json.dumps({"type":"item.completed","item":{"type":"agent_message","text":json.dumps(said)}}))
"##,
    );
    codex
}

#[test]
fn agent_mode_uses_the_highest_effort_on_an_unsupported_agents_deep_fallback() {
    let place = Place::new("proactive-deep-effort");
    let codex = deep_codex(&place);
    let host = place.start_in(
        "proactive-fallback-owner",
        &[],
        &[
            ("CLARP_CODEX_PROGRAM", codex.to_str().unwrap()),
            ("CLARP_MODULES_DISABLE", "stories,intentions"),
        ],
    );
    // The scripted chat backend cannot run a proactive check.
    let session = host.new_agent("Reader");
    for settings in [
        json!({"provider":"codex","model":"test-deep","effort":"medium"}),
        json!({"provider":"agent","second_thought_enabled":true,"audit_log":true,
            "quiet_hours_start":0,"quiet_hours_end":0}),
    ] {
        assert_eq!(
            host.ask("PUT", "/proactive-settings", Some(&settings)).0,
            200
        );
    }
    host.send(&session, "Check this reply.", "fallback-effort");
    let entries = || host.get("/proactive-audit")["entries"].clone();
    wait_for("both checks on the fallback tool", || {
        entries().as_array().unwrap().len() == 2
    });
    let launches = kept(&place, "shared.jsonl");
    assert_eq!(launches.len(), 2);
    for launch in &launches {
        let args = words(launch);
        assert!(
            args.contains(&r#"model_reasoning_effort="high""#),
            "{args:?}"
        );
    }
    for entry in entries().as_array().unwrap() {
        assert_eq!(entry["provider"], "codex");
        assert_eq!(entry["model"], "test-deep");
        assert_eq!(entry["effort"], "high");
        let reason = entry["fallback"].as_str().unwrap();
        assert!(
            reason.contains("scripted") && reason.contains("codex (test-deep)"),
            "{reason}"
        );
    }
    assert_eq!(host.get("/proactive-settings")["effort"], "medium");
}

#[test]
fn claude_model_rejection_tries_the_next_offer_then_reports_the_deep_fallback() {
    let place = Place::new("proactive-model-rejected");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE);
    let codex = deep_codex(&place);
    std::fs::write(place.root.join("installed-models"),json!([
        {"value":"sonnet","resolvedModel":"claude-sonnet-5-6","supportedEffortLevels":["low","high"]},
        {"value":"opus","resolvedModel":"claude-opus-5-6","supportedEffortLevels":["max"]},
        {"value":"fable","resolvedModel":"claude-fable-5-2","supportedEffortLevels":["high"]}
    ]).to_string()).unwrap();
    std::fs::write(
        place.root.join("refuse-models"),
        r#"["claude-fable-5-2","claude-opus-5-6"]"#,
    )
    .unwrap();
    let host = place.start_in(
        "proactive-rejection-owner",
        &[],
        &[
            ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
            ("CLARP_CODEX_PROGRAM", codex.to_str().unwrap()),
            ("CLARP_MODULES_DISABLE", "stories,intentions"),
        ],
    );
    let made = host.post(
        "/agents",
        json!({"name":"Reader","backend":"claude","model":"claude-sonnet-5-6"}),
    );
    let session = made["session"].as_str().unwrap();
    for settings in [
        json!({"provider":"codex","model":"test-deep"}),
        json!({"provider":"agent","second_thought_enabled":true,"audit_log":true,
            "quiet_hours_start":0,"quiet_hours_end":0}),
    ] {
        assert_eq!(
            host.ask("PUT", "/proactive-settings", Some(&settings)).0,
            200
        );
    }
    host.send(session, "What is here?", "refused-1");
    let entries = || host.get("/proactive-audit")["entries"].clone();
    wait_for("both checks after two model rejections", || {
        entries().as_array().unwrap().len() == 2
    });
    for name in ["checks.jsonl", "research.jsonl"] {
        let attempts = kept(&place, name);
        assert_eq!(attempts.len(), 2);
        for (attempt, model) in attempts.iter().zip(["claude-fable-5-2", "claude-opus-5-6"]) {
            assert!(
                words(&attempt["argv"])
                    .windows(2)
                    .any(|args| args == ["--model", model])
            );
        }
    }
    assert_eq!(kept(&place, "shared.jsonl").len(), 2);
    for entry in entries().as_array().unwrap() {
        assert_eq!(entry["provider"], "codex");
        assert_eq!(entry["model"], "test-deep");
        assert_eq!(entry["effort"], "high");
        let reason = entry["fallback"].as_str().unwrap();
        assert!(
            reason.contains("could not run")
                && reason.contains("shared Deep")
                && reason.contains("test-deep"),
            "{reason}"
        );
    }
    assert!(
        host.turns(session)
            .iter()
            .any(|row| row["proactive"] == "second_thought"
                && row["text"].as_str().unwrap().contains("shared Deep"))
    );
}
