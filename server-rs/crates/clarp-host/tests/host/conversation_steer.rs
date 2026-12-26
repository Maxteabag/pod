//! A user writes to an agent whose turn is at work: what it answers them is in the
//! Conversation view as it is said, not when the work is over.

use super::casual_front_desk::{CODEX, hands_on};
use super::*;

const SESSION: &str = "shop";

/// Runs a command for as long as the test wants, takes the user's words in the middle of it,
/// answers them in the message that goes on working, and says no more until the work is over.
const CLAUDE: &str = r#"#!/usr/bin/env python3
import json, pathlib, signal, sys, time

signal.alarm(60)
if "--version" in sys.argv:
    print("2.1.321 (Claude Code)")
    raise SystemExit(0)
root = pathlib.Path(__file__).resolve().parent
flag = "--resume" if "--resume" in sys.argv else "--session-id"
session = sys.argv[sys.argv.index(flag) + 1]

def say(kind, **fields):
    print(json.dumps({"type": kind, "session_id": session, **fields}), flush=True)

def read():
    uuid = json.loads(sys.stdin.readline())["uuid"]
    say("user", isReplay=True, uuid=uuid, message={"role": "user", "content": []})
    return uuid

def assistant(ident, text, call=None):
    content = [{"type": "text", "text": text}]
    if call:
        content.append({"type": "tool_use", "id": call, "name": "Bash", "input": {"command": "./check"}})
    say("assistant", message={"id": ident, "role": "assistant", "content": content})
    say("stream_event", event={"type": "message_stop"})

def returned(call):
    say("user", message={"role": "user", "content": [
        {"type": "tool_result", "tool_use_id": call, "content": "ok"}]})

say("system", subtype="init")
first = read()
assistant("msg_1", "Running the check.", "toolu_1")
(root / "working").touch()
second = read()
returned("toolu_1")
assistant("msg_2", "Hey! Still here, the check is running.", "toolu_2")
while not (root / "finish").exists():
    time.sleep(0.02)
returned("toolu_2")
assistant("msg_3", "The check passed.")
say("result", subtype="success", is_error=False, result="The check passed.",
    user_message_uuids=[first, second])
"#;

#[test]
fn the_reply_to_a_message_sent_mid_turn_is_shown_while_the_work_goes_on() {
    let shown = answered_mid_turn("conversation");
    let hey = "Hey! Still here, the check is running.";
    assert_eq!(shown, ["Run the check", "Hey.", hey, "The check passed."]);
}

/// The user's message goes to the running turn through the front desk, which says a word first.
#[test]
fn the_reply_to_a_message_the_front_desk_handed_over_is_shown_the_same_way() {
    let shown = answered_mid_turn("casual");
    let hey = "Hey! Still here, the check is running.";
    let ack = "I'll look up.";
    assert_eq!(
        shown,
        ["Run the check", "Hey.", ack, hey, "The check passed."]
    );
}

/// What the chat shows at the end of a turn that was sent "Hey." as it worked. The reply to it
/// is `final` in the live view while the work goes on, also after the Host was started again.
fn answered_mid_turn(chat_view: &str) -> Vec<String> {
    let place = Place::new(&format!("steer-answered-{chat_view}"));
    let codex = place.root.join("codex");
    program(&codex, CODEX);
    let hey = hands_on(
        "steer",
        json!({"user_ack": "I'll look up.", "ack_promises": "nothing_about_order"}),
    );
    std::fs::write(
        place.root.join("decisions.json"),
        json!({"hey": hey}).to_string(),
    )
    .unwrap();
    let claude = place.root.join("claude");
    program(&claude, CLAUDE);
    let home = place.root.join("home");
    // No copy of the conversation answers beside the turn: the turn itself is to.
    let config = place.root.join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("config.toml"),
        "[conversation_forks]\nenabled = false\n",
    )
    .unwrap();
    let start = || {
        place.start_in(
            "",
            &["--config", config.to_str().unwrap()],
            &[
                ("HOME", home.to_str().unwrap()),
                ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
                ("CLARP_CODEX_PROGRAM", codex.to_str().unwrap()),
                ("CLARP_CASUAL_DIRECTOR_BACKEND", "codex"),
            ],
        )
    };
    let host = start();
    host.post(
        "/agents",
        json!({"name": "Shop", "session": SESSION, "backend": "claude"}),
    );
    host.post(
        "/agent-chat-view",
        json!({"session": SESSION, "chat_view": chat_view}),
    );
    host.send(SESSION, "Run the check", "ask");
    wait_for("the agent at work", || place.root.join("working").exists());
    // The tool is at work a moment before the Host has read that it is, and only then can its
    // turn take more words.
    wait_for("the running turn to take words", || {
        host.get(&format!("/turn-queue?session={SESSION}"))["steerable"] == true
    });
    host.send(SESSION, "Hey.", "hey");
    let view = |host: &Host| {
        let page = host.get(&format!("/log?session={SESSION}&view={chat_view}&limit=50"));
        let rows = page["turns"].as_array().unwrap().clone();
        rows.iter()
            .map(|row| {
                let text = row["text"].as_str().unwrap_or_default();
                (text.to_owned(), row["phase"].clone())
            })
            .collect::<Vec<_>>()
    };
    let hey = "Hey! Still here, the check is running.";
    let answered = Instant::now() + Duration::from_secs(20);
    while !view(&host).iter().any(|(text, _)| text == hey) {
        let page = || host.get(&format!("/log?session={SESSION}&limit=50"));
        assert!(Instant::now() < answered, "never in the chat: {}", page());
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(host.state(SESSION), "tool", "the work goes on");
    let phase = |host: &Host, text: &str| {
        let live = host.get(&format!("/live?session={SESSION}"));
        let items = live["items"].as_array().unwrap();
        let item = items.iter().find(|item| item["text"] == text);
        item.unwrap_or_else(|| panic!("{text}: {live}"))["phase"].clone()
    };
    assert_eq!(phase(&host, hey), "final");
    assert_eq!(phase(&host, "Running the check."), "commentary");
    drop(host);
    let host = start();
    wait_for("the turn to be followed again", || {
        host.state(SESSION) == "tool"
    });
    assert_eq!(phase(&host, hey), "final", "read again from the start");
    std::fs::write(place.root.join("finish"), "").unwrap();
    wait_for("the turn to end", || host.state(SESSION) == "done");
    let shown = view(&host);
    assert!(shown[2..].iter().all(|(_, phase)| phase == "final"));
    shown.into_iter().map(|(text, _)| text).collect()
}
