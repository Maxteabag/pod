//! The Host's tests of a helper whose work settled without a report to its maker. One file
//! a piece, declared in `host.rs`.

use super::*;

#[test]
fn a_finished_helper_with_no_report_is_marked_for_its_maker() {
    let place = Place::new("unreported-helper");
    let host = place.start_with("", &["--helpers-checked-every-ms", "50"]);
    let maker = host.new_agent("Maker");
    let helper = host.post(
        "/agents",
        json!({
            "name": "Slice", "backend": "scripted", "role": "helper", "parent": maker,
        }),
    );
    let helper = helper["session"].as_str().unwrap();
    let state =
        || host.get(&format!("/agent-helper-state?session={helper}"))["helper_state"].clone();
    let events = host.listen();
    host.send(helper, "Do this work.", "first");
    wait_for("the settled helper with no report", || {
        state() == "ended-unreported"
    });
    wait_for("the helper state roster event", || {
        events.lock().unwrap().iter().any(|event| {
            event["type"] == "agent-roster"
                && event["kind"] == "helper-state"
                && event["session"] == helper
        })
    });
    assert_eq!(
        host.post(
            "/send",
            json!({
                "session": maker, "text": "Here is my report.", "origin": "agent",
                "sender": helper, "client_msg_id": "late-report"
            })
        )["ok"],
        true
    );
    assert_eq!(state(), "reported");
}

#[test]
fn a_helper_that_reports_mid_turn_reads_running_until_the_turn_is_over() {
    use super::coordination::{stand_in, start_host_as};
    let place = Place::new("helper-reports-mid-turn");
    let (tokens, release, holds) = stand_in(&place);
    // The fleet's own look at its helpers is kept out of the way: every event here is a turn's
    // or a message's.
    let host = start_host_as(
        &place,
        &["--helpers-checked-every-ms", "3600000"],
        "fixture-admin",
    );
    host.post(
        "/agents",
        json!({"name":"Boss","session":"boss","backend":"claude"}),
    );
    host.post(
        "/agents",
        json!({"name":"Hal","session":"hal","backend":"claude","role":"helper","parent":"boss"}),
    );
    let events = host.listen_at("/events?token=fixture-admin");
    // A change of the parent's mute is told to every app: once it is heard, so is the rest.
    wait_for("the event stream to subscribe", || {
        for muted in [true, false] {
            host.post("/agent-mute", json!({"session":"boss","muted":muted}));
        }
        events
            .lock()
            .unwrap()
            .iter()
            .any(|event| event["kind"] == "mute-changed")
    });
    let state = || host.get("/agent-helper-state?session=hal")["helper_state"].clone();
    let row = |session: &str| {
        host.get("/agents/snapshot")["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["session"] == session)
            .cloned()
            .unwrap()
    };
    // How many times the apps were told to read the helper's state again.
    let told = || {
        events
            .lock()
            .unwrap()
            .iter()
            .filter(|event| {
                event["type"] == "agent-roster"
                    && event["kind"] == "helper-state"
                    && event["session"] == "hal"
            })
            .count()
    };
    // Everything told before this is heard: a mute's change is told after it.
    let settled = || {
        let mutes = || {
            events
                .lock()
                .unwrap()
                .iter()
                .filter(|event| event["kind"] == "mute-changed")
                .count()
        };
        let before = mutes();
        for muted in [true, false] {
            host.post("/agent-mute", json!({"session":"boss","muted":muted}));
        }
        wait_for("the mute's change to be heard", || mutes() >= before + 2);
    };
    let prompt = tokens.join("hal.prompt");
    // A turn of the helper that a message begins and that runs until the test lets it go.
    let held = |message: Value| {
        std::fs::write(holds.join("hal"), b"").unwrap();
        let _ = std::fs::remove_file(&prompt);
        let sent = host.post("/send", message);
        assert_eq!(sent["ok"], true, "{sent}");
        wait_for("the helper's turn to begin", || prompt.exists());
    };
    let held_turn = |text: &str, id: &str| {
        held(json!({"session":"hal","text":text,"client_msg_id":id}));
    };
    let let_go = || {
        std::fs::write(release.join("hal"), b"").unwrap();
        wait_for("the helper's turn to end", || host.state("hal") == "done");
    };

    held_turn("do the work", "work");
    // Its progress message to its parent marks it reported, and it is still in its turn.
    let sent = host.post(
        "/send",
        json!({"session":"boss","text":"halfway there","origin":"agent",
               "sender":"hal","client_msg_id":"progress"}),
    );
    assert_eq!(sent["ok"], true, "{sent}");
    wait_for("the report to tell the list", || told() == 1);
    assert_eq!(state(), "running");
    assert_eq!(row("hal")["helper_state"], "running");
    assert_eq!(row("boss")["running_children"], 1);
    let_go();
    wait_for("the turn's end to tell the list", || told() == 2);
    assert_eq!(state(), "reported");
    assert_eq!(row("hal")["helper_state"], "reported");
    assert_eq!(row("boss")["running_children"], 0);

    // A turn the user begins on a helper that reported is told as it begins and as it ends.
    held_turn("one question", "question");
    wait_for("the turn's start to tell the list", || told() == 3);
    assert_eq!(state(), "running");
    let_go();
    wait_for("the turn's end to tell the list", || told() == 4);
    assert_eq!(state(), "reported");

    // A turn its parent begins is told once, by its move back to work, and not again as the
    // turn begins. The turn's end leaves it working: nothing more is told.
    held(
        json!({"session":"hal","text":"more work","origin":"agent","sender":"boss",
                "client_msg_id":"more-work"}),
    );
    assert_eq!(state(), "running");
    let_go();
    settled();
    assert_eq!(told(), 5);
    assert_eq!(state(), "running");

    // A helper its parent accepted stays done while it works on.
    let done = host.post(
        "/agent-helper-state",
        json!({"session":"hal","state":"done"}),
    );
    assert_eq!(done["helper_state"], "done", "{done}");
    held_turn("one more thing", "more");
    assert_eq!(row("hal")["busy"], true);
    assert_eq!(state(), "done");
    assert_eq!(row("hal")["helper_state"], "done");
    let_go();
    assert_eq!(state(), "done");
}

/// A model whose every turn writes down its prompt and runs until the test lets that turn go.
const HELD_TURNS: &str = r#"#!/usr/bin/env python3
import json, os, pathlib, sys, time
if "-p" not in sys.argv:
    sys.exit(0)
root = pathlib.Path(__file__).resolve().parent
me = os.environ["CLARP_SESSION"]
turn = 1
while (root / f"{me}-{turn}.prompt").exists():
    turn += 1
written = root / f"{me}-{turn}.part"
written.write_text(sys.argv[sys.argv.index("-p") + 1])
written.rename(root / f"{me}-{turn}.prompt")
end = time.monotonic() + 60
while not (root / f"{me}-{turn}.go").exists():
    if time.monotonic() > end:
        sys.exit("the test never let this turn go")
    time.sleep(0.01)
print(json.dumps({"type": "text", "data": "on it"}))
print(json.dumps({"type": "end"}))
"#;

#[test]
fn two_workers_that_report_at_once_reach_the_top_as_one_report_of_their_coordinator() {
    let place = Place::new("nested-reports");
    let grok = place.root.join("grok");
    program(&grok, HELD_TURNS);
    let host = place.start_in(
        "",
        &["--helpers-checked-every-ms", "50"],
        &[("CLARP_GROK_PROGRAM", grok.to_str().unwrap())],
    );
    host.post(
        "/agents",
        json!({"name": "Boss", "session": "boss", "backend": "grok"}),
    );
    for (session, parent) in [("cora", "boss"), ("wren", "cora"), ("wolf", "cora")] {
        host.post(
            "/agents",
            json!({"name": session, "session": session, "backend": "grok",
                   "role": "helper", "parent": parent}),
        );
    }
    let prompt = |session: &str, turn: u32| {
        std::fs::read_to_string(place.root.join(format!("{session}-{turn}.prompt"))).ok()
    };
    let let_go = |session: &str, turn: u32| {
        std::fs::write(place.root.join(format!("{session}-{turn}.go")), b"").unwrap();
    };
    let tell = |to: &str, from: &str, text: &str| {
        let sent = host.post(
            "/send",
            json!({"session": to, "text": text, "origin": "agent", "sender": from,
                   "client_msg_id": format!("{from}-{text}")}),
        );
        assert_eq!(sent["ok"], true, "{sent}");
    };
    let state = || host.get("/agent-helper-state?session=cora")["helper_state"].clone();
    // The one at the top answers whatever it is told at once.
    for turn in 1..=4 {
        let_go("boss", turn);
    }

    tell("cora", "boss", "the task");
    wait_for("the coordinator's first turn", || {
        prompt("cora", 1).is_some()
    });
    // Its interim word marks it reported, and both its workers end while it is in this turn.
    tell("boss", "cora", "interim word");
    std::thread::scope(|scope| {
        scope.spawn(|| tell("cora", "wren", "result one"));
        scope.spawn(|| tell("cora", "wolf", "result two"));
    });
    assert_eq!(state(), "running");
    let_go("cora", 1);
    wait_for("the coordinator to be given the reports", || {
        // Between its two turns nothing below it works, and it is not finished.
        assert_eq!(state(), "running");
        prompt("cora", 2).is_some()
    });
    let given = prompt("cora", 2).unwrap();
    for result in ["result one", "result two"] {
        assert_eq!(given.matches(result).count(), 1, "{given}");
    }
    tell("boss", "cora", "final with both");
    assert_eq!(state(), "running");
    let_go("cora", 2);
    wait_for("the coordinator to be finished", || state() == "reported");

    let rests = |session: &str| {
        host.state(session) == "done"
            && host.get(&format!("/turn-queue?session={session}"))["items"] == json!([])
    };
    wait_for("both to rest", || rests("boss") && rests("cora"));
    let told: String = (1..=4).filter_map(|turn| prompt("boss", turn)).collect();
    for word in ["interim word", "final with both"] {
        assert_eq!(told.matches(word).count(), 1, "{told}");
    }
    // The workers' own words stay with their coordinator, and the top has no turn for them.
    for result in ["result one", "result two"] {
        assert!(!told.contains(result), "{told}");
    }
    assert_eq!(
        prompt("boss", 3),
        None,
        "the top was started once too often"
    );
    assert_eq!(prompt("cora", 3), None, "no report starts it again");
}
