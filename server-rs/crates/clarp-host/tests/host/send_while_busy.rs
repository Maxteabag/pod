//! What the owner's Send does while the agent works (issue 920, feature `send_while_busy`): one
//! setting of the Host's for every app, and a send's `while_busy`: read into the running turn,
//! wait for it, or stop it and run next; where the turn cannot take words at all, `steer` stops
//! it instead, and what is no words waits. One file a piece, declared in `host.rs`.

use super::bound_privacy::{agent_id, first_turn_token};
use super::*;

/// A Claude Code stand-in, as `queue_steer.rs` has it: its turn on "work" takes nothing on its
/// input until the file `go` exists, then reads one more message, says it read it, and answers
/// both. Anything else is answered at once.
const CLAUDE: &str = r#"#!/usr/bin/env python3
import json, pathlib, sys, time

if "--version" in sys.argv:
    print("2.1.321 (Claude Code)")
    raise SystemExit(0)

root = pathlib.Path(__file__).resolve().parent
flag = "--resume" if "--resume" in sys.argv else "--session-id"
session = sys.argv[sys.argv.index(flag) + 1]

def say(kind, **fields):
    print(json.dumps({"type": kind, "session_id": session, **fields}), flush=True)

def prompt():
    record = json.loads(sys.stdin.readline())
    return record["uuid"], record["message"]["content"][0]["text"]

def answer(text, *uids):
    say("assistant", message={"id": "msg_" + uids[-1], "role": "assistant",
        "content": [{"type": "text", "text": text}]})
    say("result", subtype="success", is_error=False, result=text, user_message_uuids=list(uids))

uid, text = prompt()
if "work" not in text:
    say("system", subtype="init")
    say("user", isReplay=True, uuid=uid, message={"role": "user", "content": []})
    answer("answered: " + text.strip().splitlines()[-1], uid)
    raise SystemExit(0)
print("warming up", file=sys.stderr, flush=True)
(root / "started").touch()
while not (root / "go").exists():
    time.sleep(0.05)
say("system", subtype="init")
say("user", isReplay=True, uuid=uid, message={"role": "user", "content": []})
say("assistant", message={"id": "msg_work", "role": "assistant",
    "content": [{"type": "text", "text": "working"}]})
(root / "working").touch()
steered, words = prompt()
say("user", isReplay=True, uuid=steered, message={"role": "user", "content": []})
answer("answered both", uid, steered)
"#;

fn rows_saying(host: &Host, session: &str, role: &str, text: &str) -> usize {
    host.turns(session)
        .iter()
        .filter(|row| row["role"] == role && row["text"] == text)
        .count()
}

fn waiting(host: &Host, session: &str, id: &str) -> bool {
    host.get(&format!("/turn-queue?session={session}"))["items"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["id"] == id)
}

fn send_while_busy(host: &Host, session: &str, text: &str, id: &str, mode: &str) -> Value {
    host.post(
        "/send",
        json!({ "session": session, "text": text, "client_msg_id": id, "while_busy": mode }),
    )
}

/// Claude Code's stand-in, on a Host of its own, with one agent of it.
fn claude_place(name: &str) -> (Place, Host, String) {
    let place = Place::new(name);
    let claude = place.root.join("claude");
    program(&claude, CLAUDE);
    let home = place.root.join("home");
    let world = [
        ("HOME", home.to_str().unwrap()),
        ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
    ];
    let host = place.start_in("", &[], &world);
    let made = host.post("/agents", json!({ "name": "Reader", "backend": "claude" }));
    let session = made["session"].as_str().unwrap().to_string();
    (place, host, session)
}

#[test]
fn the_owner_sets_what_send_does_while_the_agent_works_and_every_app_is_told() {
    let place = Place::new("send-settings");
    let host = place.start();
    assert_eq!(
        host.get("/server-info")["contract"]["features"]["send_while_busy"],
        208
    );
    assert_eq!(host.get("/send-settings"), json!({"while_busy": "steer"}));
    let events = host.listen();
    wait_for("the event stream", || {
        events
            .lock()
            .unwrap()
            .iter()
            .any(|event| event["type"] == "agent-roster")
    });
    let changed = host.post("/send-settings", json!({"while_busy": "after_turn"}));
    assert_eq!(changed, json!({"while_busy": "after_turn"}));
    assert_eq!(
        host.get("/send-settings"),
        json!({"while_busy": "after_turn"})
    );
    wait_for("the change told to the apps", || {
        events.lock().unwrap().iter().any(|event| {
            event["type"] == "send-settings-updated" && event["while_busy"] == "after_turn"
        })
    });
    // A value that is none of the three, or none at all, changes nothing.
    for body in [
        json!({"while_busy": "later"}),
        json!({"while_busy": 1}),
        json!({}),
    ] {
        let (status, refused) = host.ask("POST", "/send-settings", Some(&body));
        assert_eq!(status, 400, "{body}: {refused}");
    }
    assert_eq!(
        host.get("/send-settings"),
        json!({"while_busy": "after_turn"})
    );
    // A request from an agent's own turn is audited and allowed; a turn that is nobody's is not.
    let session = host.new_agent("Sender");
    host.send(&session, "hello", "first");
    wait_for("the agent's turn", || host.state(&session) == "done");
    let its_turn = first_turn_token(&place, &agent_id(&host, &session));
    for (turn, status, kept) in [
        ("a-turn", 403, "after_turn"),
        (its_turn.as_str(), 200, "steer"),
    ] {
        let body = json!({"while_busy": "steer"}).to_string();
        let headers = [("X-Clarp-Turn", turn)];
        let answered = fetch(
            &host,
            &host.token,
            "POST",
            "/send-settings",
            &headers,
            body.as_bytes(),
        );
        assert_eq!(answered.status, status, "{}", answered.text());
        assert_eq!(host.get("/send-settings"), json!({"while_busy": kept}));
    }
    let changed = host.post("/send-settings", json!({"while_busy": "take_over"}));
    assert_eq!(changed["while_busy"], "take_over");
    // A send names a value of the three, or none.
    let (status, refused) = host.ask(
        "POST",
        "/send",
        Some(&json!({"session": session, "text": "hi", "while_busy": "soon"})),
    );
    assert_eq!(status, 400, "{refused}");
}

#[test]
fn a_busy_send_waits_or_takes_over_as_it_asks_and_without_asking_waits_as_always() {
    let place = Place::new("send-while-busy");
    let host = place.start();
    let session = host.new_agent("Busy");
    host.send(&session, "sleep 60", "long");
    wait_for("the turn to run", || host.state(&session) == "thinking");

    // Without `while_busy`, as always: it waits, and the answer says nothing of it.
    let plain = host.send(&session, "plain", "plain");
    assert_eq!(plain["queued"], true, "{plain}");
    assert!(plain.get("while_busy").is_none(), "{plain}");
    assert!(plain.get("fallback").is_none(), "{plain}");
    // Another sender's send never preempts, whatever it names.
    let scheduled = host.post(
        "/send",
        json!({ "session": session, "text": "scheduled", "client_msg_id": "sched",
                "origin": "schedule", "while_busy": "take_over" }),
    );
    assert_eq!(scheduled["queued"], true, "{scheduled}");
    assert!(scheduled.get("while_busy").is_none(), "{scheduled}");
    // After the turn: it waits.
    let after = send_while_busy(&host, &session, "after", "after", "after_turn");
    assert_eq!(after["queued"], true, "{after}");
    assert_eq!(after["while_busy"], "after_turn", "{after}");
    assert!(after.get("fallback").is_none(), "{after}");
    assert_eq!(host.state(&session), "thinking", "nothing was cut");
    assert!(waiting(&host, &session, "plain") && waiting(&host, &session, "after"));

    // Steer, on a tool that takes no words during a turn at all: the turn is stopped and the
    // send runs next, and the answer says so with the chip's line.
    let steer = send_while_busy(&host, &session, "steered", "steered", "steer");
    assert_eq!(steer["while_busy"], "take_over", "{steer}");
    assert_eq!(
        steer["fallback"],
        json!({"from": "steer", "to": "take_over", "reason": "not_steerable",
               "text": "This agent can't take a message mid-turn: stopped and sent"}),
        "{steer}"
    );
    // The cut turn ends long before its sixty seconds (a wait gives up after thirty), and the
    // send runs before what waited. The user's waiting messages may be read together into one
    // turn, so what is looked at is the order of their rows.
    wait_for("every waiting send run", || {
        ["steered", "plain", "after", "scheduled"]
            .iter()
            .all(|text| rows_saying(&host, &session, "user", text) == 1)
    });
    let rows = host.turns(&session);
    let at = |text: &str| {
        rows.iter()
            .position(|row| row["role"] == "user" && row["text"] == text)
            .unwrap_or_else(|| panic!("{text}: {rows:?}"))
    };
    assert!(at("steered") < at("plain"), "{rows:?}");
    assert!(at("plain") < at("after"), "{rows:?}");
    wait_for("the agent at rest", || host.state(&session) == "done");
    let queue = host.get(&format!("/turn-queue?session={session}"));
    assert_eq!(queue["paused"], false, "a take-over holds nothing: {queue}");

    // Take over: the running turn stops now and the send runs next.
    host.send(&session, "sleep 60", "long-again");
    wait_for("the turn to run again", || {
        host.state(&session) == "thinking"
    });
    let taken = send_while_busy(&host, &session, "taken", "taken", "take_over");
    assert_eq!(taken["while_busy"], "take_over", "{taken}");
    assert!(taken.get("fallback").is_none(), "{taken}");
    wait_for("the taking send's answer", || {
        rows_saying(&host, &session, "assistant", "taken") == 1
    });
    wait_for("the agent at rest again", || host.state(&session) == "done");
    assert_eq!(rows_saying(&host, &session, "user", "taken"), 1);

    // An idle agent: the send starts at once, and nothing is said of a busy agent.
    let idle = send_while_busy(&host, &session, "idle", "idle", "take_over");
    assert_eq!(idle["queued"], false, "{idle}");
    assert!(idle.get("while_busy").is_none(), "{idle}");
}

#[test]
fn a_steer_the_turn_cannot_take_yet_waits_and_is_read_in_once_it_can() {
    let (place, host, session) = claude_place("steer-not-yet");
    host.send(&session, "work", "work");
    wait_for("the turn's tool to start", || {
        place.root.join("started").exists()
    });
    // Its tool has not said it is at work: it takes nothing yet. The send waits, and says it
    // is to be read in.
    let sent = send_while_busy(&host, &session, "more", "more", "steer");
    assert_eq!(sent["queued"], true, "{sent}");
    assert_eq!(sent["while_busy"], "steer", "{sent}");
    assert!(sent.get("fallback").is_none(), "{sent}");
    assert!(waiting(&host, &session, "more"));
    // Once at work the turn takes it, with no one asking again.
    std::fs::write(place.root.join("go"), "").unwrap();
    wait_for("the answer to both", || {
        rows_saying(&host, &session, "assistant", "answered both") == 1
    });
    let more = host
        .turns(&session)
        .into_iter()
        .find(|row| row["role"] == "user" && row["text"] == "more")
        .unwrap();
    assert_eq!(more["read_into"]["at"], "steer", "{more}");
    wait_for("the agent at rest", || host.state(&session) == "done");
    assert_eq!(
        rows_saying(&host, &session, "assistant", "answered: more"),
        0,
        "it did not run again as a turn of its own"
    );
}

#[test]
fn after_the_turn_waits_where_the_turn_could_take_it_and_steer_is_read_in_at_once() {
    let (place, host, session) = claude_place("after-turn-steerable");
    std::fs::write(place.root.join("go"), "").unwrap();
    host.send(&session, "work", "work");
    wait_for("the turn at work", || place.root.join("working").exists());
    wait_for("the turn to say it can be steered", || {
        host.get(&format!("/turn-queue?session={session}"))["steerable"] == true
    });
    let after = send_while_busy(&host, &session, "later", "later", "after_turn");
    assert_eq!(after["queued"], true, "{after}");
    assert_eq!(after["while_busy"], "after_turn", "{after}");
    // A newer send cannot pull the older message into this turn.
    let newer = send_while_busy(&host, &session, "newer", "newer", "steer");
    assert_eq!(newer["while_busy"], "steer", "{newer}");
    assert!(waiting(&host, &session, "newer"));
    // It is not read in: it waits while the turn goes on, and can still be steered by hand.
    std::thread::sleep(Duration::from_millis(700));
    assert!(waiting(&host, &session, "later"));
    assert_eq!(
        rows_saying(&host, &session, "assistant", "answered both"),
        0
    );
    let (status, steered) = host.ask("POST", "/turn-queue/later/steer", None);
    assert_eq!(status, 202, "{steered}");
    wait_for("the answer to both", || {
        rows_saying(&host, &session, "assistant", "answered both") == 1
    });
    wait_for("the agent at rest", || host.state(&session) == "done");

    // Steer, where the turn takes words now: read in, nothing cut.
    host.send(&session, "work again", "work-again");
    wait_for("the turn to say it can be steered again", || {
        host.get(&format!("/turn-queue?session={session}"))["steerable"] == true
    });
    let steer = send_while_busy(&host, &session, "now", "now", "steer");
    assert_eq!(steer["while_busy"], "steer", "{steer}");
    assert!(steer.get("fallback").is_none(), "{steer}");
    wait_for("the second answer to both", || {
        rows_saying(&host, &session, "assistant", "answered both") == 2
    });
    let now = host
        .turns(&session)
        .into_iter()
        .find(|row| row["role"] == "user" && row["text"] == "now")
        .unwrap();
    assert_eq!(now["read_into"]["at"], "steer", "{now}");
}

#[test]
fn a_steer_that_is_no_words_waits_for_the_turn_to_end() {
    let place = Place::new("steer-not-words");
    let agy = place.root.join("agy");
    program(
        &agy,
        include_str!("../../../clarp-shim/tests/fake_acp/agy.py"),
    );
    std::fs::write(place.root.join("scenario"), "steer").unwrap();
    let world = [
        ("HOME", place.root.to_str().unwrap()),
        ("CLARP_AGY_PROGRAM", agy.to_str().unwrap()),
    ];
    let host = place.start_in("", &[], &world);
    let session = "acp-not-words";
    host.post(
        "/agents",
        json!({"name": session, "session": session, "backend": "agy-acp"}),
    );
    host.send(session, "case-hold", "first");
    wait_for("the tool at work", || host.state(session) == "tool");
    let sent = send_while_busy(&host, session, "/add-command", "command", "steer");
    assert_eq!(sent["queued"], true, "{sent}");
    assert_eq!(sent["while_busy"], "after_turn", "{sent}");
    assert_eq!(
        sent["fallback"],
        json!({"from": "steer", "to": "after_turn", "reason": "not_words",
               "text": "Files and / commands wait for the turn to end"}),
        "{sent}"
    );
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(host.state(session), "tool", "nothing was cut");
    assert!(waiting(&host, session, "command"));
    host.post("/stop", json!({"session": session}));
}

#[test]
fn a_steer_or_take_over_meets_a_turn_that_cannot_be_stopped_and_waits_for_it() {
    let place = Place::new("steer-not-cuttable");
    let claude = place.root.join("claude");
    program(&claude, super::compaction_outcome::CLAUDE);
    std::fs::write(place.root.join("modes"), r#"["stall"]"#).unwrap();
    let home = place.root.join("home");
    let world = [
        ("HOME", home.to_str().unwrap()),
        ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
    ];
    let host = place.start_in("", &[], &world);
    let made = host.post("/agents", json!({ "name": "Shorty", "backend": "claude" }));
    let session = made["session"].as_str().unwrap().to_string();
    let compacting = || {
        let snapshot = host.get("/agents/snapshot");
        snapshot["agents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["session"] == session && row["compacting"] == true)
    };
    host.send(&session, "first turn", "first");
    wait_for("the first turn to establish a session", || {
        host.state(&session) == "done"
    });
    host.post("/compact", json!({ "session": session }));
    wait_for("the compaction to run", compacting);

    let steer = send_while_busy(&host, &session, "steered", "steered", "steer");
    assert_eq!(steer["queued"], true, "{steer}");
    assert_eq!(steer["while_busy"], "after_turn", "{steer}");
    assert_eq!(
        steer["fallback"],
        json!({"from": "steer", "to": "after_turn", "reason": "turn_not_cuttable",
               "text": "This turn can't be stopped: your message waits for it"}),
        "{steer}"
    );
    let (status, refused) = host.ask("POST", "/turn-queue/steered/take-over", None);
    assert_eq!(status, 409, "{refused}");
    assert_eq!(refused["code"], "turn_not_cuttable", "{refused}");
    let taken = send_while_busy(&host, &session, "taken", "taken", "take_over");
    assert_eq!(taken["while_busy"], "after_turn", "{taken}");
    assert_eq!(taken["fallback"]["from"], "take_over", "{taken}");
    assert_eq!(taken["fallback"]["reason"], "turn_not_cuttable", "{taken}");
    // Nothing was cut: the compaction goes on, and both wait for it.
    std::thread::sleep(Duration::from_millis(500));
    assert!(compacting(), "the compaction was not cut");
    assert!(waiting(&host, &session, "steered") && waiting(&host, &session, "taken"));
    host.post("/stop", json!({ "session": session }));
}

/// A Claude Code stand-in whose turn on a peer's work fails as a busy provider's does (the turn
/// is tried again half a minute later): at once, or, as the file `how` says, once `fail` exists
/// before it takes any words (`cold`), or after it was given a message it never read
/// (`unread`). Every other prompt is answered at once.
const BUSY_PROVIDER: &str = r#"#!/usr/bin/env python3
import json, pathlib, sys, time

if "--version" in sys.argv:
    print("2.1.321 (Claude Code)")
    raise SystemExit(0)

root = pathlib.Path(__file__).resolve().parent
flag = "--resume" if "--resume" in sys.argv else "--session-id"
session = sys.argv[sys.argv.index(flag) + 1]
how = (root / "how").read_text()

def say(kind, **fields):
    print(json.dumps({"type": kind, "session_id": session, **fields}), flush=True)

record = json.loads(sys.stdin.readline())
uid, text = record["uuid"], record["message"]["content"][0]["text"]
peers = "work for the peer" in text and "owner says hi" not in text and "cut short" not in text
if peers:
    with (root / "attempts").open("a") as attempts:
        attempts.write("attempt\n")
    if how == "cold":
        (root / "started").touch()
        while not (root / "fail").exists():
            time.sleep(0.02)
say("system", subtype="init")
say("user", isReplay=True, uuid=uid, message={"role": "user", "content": []})
if peers:
    if how == "unread":
        (root / "started").touch()
        sys.stdin.readline()
    print("API Error: 529 Overloaded. This is a server-side issue, usually temporary",
        file=sys.stderr, flush=True)
    raise SystemExit(1)
said = "answered: " + text.strip().splitlines()[-1][-40:]
say("assistant", message={"id": "msg_" + uid, "role": "assistant",
    "content": [{"type": "text", "text": said}]})
say("result", subtype="success", is_error=False, result=said, user_message_uuids=[uid])
"#;

/// The owner never waits behind a turn that is not a person's (issue 839): one that stands
/// between two attempts has no process to read words into, and would hold them for its whole
/// backoff. However the turn came to wait (`how`), the owner's message goes first, and the
/// agent is left its note to take the cut work up again.
fn a_steer_goes_past_the_retry(how: &str, done: &str) {
    let place = Place::new(&format!("steer-past-retry-{how}"));
    let claude = place.root.join("claude");
    program(&claude, BUSY_PROVIDER);
    std::fs::write(place.root.join("how"), how).unwrap();
    let home = place.root.join("home");
    let world = [
        ("HOME", home.to_str().unwrap()),
        ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
    ];
    let host = place.start_in("", &[], &world);
    let made = host.post("/agents", json!({ "name": "Desk", "backend": "claude" }));
    let desk = made["session"].as_str().unwrap().to_string();
    let peer = host.new_agent("Peer");
    let mut work = json!({ "session": desk, "text": "work for the peer",
        "client_msg_id": "from-peer", "origin": "agent", "sender": row_id(&host, &peer) });
    if how == "parked" {
        // A scheduled turn's row says that it waits for its next attempt; a peer's does not.
        work = json!({ "session": desk, "text": "work for the peer",
            "client_msg_id": "from-peer", "origin": "schedule" });
    }
    host.post("/send", work);
    if how == "parked" {
        wait_for("the scheduled turn to wait for its next attempt", || {
            host.get("/agents/snapshot")["agents"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| {
                    row["session"] == desk.as_str() && row["activity"]["action"] == "reconnecting"
                })
        });
    } else {
        wait_for("the peer's turn to start", || {
            place.root.join("started").exists()
        });
        if how == "unread" {
            wait_for("the turn to take words", || {
                host.get(&format!("/turn-queue?session={desk}"))["steerable"] == true
            });
        }
    }
    let began = std::time::Instant::now();
    let sent = send_while_busy(&host, &desk, "owner says hi", "owner", "steer");
    assert_eq!(sent["while_busy"], done, "{how}: {sent}");
    std::fs::write(place.root.join("fail"), "").unwrap();
    wait_within("the owner's answer", Duration::from_secs(90), || {
        rows_saying(&host, &desk, "assistant", "answered: owner says hi") == 1
    });
    let waited = began.elapsed();
    let attempts = std::fs::read_to_string(place.root.join("attempts")).unwrap();
    assert_eq!(
        attempts.lines().count(),
        1,
        "{how}: the owner waited {waited:?}, through the peer's next attempt"
    );
    wait_for("the note to take the peer's work up again", || {
        host.get(&format!("/log?session={desk}&limit=200&coordination=show"))["turns"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| {
                let text = row["text"].as_str().unwrap_or("");
                text.contains("was cut short because the owner wrote to you")
                    && text.contains("work for the peer")
            })
    });
}

#[test]
fn a_steer_sent_while_a_scheduled_turn_waits_for_its_retry_takes_its_place() {
    a_steer_goes_past_the_retry("parked", "take_over");
}

#[test]
fn a_steer_waiting_for_a_peers_turn_to_start_goes_first_once_that_turn_must_be_retried() {
    a_steer_goes_past_the_retry("cold", "steer");
}

#[test]
fn a_steer_a_peers_failed_attempt_never_read_goes_before_its_retry() {
    a_steer_goes_past_the_retry("unread", "steer");
}
