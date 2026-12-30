use super::*;

const CLAUDE: &str = r#"#!/usr/bin/env python3
import json
import pathlib
import sys
import time

if "--version" in sys.argv:
    print("2.1.320 (Claude Code)")
    raise SystemExit(0)

root = pathlib.Path(__file__).resolve().parent
incoming = json.loads(sys.stdin.readline())
prompt = "\n\n".join(block["text"] for block in incoming["message"]["content"]
                  if block.get("type") == "text")
with (root / "prompts.jsonl").open("a") as lines:
    lines.write(json.dumps(prompt) + "\n")

def send(kind, **fields):
    print(json.dumps({"type": kind, "session_id": "view-fixture", **fields}), flush=True)

send("system", subtype="init")
send("assistant", message={"id": "msg_work", "role": "assistant", "content": [
    {"type": "text", "text": "I am reading."},
    {"type": "tool_use", "id": "toolu_view", "name": "Bash", "input": {"command": "ls"}}
]})
send("user", message={"role": "user", "content": [
    {"type": "tool_result", "tool_use_id": "toolu_view", "content": "a.txt"}
]})
send("assistant", message={"id": "msg_final", "role": "assistant", "content": [
    {"type": "text", "text": "One file."}
]})
for _ in range(500):
    if (root / "finish").exists():
        break
    time.sleep(0.02)
send("result", subtype="success", is_error=False, result="One file.")
"#;

#[test]
fn chat_views_keep_the_settled_reply_and_remember_how_the_user_reads() {
    let place = Place::new("chat-view");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE);
    let world = [("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap())];
    let start = || place.start_in("", &[], &world);
    let host = start();
    let made = host.post("/agents", json!({"name": "Reader", "backend": "claude"}));
    let session = made["session"].as_str().unwrap();
    let view = |host: &Host| {
        host.get("/agents/snapshot")["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["session"] == session)
            .unwrap()["chat_view"]
            .clone()
    };
    assert_eq!(view(&host), "session");
    let set = json!({"session": session, "chat_view": "Conversation"});
    for header in ["X-Clarp-Turn", "X-Clarp-Peer"] {
        let allowed = fetch(
            &host,
            "",
            "POST",
            "/agent-chat-view",
            &[(header, "named"), ("Content-Type", "application/json")],
            json!({"session": session, "chat_view": "session"})
                .to_string()
                .as_bytes(),
        );
        assert_eq!(allowed.status, 200);
    }
    let events = host.listen();
    assert_eq!(
        host.post("/agent-chat-view", set),
        json!({"ok": true, "session": session, "chat_view": "conversation"})
    );
    assert_eq!(view(&host), "conversation");
    wait_for("the view change on the roster", || {
        events.lock().unwrap().iter().any(|event| {
            event["type"] == "agent-roster"
                && event["kind"] == "chat_view"
                && event["session"] == session
                && event["chat_view"] == "conversation"
        })
    });

    let path = format!("/log?session={session}");
    host.send(session, "What is here?", "chat-view");
    wait_for("assistant work while the turn is open", || {
        host.turns(session)
            .iter()
            .any(|row| row["text"] == "One file.")
    });
    let running = host.get(&path);
    let shown = running["turns"].as_array().unwrap();
    assert!(
        shown
            .iter()
            .any(|row| row["text"] == "One file." && row["view"] == "session")
    );
    let rev = running["latest_revision"].as_u64().unwrap();
    std::fs::write(place.root.join("finish"), []).unwrap();
    wait_for("the finished chat turn", || host.state(session) == "done");

    let session_log = host.get(&format!("{path}&view=session"));
    let rows = session_log["turns"].as_array().unwrap();
    let omitted = rows.iter().filter(|row| row["view"] == "session").count();
    assert!(omitted > 0);
    let chat = host.get(&format!("{path}&view=conversation&limit=2"));
    assert_eq!(chat["view"], "conversation");
    let rows = chat["turns"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|row| row["view"] == "conversation" && row["audience"] == "user")
    );
    assert_eq!(rows[0]["text"], "What is here?");
    assert_eq!(rows[1]["text"], "One file.");
    assert_eq!(rows[1]["session_rows"], omitted);
    let delta = host.get(&format!("{path}&view=conversation&after_revision={rev}"));
    assert!(delta["turns"].as_array().unwrap().iter().any(|row| {
        row["id"] == rows[1]["id"]
            && row["view"] == "conversation"
            && row["session_rows"] == omitted
    }));
    let prompts = std::fs::read_to_string(place.root.join("prompts.jsonl")).unwrap();
    let prompt: String = serde_json::from_str(prompts.lines().next().unwrap()).unwrap();
    assert!(prompt.contains("Your final reply reaches them"));
    assert!(prompt.contains(&format!("pod-admin tell-user --from {session}")));
    // The user talks with it: it is told to hand off what takes long.
    assert!(prompt.contains("Keep yourself free to answer"));
    host.kill();
    let restarted = start();
    assert_eq!(view(&restarted), "conversation");
}

#[test]
fn the_owner_controls_the_optional_text_acknowledgment() {
    let place = Place::new("text-ack-settings");
    let token = "text-ack-administrator";
    let host = place.start_with_token(token);
    let path = "/text-turn-ack/settings";
    let (full, _) = pair(&host, "Full", "full");
    let (limited, _) = pair(&host, "Limited", "limited");
    let tools = clarp_host::tool_token(token);
    assert_eq!(
        host.get("/server-info")["contract"]["features"]["text_turn_ack"],
        214
    );
    assert_eq!(
        host.ask_as(&full, "GET", path, None),
        (200, json!({"enabled": false}))
    );
    let on = json!({"enabled": true});
    let off = json!({"enabled": false});
    assert_eq!(host.ask_as(&limited, "GET", path, None).0, 403);
    assert_eq!(host.ask_as(&limited, "POST", path, Some(&on)).0, 403);
    assert_eq!(host.ask_as(&tools, "GET", path, None).0, 200);
    assert_eq!(host.ask_as(&tools, "POST", path, Some(&on)).0, 200);
    assert_eq!(
        host.ask_as(&full, "POST", path, Some(&json!({"enabled": "true"})))
            .0,
        400
    );
    assert_eq!(host.get(path), on);
    host.kill();
    let host = place.start_with_token(token);
    assert_eq!(host.get(path), on);
    assert_eq!(
        host.ask_as(&full, "POST", path, Some(&off)),
        (200, off.clone())
    );
    host.kill();
    let host = place.start_with_token(token);
    assert_eq!(host.get(path), off);
}

#[test]
fn only_new_user_text_turns_get_the_enabled_instruction() {
    let place = Place::new("text-ack-prompt");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE);
    std::fs::write(place.root.join("finish"), []).unwrap();
    let voice = cartesia_stand_in(vec![23; 2000]);
    let owners = place.root.join("synthetic-voice.toml");
    std::fs::write(
        &owners,
        "[tts]\nprovider='cartesia'\nfallback='none'\n[cartesia]\napi_key='fixture'\nmodel='sonic-3'\n",
    )
    .unwrap();
    let host = place.start_in(
        "",
        &["--speech-keys", owners.to_str().unwrap()],
        &[
            ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
            ("CLARP_CARTESIA_ENDPOINT", voice.address.as_str()),
        ],
    );
    let made = host.post(
        "/agents",
        json!({"name": "Reader", "backend": "claude",
            "voice_id": json!({"cartesia": "fixture-ack-voice"}).to_string()}),
    );
    let session = made["session"].as_str().unwrap();
    let prompts = place.root.join("prompts.jsonl");
    let marker =
        format!("Otherwise, before any other tool, use `pod-admin tell-user --from {session}");
    // Default is opt-in (false): a plain text turn before any toggle gets 0 text_turn_ack reminders.
    assert_eq!(
        host.get("/text-turn-ack/settings"),
        json!({"enabled": false})
    );
    let cases = [
        (
            None,
            "Default off text",
            json!({"input_kind": "text"}),
            false,
            false,
        ),
        (
            Some(false),
            "Off text",
            json!({"input_kind": "text"}),
            false,
            false,
        ),
        (
            Some(true),
            "On text",
            json!({"input_kind": "text", "synthesize_audio": false}),
            true,
            false,
        ),
        (
            Some(true),
            "Typed with spoken reply",
            json!({
                "input_kind": "text", "synthesize_audio": true, "hands_free": false,
                "unheard_audio_sessions": [], "force_session": false,
                "orchestrator_fallback": false, "queue_if_busy": false
            }),
            true,
            true,
        ),
        (
            Some(true),
            "Legacy send with text reply",
            json!({}),
            false,
            false,
        ),
        (
            Some(true),
            "Legacy send with spoken reply",
            json!({"synthesize_audio": true}),
            false,
            true,
        ),
        (
            Some(true),
            "Voice with text reply",
            json!({"input_kind": "voice", "synthesize_audio": false}),
            false,
            false,
        ),
        (
            Some(true),
            "Voice marked as text",
            json!({"input_kind": "text", "transcription_id": "voice"}),
            false,
            false,
        ),
        (
            Some(true),
            "Scheduled words",
            json!({"input_kind": "text", "origin": "schedule"}),
            false,
            false,
        ),
        (
            Some(false),
            "Off again",
            json!({"input_kind": "text"}),
            false,
            false,
        ),
    ];
    for (index, (enabled, text, extra, acknowledgment, spoken)) in cases.into_iter().enumerate() {
        if let Some(enabled) = enabled {
            host.post("/text-turn-ack/settings", json!({"enabled": enabled}));
        }
        let mut body =
            json!({"session": session, "text": text, "client_msg_id": format!("ack-{index}")});
        let body = body.as_object_mut().unwrap();
        body.extend(extra.as_object().unwrap().clone());
        host.post("/send", json!(body));
        wait_for("the test backend to finish its turn", || {
            std::fs::read_to_string(&prompts).is_ok_and(|lines| lines.lines().count() == index + 1)
                && host.state(session) == "done"
        });
        let lines = std::fs::read_to_string(&prompts).unwrap();
        let prompt: String = serde_json::from_str(lines.lines().nth(index).unwrap()).unwrap();
        assert!(prompt.contains(text));
        assert_eq!(
            prompt.matches(marker.as_str()).count(),
            usize::from(acknowledgment),
            "{prompt}"
        );
        assert_eq!(
            prompt.contains("wrapped in <speak>...</speak> tags"),
            spoken,
            "{prompt}"
        );
        assert_eq!(
            prompt.contains("Your VERY FIRST output"),
            spoken && !acknowledgment,
            "{prompt}"
        );
        assert!(host.turns(session).iter().any(|row| row["text"] == text));
    }
}

#[test]
fn casual_view_persists_and_projects_without_tell_user_reminder() {
    let place = Place::new("chat-view-casual");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE);
    std::fs::write(place.root.join("finish"), []).unwrap();
    let world = [("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap())];
    let start = || place.start_in("", &[], &world);
    let host = start();
    let made = host.post("/agents", json!({"name": "Shop", "backend": "claude"}));
    let session = made["session"].as_str().unwrap();

    assert_eq!(
        host.post(
            "/agent-chat-view",
            json!({"session": session, "chat_view": "casual"})
        ),
        json!({"ok": true, "session": session, "chat_view": "casual"})
    );
    let snapshot_view = host.get("/agents/snapshot")["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["session"] == session)
        .unwrap()["chat_view"]
        .clone();
    assert_eq!(snapshot_view, "casual");

    host.send(session, "Check the repo.", "casual-view");
    wait_for("casual turn completion", || host.state(session) == "done");

    let casual_log = host.get(&format!("/log?session={session}&view=casual&limit=10"));
    assert_eq!(casual_log["view"], "casual");
    let rows = casual_log["turns"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| row["view"] == "casual"));
    assert_eq!(rows[0]["text"], "Check the repo.");
    assert_eq!(rows[1]["text"], "One file.");

    let prompts = std::fs::read_to_string(place.root.join("prompts.jsonl")).unwrap();
    let prompt: String = serde_json::from_str(prompts.lines().next().unwrap()).unwrap();
    assert!(!prompt.contains("pod-admin tell-user"));

    host.kill();
    let restarted = start();
    let persisted = restarted.get("/agents/snapshot")["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["session"] == session)
        .unwrap()["chat_view"]
        .clone();
    assert_eq!(persisted, "casual");
}

const CASUAL_CODEX: &str = r#"#!/usr/bin/env python3
import json
import pathlib
import signal
import sys
import time

root = pathlib.Path(__file__).resolve().parent
if "exec" not in sys.argv:
    sys.exit(0)

prompt = sys.stdin.read()

def say(value):
    print(json.dumps(value), flush=True)

# The front desk: a copy of the session that may only read.
if "read-only" in sys.argv:
    payload = json.JSONDecoder().raw_decode(prompt[prompt.index('{"incoming"'):])[0]
    incoming = payload["incoming"]
    event_kind = incoming["event"]
    msg_id = incoming.get("client_msg_id", "")
    refused = payload.get("not_carried_out", [])
    now = payload["snapshot"]["worker"]["takes_words_now"]
    with (root / "director_calls.jsonl").open("a") as log:
        log.write(json.dumps({"event": event_kind, "msg_id": msg_id, "takes_words_now": now, "refused": refused}) + "\n")

    def choose(act, text, when=None):
        return {"means": "", "do": act, "when": when, "take_back": [], "say": text}

    if event_kind == "progress_check":
        action = {"do": "tell", "look_again_in_secs": 600,
                  "say": "Replay finished; inspecting the four checkout failures now."}
    elif "err-1" in msg_id:
        sys.exit(1)
    elif "slow-" in msg_id:
        with (root / "director_order.jsonl").open("a") as log:
            log.write(json.dumps({"phase": "start", "msg_id": msg_id}) + "\n")
        time.sleep(0.7)
        with (root / "director_order.jsonl").open("a") as log:
            log.write(json.dumps({"phase": "end", "msg_id": msg_id}) + "\n")
        action = choose("reply", f"Async answer for {msg_id}")
    elif "steer-2" in msg_id:
        action = choose("hand_over", "On it.", "after_the_turn" if refused else "now")
    elif "paper-2" in msg_id:
        action = choose("reply", "Printer needs paper before printing.")
    elif "pivot-1" in msg_id:
        action = choose("stop", "Stopped the Redis work and switching to SQLite.")
    else:
        action = choose("reply", "The printer is on the second floor.")
    say({"type": "thread.started", "thread_id": "00000000-0000-7000-8000-00000000c0de"})
    say({"type": "turn.started"})
    say({"type": "item.completed", "item": {"id": "item_0", "type": "agent_message", "text": json.dumps(action)}})
    say({"type": "turn.completed", "usage": {"input_tokens": 1, "cached_input_tokens": 0, "output_tokens": 1, "reasoning_output_tokens": 0}})
    sys.exit(0)

# Main worker turn (non-steerable codex exec).
def on_term(*_):
    (root / "worker.killed").write_text("killed")
    sys.exit(0)

signal.signal(signal.SIGTERM, on_term)
say({"type": "thread.started", "thread_id": "00000000-0000-7000-8000-000000000513"})
say({"type": "turn.started"})
# Only what is asked now holds this turn, not what it is told of the chat before.
prompt = prompt.rsplit("--- End Clarp team context ---", 1)[-1]
if "HOLD-MIGRATION" in prompt or "HOLD-PROGRESS" in prompt:
    (root / "worker.started").write_text("started")
    if "HOLD-PROGRESS" in prompt:
        say({"type": "item.started", "item": {"id": "cmd_1", "type": "command_execution", "command": "python3 replay.py", "status": "in_progress"}})
        say({"type": "item.completed", "item": {"id": "cmd_1", "type": "command_execution", "command": "python3 replay.py", "aggregated_output": "4 failures found", "exit_code": 1, "status": "completed"}})
    for _ in range(1000):
        if (root / "finish").exists():
            break
        time.sleep(0.02)
say({"type": "item.completed", "item": {"id": "item_0", "type": "agent_message", "text": "Migration complete."}})
say({"type": "turn.completed", "usage": {"input_tokens": 1, "cached_input_tokens": 0, "output_tokens": 1, "reasoning_output_tokens": 0}})
"#;

#[test]
fn casual_busy_non_steerable_never_kills_worker_on_director_error_or_steer() {
    let place = Place::new("casual-s13-no-takeover");
    let codex = place.root.join("codex");
    program(&codex, CASUAL_CODEX);
    let host = place.start_in("", &[], &[("CLARP_CODEX_PROGRAM", codex.to_str().unwrap())]);
    let made = host.post("/agents", json!({"name": "Shop", "backend": "codex"}));
    let session = made["session"].as_str().unwrap().to_string();
    assert_eq!(
        host.post(
            "/agent-chat-view",
            json!({"session": session, "chat_view": "casual"})
        )["ok"],
        true
    );
    let heard = host.listen();
    wait_for("event stream ready", || {
        heard
            .lock()
            .unwrap()
            .iter()
            .any(|event| event["type"] == "agent-roster")
    });

    host.send(&session, "HOLD-MIGRATION run replay", "mig-1");
    wait_for("migration worker started", || {
        place.root.join("worker.started").exists()
            && matches!(host.state(&session).as_str(), "thinking" | "tool")
    });
    assert_eq!(
        host.get(&format!("/turn-queue?session={session}"))["steerable"],
        false
    );

    // 1) The front desk fails: the message waits for the worker, which is never taken over.
    let err_receipt = host.post(
        "/send",
        json!({
            "session": session,
            "text": "is the printer working?",
            "client_msg_id": "err-1",
            "while_busy": "steer"
        }),
    );
    assert_eq!(err_receipt["ok"], true);
    assert!(err_receipt.get("fallback").is_none());
    assert_ne!(err_receipt["while_busy"], "take_over");

    wait_for("director fallback decision trace", || {
        heard.lock().unwrap().iter().any(|event| {
            event["type"] == "casual-director-decision"
                && event["client_msg_id"] == "err-1"
                && event["decision"] == "fallback_wait_then_switch"
                && event["worker_steerable"] == false
        })
    });
    assert!(
        !place.root.join("worker.killed").exists(),
        "live non-steerable worker must NEVER be killed when Director errors"
    );

    // 2) It wants the running turn to read a message that it cannot: it is told so, and chooses again.
    let steer_receipt = host.post(
        "/send",
        json!({
            "session": session,
            "text": "also check the logs after",
            "client_msg_id": "steer-2",
            "while_busy": "steer"
        }),
    );
    assert_eq!(steer_receipt["ok"], true);
    assert!(steer_receipt.get("fallback").is_none());

    wait_for("the second choice", || {
        heard.lock().unwrap().iter().any(|event| {
            event["type"] == "casual-director-decision"
                && event["client_msg_id"] == "steer-2"
                && event["decision"] == "steer_or_pivot"
                && event["mode"] == "wait_then_switch"
                && event["worker_steerable"] == false
        })
    });
    assert!(
        !place.root.join("worker.killed").exists(),
        "live non-steerable worker must NEVER be killed when Director asks to steer"
    );
    assert!(matches!(host.state(&session).as_str(), "thinking" | "tool"));

    let calls: Vec<Value> = std::fs::read_to_string(place.root.join("director_calls.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(calls.iter().all(|c| c["takes_words_now"] == false));
    let steer: Vec<&Value> = calls
        .iter()
        .filter(|c| c["msg_id"] == "u-steer-2")
        .collect();
    assert_eq!(steer.len(), 2, "{calls:?}");
    assert!(
        steer[1]["refused"][0]
            .as_str()
            .unwrap()
            .contains("reads no more messages")
    );

    std::fs::write(place.root.join("finish"), []).unwrap();
    wait_for("worker finishes cleanly", || host.state(&session) == "done");
    assert!(!place.root.join("worker.killed").exists());

    // A handover NEVER emits duplicate visible User bubbles in `/log?view=casual`.
    let casual_rows = host.get(&format!("/log?session={session}&view=casual&limit=50"))["turns"]
        .as_array()
        .cloned()
        .unwrap();
    assert!(
        !casual_rows.iter().any(|r| {
            r["id"]
                .as_str()
                .is_some_and(|id| id.starts_with("director-work-"))
        }),
        "handovers must NEVER appear as visible user rows in /log?view=casual: {casual_rows:?}"
    );
}

#[test]
fn casual_busy_replies_admit_the_user_and_carry_their_trace() {
    let place = Place::new("casual-assistant-trace");
    let codex = place.root.join("codex");
    program(&codex, CASUAL_CODEX);
    let host = place.start_in("", &[], &[("CLARP_CODEX_PROGRAM", codex.to_str().unwrap())]);
    let made = host.post("/agents", json!({"name": "Shop", "backend": "codex"}));
    let session = made["session"].as_str().unwrap().to_string();
    assert_eq!(
        host.post(
            "/agent-chat-view",
            json!({"session": session, "chat_view": "casual"})
        )["ok"],
        true
    );

    host.send(&session, "HOLD-MIGRATION run replay", "mig-2");
    wait_for("migration worker started", || {
        place.root.join("worker.started").exists()
            && matches!(host.state(&session).as_str(), "thinking" | "tool")
    });

    let r1 = host.send(&session, "where is the printer?", "reply-1");
    let trace_1 = r1["trace_id"].as_str().unwrap().to_string();
    assert!(!trace_1.is_empty());
    wait_for("the first casual reply", || {
        let rows = host.get(&format!("/log?session={session}&view=casual&limit=20"));
        rows.to_string().contains("director-u-reply-1")
    });

    let r2 = host.send(&session, "is the printer jammed?", "paper-2");
    let trace_2 = r2["trace_id"].as_str().unwrap().to_string();
    assert!(!trace_2.is_empty());

    wait_for("both casual assistant replies written", || {
        let rows = host.get(&format!("/log?session={session}&view=casual&limit=20"))["turns"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        rows.iter().any(|r| r["id"] == "director-u-reply-1")
            && rows.iter().any(|r| r["id"] == "director-u-paper-2")
    });

    let rows = host.get(&format!("/log?session={session}&view=casual&limit=20"))["turns"]
        .as_array()
        .cloned()
        .unwrap();

    let user_1 = rows.iter().find(|r| r["id"] == "u-reply-1").unwrap();
    assert_eq!(user_1["role"], "user");
    assert_eq!(user_1["text"], "where is the printer?");
    assert_eq!(user_1["trace_id"], trace_1);

    let reply_1 = rows
        .iter()
        .find(|r| r["id"] == "director-u-reply-1")
        .unwrap();
    assert_eq!(reply_1["role"], "assistant");
    assert!(
        reply_1["kind"].is_null(),
        "casual reply must be a canonical assistant Reply, not a Note: {reply_1:?}"
    );
    assert_eq!(
        reply_1["origin"], "user",
        "casual reply must carry user origin, not note/system: {reply_1:?}"
    );
    assert_eq!(reply_1["phase"], "final");
    assert_eq!(reply_1["trace_id"], trace_1);
    assert_eq!(reply_1["text"], "The printer is on the second floor.");

    let user_2 = rows.iter().find(|r| r["id"] == "u-paper-2").unwrap();
    assert_eq!(user_2["role"], "user");
    assert_eq!(user_2["text"], "is the printer jammed?");
    assert_eq!(user_2["trace_id"], trace_2);

    let reply_2 = rows
        .iter()
        .find(|r| r["id"] == "director-u-paper-2")
        .unwrap();
    assert_eq!(reply_2["role"], "assistant");
    assert!(reply_2["kind"].is_null());
    assert_eq!(reply_2["origin"], "user");
    assert_eq!(reply_2["phase"], "final");
    assert_eq!(reply_2["trace_id"], trace_2);
    assert_eq!(reply_2["text"], "Printer needs paper before printing.");

    // Standard `/log` transcript view must ALSO preserve both canonical assistant rows.
    let standard_rows = host.get(&format!("/log?session={session}&limit=20"))["turns"]
        .as_array()
        .cloned()
        .unwrap();
    assert!(standard_rows.iter().any(|r| r["id"] == "director-u-reply-1"
        && r["role"] == "assistant"
        && r["kind"].is_null()
        && r["phase"] == "final"));
    assert!(standard_rows.iter().any(|r| r["id"] == "director-u-paper-2"
        && r["role"] == "assistant"
        && r["kind"].is_null()
        && r["phase"] == "final"));

    assert!(!place.root.join("worker.killed").exists());
    std::fs::write(place.root.join("finish"), []).unwrap();
    wait_for("worker finishes cleanly", || host.state(&session) == "done");
}

#[test]
fn casual_busy_send_returns_promptly_and_a_burst_is_judged_as_one() {
    let place = Place::new("casual-async-send");
    let codex = place.root.join("codex");
    program(&codex, CASUAL_CODEX);
    let host = place.start_in("", &[], &[("CLARP_CODEX_PROGRAM", codex.to_str().unwrap())]);
    let made = host.post("/agents", json!({"name": "Shop", "backend": "codex"}));
    let session = made["session"].as_str().unwrap().to_string();
    assert_eq!(
        host.post(
            "/agent-chat-view",
            json!({"session": session, "chat_view": "casual"})
        )["ok"],
        true
    );

    host.send(&session, "HOLD-MIGRATION run replay", "mig-3");
    wait_for("migration worker started", || {
        place.root.join("worker.started").exists()
            && matches!(host.state(&session).as_str(), "thinking" | "tool")
    });

    let burst_start = std::time::Instant::now();
    // Each mocked slow Director call sleeps 700ms; `/send` must return in <500ms, and the second
    // message must not wait for the judgement of the first, which is given up for one of both.
    let t1 = std::time::Instant::now();
    let s1 = host.send(&session, "first slow question", "slow-1");
    let d1 = t1.elapsed();
    assert_eq!(s1["ok"], true);
    assert!(
        d1 < std::time::Duration::from_millis(500),
        "busy /send blocked for {}ms (expected <500ms)",
        d1.as_millis()
    );

    let t2 = std::time::Instant::now();
    let s2 = host.send(&session, "second slow question", "slow-2");
    let d2 = t2.elapsed();
    assert_eq!(s2["ok"], true);
    assert!(
        d2 < std::time::Duration::from_millis(500),
        "second busy /send blocked for {}ms (expected <500ms)",
        d2.as_millis()
    );

    let chat = || {
        host.get(&format!("/log?session={session}&view=casual&limit=20"))
            .to_string()
    };
    wait_for("the slow director reply", || {
        chat().contains("director-u-slow-2")
    });
    let burst_elapsed = burst_start.elapsed();
    assert!(
        burst_elapsed < std::time::Duration::from_millis(1350),
        "the second message waited for the first ({}ms)",
        burst_elapsed.as_millis()
    );
    assert!(!chat().contains("director-u-slow-1"), "one answer to both");

    let order: Vec<Value> = std::fs::read_to_string(place.root.join("director_order.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let ended = order.iter().filter(|row| row["phase"] == "end");
    let ended: Vec<&Value> = ended.map(|row| &row["msg_id"]).collect();
    assert_eq!(ended, ["u-slow-2"]);

    std::fs::write(place.root.join("finish"), []).unwrap();
    wait_for("worker finishes cleanly", || host.state(&session) == "done");
}

#[test]
fn casual_busy_progress_heartbeat_emits_interim_milestone_update() {
    let place = Place::new("casual-progress-heartbeat");
    let codex = place.root.join("codex");
    program(&codex, CASUAL_CODEX);
    let host = place.start_in(
        "",
        &[],
        &[
            ("CLARP_CODEX_PROGRAM", codex.to_str().unwrap()),
            ("CLARP_CASUAL_PROGRESS_INTERVAL_MS", "150"),
        ],
    );
    let made = host.post("/agents", json!({"name": "Shop", "backend": "codex"}));
    let session = made["session"].as_str().unwrap().to_string();
    assert_eq!(
        host.post(
            "/agent-chat-view",
            json!({"session": session, "chat_view": "casual"})
        )["ok"],
        true
    );

    let sent = host.send(&session, "HOLD-PROGRESS run replay and fix bugs", "prog-1");
    let trace_id = sent["trace_id"].as_str().unwrap().to_string();
    assert!(!trace_id.is_empty());

    wait_for(
        "progress heartbeat emits interim milestone while worker is still busy",
        || {
            let rows = host.get(&format!("/log?session={session}&view=casual&limit=20"))["turns"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            rows.iter().any(|r| {
                r["id"]
                    .as_str()
                    .is_some_and(|id| id.starts_with("director-progress-"))
            })
        },
    );

    // Worker must still be running when the interim milestone appeared.
    assert!(matches!(host.state(&session).as_str(), "thinking" | "tool"));

    let rows = host.get(&format!("/log?session={session}&view=casual&limit=20"))["turns"]
        .as_array()
        .cloned()
        .unwrap();
    let progress_row = rows
        .iter()
        .find(|r| {
            r["id"]
                .as_str()
                .is_some_and(|id| id.starts_with("director-progress-"))
        })
        .unwrap();
    assert_eq!(progress_row["role"], "assistant");
    assert!(progress_row["kind"].is_null());
    assert_eq!(progress_row["origin"], "user");
    assert_eq!(progress_row["phase"], "final");
    assert_eq!(progress_row["trace_id"], trace_id);
    assert_eq!(
        progress_row["text"],
        "Replay finished; inspecting the four checkout failures now."
    );

    let calls: Vec<Value> = std::fs::read_to_string(place.root.join("director_calls.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(calls.iter().any(|c| c["event"] == "progress_check"));

    std::fs::write(place.root.join("finish"), []).unwrap();
    wait_for("worker finishes cleanly", || host.state(&session) == "done");
}

#[test]
fn casual_view_primes_reminder_once_per_session() {
    let place = Place::new("casual-view-prime-once");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE);
    std::fs::write(place.root.join("finish"), []).unwrap();
    let world = [("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap())];
    let host = place.start_in("", &[], &world);
    let made = host.post("/agents", json!({"name": "Shop", "backend": "claude"}));
    let session = made["session"].as_str().unwrap().to_string();
    assert_eq!(
        host.post(
            "/agent-chat-view",
            json!({"session": session, "chat_view": "casual"})
        )["ok"],
        true
    );

    host.send(&session, "First rapid message.", "prime-1");
    wait_for("first casual turn completes", || {
        host.state(&session) == "done"
    });
    host.send(&session, "Second rapid message.", "prime-2");
    wait_for("second casual turn completes", || {
        std::fs::read_to_string(place.root.join("prompts.jsonl"))
            .is_ok_and(|raw| raw.lines().count() >= 2)
            && host.state(&session) == "done"
    });

    let prompts = std::fs::read_to_string(place.root.join("prompts.jsonl")).unwrap();
    let lines: Vec<String> = prompts
        .lines()
        .map(|line| serde_json::from_str::<String>(line).unwrap())
        .collect();
    assert!(
        lines[0].contains("Casual conversation mode:"),
        "turn 1 must include Casual reminder: {}",
        lines[0]
    );
    assert!(
        !lines[1].contains("Casual conversation mode:"),
        "turn 2 in the same primed Casual session must omit repeated reminder: {}",
        lines[1]
    );
}

#[test]
fn casual_hard_cancel_attaches_closure_to_orphaned_original_trace() {
    let place = Place::new("casual-pivot-trace");
    let codex = place.root.join("codex");
    program(&codex, CASUAL_CODEX);
    let host = place.start_in("", &[], &[("CLARP_CODEX_PROGRAM", codex.to_str().unwrap())]);
    let made = host.post("/agents", json!({"name": "Shop", "backend": "codex"}));
    let session = made["session"].as_str().unwrap().to_string();
    assert_eq!(
        host.post(
            "/agent-chat-view",
            json!({"session": session, "chat_view": "casual"})
        )["ok"],
        true
    );

    let orig = host.send(&session, "HOLD-MIGRATION build Redis cache", "redis-1");
    let orig_trace = orig["trace_id"].as_str().unwrap().to_string();
    wait_for("original worker started", || {
        place.root.join("worker.started").exists()
            && matches!(host.state(&session).as_str(), "thinking" | "tool")
    });

    let pivot = host.send(&session, "Switch to SQLite instead", "pivot-1");
    let pivot_trace = pivot["trace_id"].as_str().unwrap().to_string();
    assert_ne!(orig_trace, pivot_trace);

    wait_for("pivot closure and replacement reply complete", || {
        host.state(&session) == "done"
            && host.get(&format!("/log?session={session}&view=casual&limit=20"))["turns"]
                .as_array()
                .is_some_and(|rows| {
                    rows.iter()
                        .any(|r| r["id"] == "director-u-pivot-1" && r["role"] == "assistant")
                        && rows.iter().any(|r| {
                            r["role"] == "assistant"
                                && r["trace_id"] == pivot_trace
                                && r["text"] == "Migration complete."
                        })
                })
    });

    let rows = host.get(&format!("/log?session={session}&view=casual&limit=20"))["turns"]
        .as_array()
        .cloned()
        .unwrap();
    let closure = rows
        .iter()
        .find(|r| r["id"] == "director-u-pivot-1")
        .unwrap();
    assert_eq!(
        closure["trace_id"], orig_trace,
        "when canceled original trace had no visible reply, closure must attach to it: {rows:?}"
    );
    assert_eq!(
        closure["text"],
        "Stopped the Redis work and switching to SQLite."
    );
    // Exactly one closure bubble (no duplicate ack bubbles).
    let ack_count = rows
        .iter()
        .filter(|r| {
            r["text"]
                .as_str()
                .is_some_and(|t| t.contains("Stopped the Redis work"))
        })
        .count();
    assert_eq!(ack_count, 1, "must not duplicate ack bubbles: {rows:?}");
}

/// The rules of a view and of a hidden turn are told in full once in a tool's session, then by a
/// line, and a hidden turn never counts as having told the view's rules.
#[test]
fn view_and_coordination_rules_are_told_in_full_once_per_session() {
    let place = Place::new("view-rules-once");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE);
    std::fs::write(place.root.join("finish"), []).unwrap();
    let world = [("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap())];
    let host = place.start_in("", &[], &world);
    let made = |name: &str| {
        let made = host.post("/agents", json!({"name": name, "backend": "claude"}));
        made["session"].as_str().unwrap().to_string()
    };
    let (session, boss) = (made("Shop"), made("Boss"));
    let set = |view: &str| {
        let asked = json!({"session": session, "chat_view": view});
        assert_eq!(host.post("/agent-chat-view", asked)["ok"], true);
    };
    let mut sent = 0;
    let mut turn = |from: Option<&str>| -> String {
        sent += 1;
        let mut asked = json!({
            "session": session, "text": format!("words {sent}"),
            "client_msg_id": format!("once-{sent}"),
        });
        if let Some(from) = from {
            asked["sender"] = json!(from);
            asked["origin"] = json!("agent");
        }
        host.post("/send", asked);
        let prompts =
            || std::fs::read_to_string(place.root.join("prompts.jsonl")).unwrap_or_default();
        wait_for("the turn to end", || {
            prompts().matches('\n').count() >= sent && host.state(&session) == "done"
        });
        serde_json::from_str(prompts().lines().last().unwrap()).unwrap()
    };
    const HIDDEN: &str = "The user has chosen not to see such turns";
    const HIDDEN_AGAIN: &str = "Coordination, as before: this turn answers a message";
    const RULES: &str = "Conversation view: the user reads this chat";
    const RULES_AGAIN: &str = "Conversation view, as before:";
    const CASUAL: &str = "Casual conversation mode: lead with";
    const LEFT: &str = "The user now reads this chat in full";

    set("casual");
    let hidden = turn(Some(&boss));
    assert!(
        hidden.contains(HIDDEN) && !hidden.contains(CASUAL),
        "{hidden}"
    );
    let casual = turn(None);
    assert!(
        casual.contains(CASUAL),
        "the hidden turn told none of it: {casual}"
    );
    let hidden = turn(Some(&boss));
    assert!(
        hidden.contains(HIDDEN_AGAIN) && hidden.contains("Boss"),
        "{hidden}"
    );
    assert!(!hidden.contains(HIDDEN), "{hidden}");

    set("conversation");
    let first = turn(None);
    assert!(
        first.contains(RULES) && !first.contains(RULES_AGAIN),
        "{first}"
    );
    let second = turn(None);
    assert!(
        second.contains(RULES_AGAIN) && !second.contains(RULES),
        "{second}"
    );
    assert!(
        second.contains("ALWAYS hand it to a helper"),
        "agents pass over a line without it: {second}"
    );
    assert!(second.len() < first.len() / 2, "{second}");

    set("session");
    let left = turn(None);
    assert!(left.contains(LEFT), "{left}");
    assert!(!turn(None).contains("team context"), "told once");
}
