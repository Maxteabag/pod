//! A further message that waits in a running turn of a kept Claude Code, a Stop that takes it
//! back, and that message as a turn of its own (issue 1040).
use super::*;

/// A stand-in that does with its messages what Claude Code 2.1.358 was seen to do (and 2.1.321):
/// one that comes while a turn runs waits; `cancel_async_message` takes back one that waits; an
/// interrupt ends what runs, and what waits runs next; one whose id it was given before is
/// echoed and never answered. Told so by the file `by-itself`, it works on its own between two
/// turns, as Claude Code does when one of its commands has ended, until `done-by-itself` is there
/// or an interrupt comes. The commands it says it runs are those the file `behind` names.
const SKIPS: &str = r#"#!/usr/bin/env python3
import json, os, pathlib, queue, re, sys, threading

if "--version" in sys.argv:
    print("2.1.358 (Claude Code)")
    raise SystemExit(0)
root = pathlib.Path(__file__).resolve().parent
flag = "--resume" if "--resume" in sys.argv else "--session-id"
session = sys.argv[sys.argv.index(flag) + 1]

def note(name, text):
    with (root / name).open("a") as f:
        f.write(text + "\n")

def say(kind, **fields):
    print(json.dumps({"type": kind, "session_id": session, **fields}), flush=True)

def echo(uid):
    say("user", isReplay=True, uuid=uid, message={"role": "user", "content": []})

def answer(text, uids, error=False):
    if not error:
        say("assistant", message={"id": "msg_" + text, "role": "assistant",
            "content": [{"type": "text", "text": text}]})
    say("result", subtype="error_during_execution" if error else "success", is_error=error,
        result="" if error else text, user_message_uuids=uids)

note("launches", f"{flag} turn={'set' if os.environ.get('CLARP_PROVIDER_TURN') else 'absent'}")
import atexit
atexit.register(lambda: note("exits", session))
lines = queue.Queue()
def read():
    for line in sys.stdin:
        lines.put(json.loads(line))
    lines.put(None)
threading.Thread(target=read, daemon=True).start()
seen, waiting, held, behind, alone = set(), [], None, [], False

def begin(uid, word):
    global held
    note("turns", word)
    say("system", subtype="init")
    echo(uid)
    if word.startswith("hold-"):
        held = {"word": word, "uids": [uid]}
        (root / ("holding-" + word.removeprefix("hold-"))).write_text("")
    else:
        answer("said-" + word, [uid])

while True:
    try:
        record = lines.get(timeout=0.02)
    except queue.Empty:
        runs = (root / "behind").read_text().split() if (root / "behind").exists() else []
        if runs != behind:
            behind = runs
            say("system", subtype="background_tasks_changed", tasks=[{"task_id": name} for name in runs])
        if not held and not alone and (root / "by-itself").exists():
            (root / "by-itself").unlink()
            alone = True
            note("alone", "begins")
            say("system", subtype="init")
        if alone:
            note("steps", "step")
            threading.Event().wait(0.1)
            if (root / "done-by-itself").exists():
                alone = False
                note("alone", "ends by itself")
                answer("said-by-itself", [])
            continue
        if held and (root / ("release-" + held["word"].removeprefix("hold-"))).exists():
            answer("said-" + held["word"], held["uids"])
            held = None
        if not held and waiting:
            begin(*waiting.pop(0))
        continue
    if record is None:
        break
    if record["type"] == "control_request":
        request, reply = record["request"], {}
        if request["subtype"] == "cancel_async_message":
            uid = request["message_uuid"]
            back = any(one[0] == uid for one in waiting)
            waiting = [one for one in waiting if one[0] != uid]
            note("taken-back", str(back))
            reply = {"cancelled": back}
        say("control_response", response={"subtype": "success",
            "request_id": record["request_id"], "response": reply})
        if request["subtype"] == "interrupt" and alone:
            alone = False
            note("alone", "interrupted")
            answer("", [], error=True)
        if request["subtype"] == "interrupt" and held:
            answer("", held["uids"], error=True)
            held = None
        continue
    uid = record["uuid"]
    words = re.findall(r"\b(?:ask|hold)-[a-z0-9]+", record["message"]["content"][0]["text"])
    word = words[0]
    note("given", " ".join(words))
    if uid in seen:
        note("skipped", word)
        echo(uid)
        continue
    seen.add(uid)
    if held or waiting or alone:
        note("waits", word)
        waiting.append((uid, word))
        continue
    begin(uid, word)
"#;

impl World {
    pub(super) fn on(name: &str, itself: &str) -> Self {
        let place = Place::new(name);
        let lanes = Lanes(place.root.clone());
        program(&place.root.join("claude-itself"), itself);
        // Its version at once, without Python's start: see `answers_its_version_at_once`.
        program(
            &place.root.join("claude"),
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo '2.1.358 (Claude Code)'; exit 0; fi\n\
             exec \"$(dirname \"$0\")/claude-itself\" \"$@\"\n",
        );
        let config = place.root.join("config/clarp-host");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("config.toml"), "claude_chat_lane = true\n").unwrap();
        std::fs::create_dir_all(place.root.join("home/.claude")).unwrap();
        logged_in(&place, "r1", "a");
        let host = started_with(&place, &[]);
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

    /// Waits for the answer, and tells all there is to see where none comes.
    fn is_answered(&self, answer: &str, most: u64, what: &str) {
        let start = Instant::now();
        loop {
            let told = self.host.conversation(SESSION);
            if told.iter().any(|(_, text)| text == answer) {
                println!(
                    "{what}: answered after {:.1} s",
                    start.elapsed().as_secs_f64()
                );
                return;
            }
            if start.elapsed() > Duration::from_secs(most) {
                let row = self.row();
                let of = |name: &str| noted(&self.place, name).replace('\n', "; ");
                panic!(
                    "{what}: NO ANSWER within {most} s\nthe agent: {} (queued: {})\n\
                     Claude Code started: {}\nmessages that waited in it: {}\ntaken back: {}\n\
                     it ran: {}\nit skipped, as given before: {}\nthe chat: {:?}",
                    row["live_activity"],
                    row["queued_turn_count"],
                    of("launches"),
                    of("waits"),
                    of("taken-back"),
                    of("turns"),
                    of("skipped"),
                    told
                );
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// The owner writes more while a turn runs, the tool has not read it yet, and they press Stop:
/// the Host gives the waiting message its turn at once. It has to be answered.
#[test]
fn a_message_a_stop_took_back_is_answered() {
    let world = World::on("lane-again", SKIPS);
    world.released("one");
    world.holds("two");
    world.host.send(SESSION, "ask-again", "again");
    wait_for("the message to wait in Claude Code", || {
        noted(&world.place, "waits") == "ask-again\n"
    });
    world.host.post("/stop", json!({"session": SESSION}));
    world.is_answered("said-ask-again", 30, "the message after the Stop");
}

/// The same with two messages: the Host gives both to one turn, in the order they were sent.
#[test]
fn two_messages_a_stop_took_back_are_answered_together() {
    let world = World::on("lane-again-read", SKIPS);
    world.released("one");
    world.holds("two");
    for (word, id) in [("hold-three", "three"), ("ask-again", "again")] {
        world.host.send(SESSION, word, id);
    }
    wait_for("both to wait in Claude Code", || {
        noted(&world.place, "waits") == "hold-three\nask-again\n"
    });
    world.host.post("/stop", json!({"session": SESSION}));
    wait_for("both to be given again", || {
        let given = noted(&world.place, "given");
        given.lines().any(|line| line == "hold-three ask-again")
    });
    std::fs::write(world.place.root.join("release-three"), "").unwrap();
    world.is_answered("said-hold-three", 20, "the messages after the Stop");
}

/// A message of the owner's sent while Claude Code works by itself: answered once, and only then
/// is its turn over.
#[test]
fn a_message_during_work_between_turns_is_answered_once() {
    let world = World::on("lane-alone-message", SKIPS);
    std::fs::write(world.place.root.join("behind"), "server").unwrap();
    world.released("one");
    std::fs::write(world.place.root.join("by-itself"), "").unwrap();
    wait_for("it to work by itself", || {
        noted(&world.place, "alone") == "begins\n"
    });
    world.host.send(SESSION, "ask-meanwhile", "meanwhile");
    wait_for("the message to wait in Claude Code", || {
        noted(&world.place, "waits") == "ask-meanwhile\n"
    });
    std::thread::sleep(Duration::from_secs(1));
    assert_ne!(
        world.row()["live_activity"]["state"],
        "idle",
        "its turn runs"
    );
    std::fs::write(world.place.root.join("done-by-itself"), "").unwrap();
    world.is_answered("said-ask-meanwhile", 20, "the message sent meanwhile");
    wait_for("its turn to end", || {
        world.row()["live_activity"]["state"] == "idle"
    });
    std::thread::sleep(Duration::from_secs(1));
    let told = world.host.conversation(SESSION);
    println!("the chat: {told:?}");
    let answers = told
        .iter()
        .filter(|(_, text)| text == "said-ask-meanwhile")
        .count();
    assert_eq!(answers, 1);
    assert_eq!(noted(&world.place, "turns"), "hold-one\nask-meanwhile\n");
}
