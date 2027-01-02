//! What the front desk of a casual chat is given, and what the Host does with what it decides:
//! the failures of 23 December 2026, each with a front desk that decides just what it did then.

use super::*;

/// Both the front desk and its worker. The front desk (a session that may only read) answers with
/// what `decisions.json` has for the message, for `progress`, or for `outcome` of a stop, and
/// keeps what it was given. Of a list it takes one each time it is asked. The worker plays the
/// steps of `plan.json` for this start of it, and keeps what it was asked.
pub(super) const CODEX: &str = r#"#!/usr/bin/env python3
import json, os, pathlib, signal, sys, time

root = pathlib.Path(__file__).resolve().parent
if "exec" not in sys.argv:
    sys.exit(0)
prompt = sys.stdin.read()

def say(value):
    print(json.dumps(value), flush=True)

def note(name, value):
    with (root / name).open("a") as log:
        log.write(json.dumps(value) + "\n")

def answer(text, ident="item_0"):
    say({"type": "item.completed", "item": {"id": ident, "type": "agent_message", "text": text}})

usage = {"input_tokens": 1, "cached_input_tokens": 0, "output_tokens": 1, "reasoning_output_tokens": 0}
if "read-only" in sys.argv:
    given = json.JSONDecoder().raw_decode(prompt[prompt.index('{"incoming"'):])[0]
    incoming = given["incoming"]
    name = {"progress_check": "progress", "stop_outcome": "outcome"}.get(
        incoming["event"], incoming.get("client_msg_id", "").removeprefix("u-"))
    before = root / f"asked-{name}"
    asked = len(before.read_text()) if before.exists() else 0
    decided = json.loads((root / "decisions.json").read_text()).get(name)
    note("given.jsonl", {**given, "args": sys.argv[1:]})
    if decided is None:
        sys.exit(1)
    with before.open("a") as count:
        count.write(".")
    if isinstance(decided, list):
        decided = decided[min(asked, len(decided) - 1)]
    held = decided.pop("until", None)
    while held and not (root / held).exists():
        time.sleep(0.02)
    say({"type": "thread.started", "thread_id": "00000000-0000-7000-8000-00000000c0de"})
    say({"type": "turn.started"})
    answer(json.dumps(decided))
    say({"type": "turn.completed", "usage": usage})
    sys.exit(0)

count = root / "starts"
start = int(count.read_text()) if count.exists() else 0
count.write_text(str(start + 1))
plan = json.loads((root / "plan.json").read_text())

def stopped(*_):
    if (root / "slow-to-stop").exists():
        for _ in range(500):
            if (root / "let-go").exists():
                break
            time.sleep(0.02)
    note("worker.jsonl", {"start": start, "event": "stopped"})
    sys.exit(0)

signal.signal(signal.SIGTERM, stopped)
note("worker.jsonl", {"start": start, "event": "began", "prompt": prompt,
                      "turn": os.environ.get("CLARP_PROVIDER_TURN", "")})
say({"type": "thread.started", "thread_id": "00000000-0000-7000-8000-000000000523"})
say({"type": "turn.started"})
for n, (kind, what) in enumerate(plan[start] if start < len(plan) else [["say", "Done."]]):
    ident = f"item_{start}_{n}"
    if kind == "say":
        answer(what, ident)
    elif kind == "tools":
        for one in range(what):
            call = {"id": f"{ident}_{one}", "type": "command_execution", "command": f"cat part-{one}"}
            say({"type": "item.started", "item": {**call, "status": "in_progress"}})
            say({"type": "item.completed", "item": {**call, "aggregated_output": "ok", "exit_code": 0, "status": "completed"}})
    elif kind == "fails":
        call = {"id": ident, "type": "command_execution", "command": "sqlite3 log.db"}
        say({"type": "item.started", "item": {**call, "status": "in_progress"}})
        say({"type": "item.completed", "item": {**call, "aggregated_output": what, "exit_code": 1, "status": "failed"}})
    elif kind == "until":
        for _ in range(1500):
            if (root / what).exists():
                break
            time.sleep(0.02)
    elif kind == "edit":
        note("worker.jsonl", {"start": start, "event": "edited"})
say({"type": "turn.completed", "usage": usage})
note("worker.jsonl", {"start": start, "event": "ended"})
"#;

pub(super) const SESSION: &str = "shop";

pub(super) struct Desk {
    place: Place,
    pub(super) host: Host,
}

impl Desk {
    pub(super) fn new(name: &str, plan: Value, decisions: Value, progress_ms: &str) -> Self {
        Self::patient(name, plan, decisions, progress_ms, "60000")
    }

    /// `patience_ms`: how long the front desk asks an agent again that cannot answer.
    pub(super) fn patient(
        name: &str,
        plan: Value,
        decisions: Value,
        progress_ms: &str,
        patience_ms: &str,
    ) -> Self {
        let place = Place::new(name);
        program(&place.root.join("codex"), CODEX);
        std::fs::write(place.root.join("plan.json"), plan.to_string()).unwrap();
        std::fs::write(place.root.join("decisions.json"), decisions.to_string()).unwrap();
        let host = Self::host(&place, progress_ms, patience_ms);
        for (name, session) in [("Shop", SESSION), ("Boss", "boss")] {
            host.post(
                "/agents",
                json!({"name": name, "session": session, "backend": "codex"}),
            );
        }
        let desk = Self { place, host };
        desk.is_read_in("casual");
        desk
    }

    fn host(place: &Place, progress_ms: &str, patience_ms: &str) -> Host {
        let codex = place.root.join("codex");
        place.start_in(
            "",
            &[],
            &[
                ("CLARP_CODEX_PROGRAM", codex.to_str().unwrap()),
                ("CLARP_CASUAL_PROGRESS_INTERVAL_MS", progress_ms),
                ("CLARP_CASUAL_AGENT_PATIENCE_MS", patience_ms),
            ],
        )
    }

    /// The Host is gone at once, and another starts in its place.
    pub(super) fn restarted(self) -> Self {
        let Self { place, host } = self;
        host.kill();
        let host = Self::host(&place, "600000", "60000");
        Self { place, host }
    }

    pub(super) fn is_read_in(&self, view: &str) {
        self.host.post(
            "/agent-chat-view",
            json!({"session": SESSION, "chat_view": view}),
        );
    }

    pub(super) fn lines(&self, name: &str) -> Vec<Value> {
        std::fs::read_to_string(self.place.root.join(name))
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    /// What the worker was asked, in the order it read it.
    pub(super) fn prompts(&self) -> Vec<String> {
        self.lines("worker.jsonl")
            .iter()
            .filter_map(|line| line["prompt"].as_str().map(str::to_owned))
            .collect()
    }

    pub(super) fn began(&self, starts: usize) {
        wait_for("the worker's start", || self.prompts().len() >= starts);
    }

    pub(super) fn worker_did(&self, start: u64, event: &str) -> bool {
        self.lines("worker.jsonl")
            .iter()
            .any(|line| line["start"] == start && line["event"] == event)
    }

    pub(super) fn touch(&self, name: &str) {
        std::fs::write(self.place.root.join(name), []).unwrap();
    }

    /// What the agent's log is opened with beside the Host, to have it fail.
    pub(super) fn log(&self) -> rusqlite::Connection {
        let agents = std::fs::read_dir(self.place.root.join("data/agents")).unwrap();
        let shop = agents
            .map(|dir| dir.unwrap().path().join("log.db"))
            .filter(|path| path.exists())
            .find_map(|path| {
                let log = rusqlite::Connection::open(path).unwrap();
                log.busy_timeout(std::time::Duration::from_secs(10))
                    .unwrap();
                let asked = "SELECT count(*) FROM item WHERE key = 'u-ask'";
                let mine: i64 = log.query_row(asked, [], |row| row.get(0)).unwrap();
                (mine > 0).then_some(log)
            });
        shop.expect("the log of the agent that was sent `ask`")
    }

    pub(super) fn settled(&self) {
        wait_for("the agent to be done", || {
            self.host.state(SESSION) == "done"
        });
    }

    /// The chat as the user's app draws it.
    pub(super) fn chat(&self) -> Vec<(String, String)> {
        self.host
            .get(&format!("/log?session={SESSION}&view=casual&limit=200"))["turns"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                (
                    row["id"].as_str().unwrap_or_default().to_owned(),
                    row["text"].as_str().unwrap_or_default().to_owned(),
                )
            })
            .collect()
    }

    pub(super) fn reply(&self, to: &str) -> String {
        self.reply_under(&format!("director-u-{to}"))
    }

    pub(super) fn reply_under(&self, id: &str) -> String {
        wait_for("the front desk's reply", || {
            self.chat().iter().any(|(row, _)| *row == id)
        });
        let chat = self.chat();
        chat.into_iter().find(|(row, _)| *row == id).unwrap().1
    }

    /// What the front desk was given with this message.
    pub(super) fn given(&self, to: &str) -> Value {
        let id = format!("u-{to}");
        self.lines("given.jsonl")
            .into_iter()
            .find(|given| given["incoming"]["client_msg_id"] == id.as_str())
            .unwrap()["snapshot"]
            .clone()
    }

    pub(super) fn boss_says(&self, text: &str) {
        self.host.post(
            "/send",
            json!({"session": SESSION, "text": text, "client_msg_id": "from-boss",
                   "origin": "agent", "sender": "boss"}),
        );
    }
}

fn chosen(act: &str, when: Option<&str>, say: &str) -> Value {
    json!({"means": "", "do": act, "when": when, "take_back": [], "say": say})
}

pub(super) fn replies(say: &str) -> Value {
    chosen("reply", None, say)
}

/// `when`: `now` or `after_the_turn`.
pub(super) fn hands_on(when: &str, say: &str) -> Value {
    chosen("hand_over", Some(when), say)
}

pub(super) fn stops(say: &str) -> Value {
    chosen("stop", None, say)
}

/// The same choice, with something more in it.
pub(super) fn with(mut choice: Value, name: &str, value: Value) -> Value {
    choice[name] = value;
    choice
}

pub(super) const LATER: &str = "Sure, right after this.";

pub(super) fn later() -> Value {
    hands_on("after_the_turn", LATER)
}

#[test]
fn a_correction_stops_the_worker_before_it_edits_and_keeps_what_was_asked_before() {
    let desk = Desk::new(
        "casual-correction",
        json!([
            [
                ["tools", 3],
                ["until", "edit-now"],
                ["edit", ""],
                ["say", "Pushed."]
            ],
            [["say", "Looked at the screenshot."]],
        ]),
        json!({
            "later": later(),
            "oops": stops("Stopped. Looking at your screenshot."),
        }),
        "600000",
    );
    desk.host
        .send(SESSION, "Remove the icon on the right", "ask");
    desk.began(1);
    desk.host.send(SESSION, "and then the changelog", "later");
    desk.reply("later");
    desk.host.send(SESSION, "Oops /srv/shot.jpg", "oops");
    desk.began(2);
    desk.touch("edit-now");
    desk.settled();

    assert!(desk.worker_did(0, "stopped"));
    assert!(!desk.worker_did(0, "edited"));
    let prompts = desk.prompts();
    assert_eq!(
        prompts.len(),
        2,
        "one start takes all that waits: {prompts:?}"
    );
    let told = &prompts[1];
    assert!(told.contains("Remove the icon on the right [you were stopped before"));
    assert!(
        told.rfind("and then the changelog").unwrap() < told.rfind("Oops /srv/shot.jpg").unwrap(),
        "what was asked before the correction is read before it: {told}"
    );
    assert_eq!(desk.reply("oops"), "Stopped. Looking at your screenshot.");
    assert!(
        !desk
            .chat()
            .iter()
            .any(|(id, _)| id.starts_with("director-work-")),
        "a handover is no second message of the user's"
    );
}

#[test]
fn a_question_handed_over_is_the_workers_and_a_silent_front_desk_loses_nothing() {
    let desk = Desk::new(
        "casual-unverified",
        json!([
            [["until", "finish"], ["say", "Tidy."]],
            [["say", "It is a plain algorithm."]],
        ]),
        json!({
            "how": hands_on("after_the_turn", "I'll find out."),
            "thanks": replies("Any time!"),
        }),
        "600000",
    );
    desk.host.send(SESSION, "Tidy the header", "ask");
    desk.began(1);
    let question = "How does it silently pull? A LLM?";
    desk.host.send(SESSION, question, "how");
    assert_eq!(desk.reply("how"), "I'll find out.");
    desk.host.send(SESSION, "thanks", "thanks");
    assert_eq!(desk.reply("thanks"), "Any time!");
    // Where the front desk fails the message waits for the worker, and nothing is made up.
    desk.host.send(SESSION, "WHAT IS GOING ON", "broken");
    wait_for("both to wait", || {
        let queue = desk.host.get(&format!("/turn-queue?session={SESSION}"));
        queue["items"].as_array().unwrap().len() == 2
    });
    assert!(!desk.worker_did(0, "stopped"));
    desk.touch("finish");
    wait_for("the question at the worker", || {
        let read = desk.prompts().join("\n");
        read.contains(question) && read.contains("WHAT IS GOING ON")
    });
    desk.settled();
    assert!(
        desk.chat()
            .iter()
            .any(|(_, text)| text == "It is a plain algorithm.")
    );
    let said = desk.chat().into_iter();
    let said = said.filter(|(id, _)| id.starts_with("director-")).count();
    assert_eq!(
        said,
        2,
        "no words but the front desk's own: {:?}",
        desk.chat()
    );
}

/// An agent makes a link where its user wrote to it in this turn, and they did: the front desk took
/// their words while it was at work, and handed them on.
#[test]
fn what_the_front_desk_hands_on_is_still_the_word_of_the_user() {
    let desk = Desk::new(
        "casual-whose-word",
        json!([[["until", "finish"]], [["until", "tried"]]]),
        json!({"share": later()}),
        "600000",
    );
    let trip = json!({"session": SESSION, "type": "document", "title": "Our trip",
        "payload": {"content": "Made up."}});
    let (status, trip) = desk.host.ask("POST", "/artifacts", Some(&trip));
    assert_eq!(status, 201, "{trip}");
    let trip = trip["artifact"]["artifact_id"].clone();
    desk.host.send(SESSION, "Tidy the header", "ask");
    desk.began(1);
    desk.host.send(SESSION, "Then share our trip", "share");
    assert_eq!(desk.reply("share"), LATER);
    desk.touch("finish");
    desk.began(2);
    let turn = desk.lines("worker.jsonl").pop().unwrap()["turn"].clone();
    let asked = json!({"tool": "pod-agent-artifacts", "argv": ["link", trip],
        "env": {"CLARP_PROVIDER_TURN": turn}});
    let tried = desk.host.post("/tools/run", asked).to_string();
    desk.touch("tried");
    // No server for links is set up here, which it is told only once it may make one.
    assert!(tried.contains("is not set up on this computer"), "{tried}");
    desk.settled();
}

#[test]
fn an_answer_that_comes_after_the_turn_is_the_workers_to_give_in_casual_view_too() {
    let desk = Desk::new(
        "casual-late",
        json!([
            [["until", "finish"], ["say", "It was full."]],
            [["say", "Yes, since Monday."]]
        ]),
        json!({"late": with(replies("Maybe."), "until", json!("decide"))}),
        "600000",
    );
    desk.host.send(SESSION, "Why did the export fail?", "ask");
    desk.began(1);
    desk.host.send(SESSION, "Since when?", "late");
    wait_for("the front desk to read it", || {
        !desk.lines("given.jsonl").is_empty()
    });
    desk.touch("finish");
    desk.settled();
    desk.touch("decide");
    desk.began(2);
    desk.settled();
    let chat: Vec<String> = desk.chat().into_iter().map(|(_, text)| text).collect();
    assert!(!chat.contains(&"Maybe.".to_owned()), "{chat:?}");
    assert_eq!(chat.last().unwrap(), "Yes, since Monday.", "{chat:?}");
}

#[test]
fn the_front_desk_reads_the_chat_the_user_sees_and_unshown_words_apart_from_it() {
    let desk = Desk::new(
        "casual-snapshot",
        json!([
            [["tools", 2], ["say", "ANSWER: errors fell from 31% to 9%."]],
            [["say", "Lock released."]],
            [
                ["say", "UNSHOWN: found the cause."],
                ["tools", 40],
                ["until", "finish"],
                ["say", "Tidy."]
            ],
        ]),
        json!({
            "what": replies("From 31% to 9%."),
            "later": later(),
            "again": replies("Yes."),
        }),
        "600000",
    );
    desk.host.send(SESSION, "Did the lab run?", "lab");
    desk.began(1);
    desk.settled();
    desk.boss_says("HIDDEN: release your lock.");
    desk.began(2);
    desk.settled();
    desk.host.send(SESSION, "Tidy the header", "tidy");
    desk.began(3);
    wait_for("the worker's forty tools", || {
        desk.host.get(&format!("/log?session={SESSION}&limit=200"))["turns"]
            .to_string()
            .contains("part-39")
    });
    desk.host.send(SESSION, "what was the error rate?", "what");
    desk.reply("what");
    desk.host.send(SESSION, "then the changelog", "later");
    desk.reply("later");
    desk.host.send(SESSION, "is it noted?", "again");
    desk.reply("again");

    let snapshot = desk.given("what");
    let chat = snapshot["published_chat_turns"].as_array().unwrap();
    let texts: Vec<&str> = chat.iter().map(|t| t["text"].as_str().unwrap()).collect();
    assert_eq!(
        texts,
        [
            "Did the lab run?",
            "ANSWER: errors fell from 31% to 9%.",
            "Tidy the header",
            "what was the error rate?",
        ]
    );
    let worker = &snapshot["worker"];
    assert_eq!(worker["for_the_chat"], true);
    assert_eq!(worker["active_brief"], "Tidy the header");
    assert_eq!(
        worker["in_flight_worker_commentary"],
        json!(["UNSHOWN: found the cause."])
    );
    assert_eq!(worker["recent_tools"].as_array().unwrap().len(), 40);

    let later = desk.given("again");
    assert_eq!(
        later["worker"]["queued_requests"],
        json!([{"id": "u-later", "text": "then the changelog"}])
    );
    let shown = later["published_chat_turns"].to_string();
    assert!(
        shown.contains("From 31% to 9%."),
        "its own replies are the chat"
    );
    assert_eq!(shown.matches("then the changelog").count(), 1, "{shown}");
    assert!(shown.contains(r#""became":"waiting""#), "{shown}");
    assert!(!shown.contains("HIDDEN"), "{shown}");
    desk.touch("finish");
    desk.settled();

    // It is asked of a copy of the agent's own session, which may only read and is not kept.
    let asked = desk.lines("given.jsonl")[0]["args"].clone();
    let args: Vec<&str> = asked
        .as_array()
        .unwrap()
        .iter()
        .map(|arg| arg.as_str().unwrap())
        .collect();
    let copy = args.iter().position(|arg| *arg == "fork").unwrap();
    assert_eq!(args[copy + 1], "00000000-0000-7000-8000-000000000523");
    assert!(args.contains(&"--ephemeral"), "{args:?}");
    assert!(!args.iter().any(|arg| arg.contains("bypass")), "{args:?}");
}

#[test]
fn what_the_front_desk_queued_first_runs_first_after_a_stop_and_before_other_agents() {
    let desk = Desk::new(
        "casual-order",
        json!([[["until", "finish"], ["say", "First."]]]),
        json!({
            "alpha": later(),
            "bravo": later(),
        }),
        "600000",
    );
    desk.host.send(SESSION, "Write the report", "first");
    desk.began(1);
    desk.boss_says("HIDDEN: rebase.");
    desk.host
        .send(SESSION, "then the ALPHA screenshot", "alpha");
    desk.reply("alpha");
    desk.host.post("/stop", json!({"session": SESSION}));
    wait_for("the stopped turn to be gone", || {
        desk.worker_did(0, "stopped")
    });
    desk.host.send(SESSION, "remove the BRAVO icon", "bravo");
    let read = || desk.prompts().join("\n");
    wait_for("all three to be read", || {
        ["ALPHA", "BRAVO", "HIDDEN"]
            .iter()
            .all(|word| read().contains(word))
    });
    let read = read();
    assert!(read.find("ALPHA") < read.find("BRAVO"), "{read}");
    assert!(read.find("ALPHA") < read.find("HIDDEN"), "{read}");
}

#[test]
fn a_question_does_not_wait_out_another_agents_hidden_turn_nor_hear_of_it() {
    let desk = Desk::new(
        "casual-hidden-turn",
        json!([
            [
                ["say", "Releasing the lock."],
                ["tools", 2],
                ["until", "finish"],
                ["say", "Released."]
            ],
            [["say", "It lost the last row."]],
        ]),
        json!({
            "why": hands_on("after_the_turn", "I'll find out."),
            "progress": {"do": "tell", "say": "The lock is released.", "look_again_in_secs": 0},
        }),
        "100",
    );
    desk.boss_says("HIDDEN: release your lock.");
    desk.began(1);
    desk.host
        .send(SESSION, "why did the importer lose a row?", "why");
    // Nothing lets the hidden turn finish: it makes way.
    wait_for("the question at the worker", || {
        desk.prompts()
            .iter()
            .any(|p| p.contains("why did the importer lose a row?"))
    });
    let snapshot = desk.given("why");
    assert_eq!(snapshot["worker"]["for_the_chat"], false);
    assert!(!snapshot.to_string().contains("HIDDEN"));
    assert!(!snapshot.to_string().contains("Releasing the lock"));
    desk.touch("finish");
    wait_for("the answer in the chat", || {
        desk.chat()
            .iter()
            .any(|(_, text)| text == "It lost the last row.")
    });
    assert!(
        !desk
            .chat()
            .iter()
            .any(|(id, _)| id.starts_with("director-progress-1-")),
        "the hidden turn's progress is not the user's news"
    );
}

#[test]
fn a_front_desk_with_nothing_to_tell_is_silent_and_says_when_it_looks_again() {
    let quiet = |secs: u64| json!({"do": "silent", "say": null, "look_again_in_secs": secs});
    let desk = Desk::new(
        "casual-looking",
        json!([[
            ["fails", "no such table: messages"],
            ["until", "finish"],
            ["say", "Found it."]
        ]]),
        json!({"progress": [quiet(0), quiet(3_600)]}),
        "100",
    );
    desk.host.send(SESSION, "Find out why", "why");
    wait_for("two looks at the work", || {
        desk.lines("given.jsonl").len() == 2
    });
    // What went wrong on the way is not kept from it, nor from the user by anyone else.
    let second = &desk.lines("given.jsonl")[1]["snapshot"];
    assert!(second.to_string().contains("no such table"), "{second}");
    std::thread::sleep(std::time::Duration::from_millis(700));
    assert_eq!(desk.lines("given.jsonl").len(), 2, "it said in an hour");
    assert_eq!(desk.chat().len(), 1);
    desk.touch("finish");
    desk.settled();
}

#[test]
fn a_stop_that_came_too_late_is_never_said_to_have_been_one() {
    let desk = Desk::new(
        "casual-stop-too-late",
        json!([
            [["until", "finish"], ["say", "Pushed."]],
            [["until", "put-back"], ["say", "Put it back."]],
            [["until", "finish-2"], ["say", "Pushed again."]],
            [["say", "Put that back too."]]
        ]),
        json!({
            "oops": with(stops("Stopped it in time."), "until", json!("decide")),
            "oops-2": with(stops("Stopped it in time."), "until", json!("decide-2")),
            "outcome": [
                {"say": "It was pushed already. I'm putting it back."},
                {"say": "Never said.", "until": "never"},
            ],
        }),
        "600000",
    );
    desk.host.send(SESSION, "Remove the icon", "ask");
    desk.began(1);
    desk.host.send(SESSION, "Oops, not that one", "oops");
    wait_for("the front desk to read it", || {
        desk.lines("given.jsonl").len() == 1
    });
    desk.touch("finish");
    wait_for("the work to be over", || {
        desk.chat().iter().any(|(_, text)| text == "Pushed.")
    });
    desk.touch("decide");
    assert_eq!(
        desk.reply("oops"),
        "It was pushed already. I'm putting it back."
    );
    let asked = desk.lines("given.jsonl")[1]["incoming"].to_string();
    assert!(asked.contains("Nothing was stopped"), "{asked}");
    desk.began(2);
    desk.touch("put-back");
    desk.settled();
    assert!(!desk.worker_did(0, "stopped"));

    // The worker is done with it before the front desk has its words: they come too late.
    let heard = desk.host.listen();
    desk.host.send(SESSION, "Push it again", "ask-2");
    desk.began(3);
    desk.host.send(SESSION, "Oops, once more", "oops-2");
    wait_for("the front desk to read it", || {
        desk.lines("given.jsonl").len() == 3
    });
    desk.touch("finish-2");
    wait_for("the work to be over", || {
        desk.chat().iter().any(|(_, text)| text == "Pushed again.")
    });
    desk.touch("decide-2");
    wait_for("the worker's answer", || {
        desk.chat()
            .iter()
            .any(|(_, text)| text == "Put that back too.")
    });
    desk.settled();
    wait_for("the front desk to be asked how it went", || {
        desk.lines("given.jsonl").len() == 4
    });
    desk.touch("never");
    wait_for("its words to be dropped", || {
        let heard = heard.lock().unwrap();
        heard
            .iter()
            .any(|event| event["decision"] == "stop_words_dropped")
    });
    let late = desk
        .chat()
        .into_iter()
        .any(|(id, _)| id == "director-u-oops-2");
    assert!(!late, "{:?}", desk.chat());
}

/// What a Claude Code stand-in answers when it is a copy that is only asked, as [`CODEX`] does. It
/// stands where `FRONT_DESK` is in the script.
const CLAUDE_FRONT_DESK: &str = r#"
if "--no-session-persistence" in sys.argv:
    assert "--fork-session" in sys.argv and "PreToolUse" in sys.argv[sys.argv.index("--settings") + 1]
    asked = json.loads(sys.stdin.readline())["message"]["content"][0]["text"]
    given = json.JSONDecoder().raw_decode(asked[asked.index('{"incoming"'):])[0]
    name = given["incoming"].get("client_msg_id", "progress").removeprefix("u-")
    with (root / "given.jsonl").open("a") as log:
        log.write(json.dumps(given) + "\n")
    decided = json.loads((root / "decisions.json").read_text())[name]
    if isinstance(decided, list):
        decided = decided[min(len(given.get("not_carried_out", [])), len(decided) - 1)]
    say("system", subtype="init")
    say("assistant", message={"id": "msg_desk", "role": "assistant",
        "content": [{"type": "text", "text": json.dumps(decided)}]})
    say("result", subtype="success", is_error=False, result=json.dumps(decided))
    raise SystemExit(0)
"#;

/// A stand-in for Claude Code that also answers for the front desk.
pub(super) fn with_front_desk(claude: &str) -> String {
    claude.replace("FRONT_DESK\n", CLAUDE_FRONT_DESK)
}

/// A Claude Code stand-in whose running turn reads one more message on its input.
const CLAUDE: &str = r#"#!/usr/bin/env python3
import json, pathlib, signal, sys

# Never left behind by a test that sends no more words.
signal.alarm(60)
if "--version" in sys.argv:
    print("2.1.321 (Claude Code)")
    raise SystemExit(0)
root = pathlib.Path(__file__).resolve().parent
flag = "--resume" if "--resume" in sys.argv else "--session-id"
session = sys.argv[sys.argv.index(flag) + 1]

def say(kind, **fields):
    print(json.dumps({"type": kind, "session_id": session, **fields}), flush=True)

FRONT_DESK
def prompt():
    record = json.loads(sys.stdin.readline())
    return record["uuid"], record["message"]["content"][0]["text"]

uid, _ = prompt()
say("system", subtype="init")
say("user", isReplay=True, uuid=uid, message={"role": "user", "content": []})
say("assistant", message={"id": "msg_work", "role": "assistant",
    "content": [{"type": "text", "text": "Working."}]})
(root / "working").touch()
steered, words = prompt()
# Named only once it is whole: the test reads it as soon as it is there.
(root / "steered.part").write_text(words)
(root / "steered.part").rename(root / "steered")
say("user", isReplay=True, uuid=steered, message={"role": "user", "content": []})
say("assistant", message={"id": "msg_done", "role": "assistant",
    "content": [{"type": "text", "text": "Both done."}]})
say("result", subtype="success", is_error=False, result="Both done.",
    user_message_uuids=[uid, steered])
"#;

/// A chat whose worker takes words while it runs, at work on its first message.
pub(super) fn steerable(name: &str, view: &str, decisions: Value) -> (Place, Host) {
    let place = Place::new(name);
    let claude = place.root.join("claude");
    program(&claude, &with_front_desk(CLAUDE));
    std::fs::write(place.root.join("decisions.json"), decisions.to_string()).unwrap();
    let home = place.root.join("home");
    let host = place.start_in(
        "",
        &[],
        &[
            ("HOME", home.to_str().unwrap()),
            ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
        ],
    );
    host.post(
        "/agents",
        json!({"name": "Shop", "session": SESSION, "backend": "claude"}),
    );
    host.post(
        "/agent-chat-view",
        json!({"session": SESSION, "chat_view": view}),
    );
    host.send(SESSION, "Tidy the header", "ask");
    wait_for("the worker at work", || place.root.join("working").exists());
    // The tool is at work a moment before the Host has read that it is, and only then can its
    // turn take more words.
    wait_for("the running turn to take words", || {
        host.get(&format!("/turn-queue?session={SESSION}"))["steerable"] == true
    });
    (place, host)
}

#[test]
fn a_steer_is_read_into_the_running_turn_with_what_was_said_in_its_name() {
    let decisions = json!({"too": hands_on("now", LATER)});
    let (place, host) = steerable("casual-steer", "casual", decisions);
    host.send(SESSION, "and the README", "too");
    wait_for("the message read into the turn", || {
        place.root.join("steered").exists()
    });
    let steered = std::fs::read_to_string(place.root.join("steered")).unwrap();
    assert!(steered.ends_with("and the README"), "{steered}");
    assert!(
        steered.contains("said to the user in your name: Sure, right after this."),
        "{steered}"
    );
    assert!(
        !steered.contains("Tidy the header"),
        "its own turn knows it"
    );
    wait_for("the turn to end", || host.state(SESSION) == "done");
    let chat = host.get(&format!("/log?session={SESSION}&view=casual&limit=50"))["turns"].clone();
    let texts: Vec<&str> = chat
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["text"].as_str().unwrap_or_default())
        .collect();
    assert!(texts.contains(&"Both done."), "{texts:?}");
    let shown = texts.iter().filter(|text| **text == "and the README");
    assert_eq!(shown.count(), 1, "{texts:?}");
}

#[test]
fn a_front_desk_that_wants_what_cannot_be_is_told_why_and_chooses_again() {
    let decisions = json!({
        "later": later(),
        "too": [hands_on("now", "Adding it right now."),
                hands_on("after_the_turn", "Next, after the changelog.")],
    });
    let (place, host) = steerable("casual-steer-behind", "casual", decisions);
    let reply = |to: &str| {
        let id = format!("director-u-{to}");
        let mut said = String::new();
        wait_for("the front desk's reply", || {
            let chat = host.get(&format!("/log?session={SESSION}&view=casual&limit=50"));
            let rows = chat["turns"].as_array().unwrap();
            let row = rows.iter().find(|row| row["id"] == id.as_str());
            said = row
                .map_or("", |row| row["text"].as_str().unwrap())
                .to_owned();
            row.is_some()
        });
        said
    };
    host.send(SESSION, "then the changelog", "later");
    reply("later");
    let waiting = || {
        let queue = host.get(&format!("/turn-queue?session={SESSION}"));
        queue["items"].as_array().unwrap().len()
    };
    wait_for("the changelog to wait", || waiting() == 1);
    host.send(SESSION, "and the README", "too");
    assert_eq!(reply("too"), "Next, after the changelog.");
    let given = std::fs::read_to_string(place.root.join("given.jsonl")).unwrap();
    let last = given.lines().last().unwrap();
    assert!(
        last.contains("You chose `hand_over`. The running turn reads no more"),
        "{last}"
    );
    wait_for("both to wait", || waiting() == 2);
    assert!(!place.root.join("steered").exists());
}
