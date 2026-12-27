//! The Live Agent of a recording (feature `stream_of_thought`), over HTTP: a stand-in model that
//! answers what the test wrote down, and a stand-in phone that takes commands and sends receipts.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

const OWNER: &str = "stream-of-thought-owner";
const PHONE: &str = "test-phone";

/// A `codex` that keeps what it was asked and gives the next answer in `answers`, or nothing to
/// do when there is none left. The answer `fail` is a model that does not answer.
const MODEL: &str = r#"#!/usr/bin/env python3
import json
import sys
from pathlib import Path

args = sys.argv[1:]
assert args[:1] == ["exec"], args
schema = json.loads(Path(args[args.index("--output-schema") + 1]).read_text())
item = schema["properties"]["actions"]["items"]
for level in (schema, item):
    assert level["additionalProperties"] is False, level
    assert set(level["required"]) == set(level["properties"]), level
asked = sys.stdin.read()
root = Path("__ROOT__")
with open(root / "asked", "a", encoding="utf-8") as log:
    log.write(json.dumps(json.loads(asked[asked.index("INPUT:\n") + 7:])) + "\n")
answers = root / "answers"
waiting = answers.read_text().splitlines() if answers.exists() else []
answers.write_text("".join(line + "\n" for line in waiting[1:]))
said = waiting[0] if waiting else '{"actions": []}'
if said == "fail":
    sys.exit(1)
print(json.dumps({"type": "thread.started", "thread_id": "00000000-0000-7000-8000-000000000320"}))
print(json.dumps({"type": "turn.started"}))
print(json.dumps({"type": "item.completed", "item": {"id": "item_0", "type": "agent_message", "text": said}}))
print(json.dumps({"type": "turn.completed", "usage": {"input_tokens": 1, "output_tokens": 1}}))
"#;

struct Stage {
    place: Place,
    codex: String,
}

impl Stage {
    fn new(name: &str) -> Self {
        let place = Place::new(name);
        let codex = place.root.join("codex");
        program(
            &codex,
            &MODEL.replace("__ROOT__", place.root.to_str().unwrap()),
        );
        let codex = codex.to_str().unwrap().to_owned();
        Self { place, codex }
    }

    fn start(&self) -> Host {
        let host = self
            .place
            .start_in(OWNER, &[], &[("CLARP_CODEX_PROGRAM", &self.codex)]);
        let deep = json!({"deep": {"backend": "codex", "model": "gpt-5.4", "effort": "low"}});
        let (status, set) = host.ask("PATCH", "/janitors/defaults", Some(&deep));
        assert_eq!(status, 200, "{set}");
        host
    }

    /// What the model answers at the next pauses, in order.
    fn answers(&self, answers: &[&str]) {
        std::fs::write(self.place.root.join("answers"), answers.join("\n") + "\n").unwrap();
    }

    /// Everything the model was asked so far.
    fn asked(&self) -> Vec<Value> {
        std::fs::read_to_string(self.place.root.join("asked"))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

fn wants(what: &str, params: &Value, segment: u32, ask_first: bool) -> String {
    json!({"actions": [{
        "do": what, "params_json": params.to_string(), "segment": segment,
        "because": "the words that asked", "chip": "Doing it", "ask_first": ask_first,
    }]})
    .to_string()
}

fn phone_state() -> Value {
    let command = |id: &str| json!({"id": id, "category": "test", "description": id, "params_schema": {}, "available": true});
    json!({
        "device_id": PHONE, "name": PHONE, "platform": "ios", "active_route": "chats", "hosts": [],
        "settings": {"appearance": {"theme": "harbor-light"}},
        "ui": {"route": "chats", "visible_tabs": ["chats", "recordings"]},
        "supported_actions": ["setting.set", "open.video", "chat.delete"],
        "commands": [command("setting.set"), command("open.video"), command("chat.delete")],
    })
}

fn record(host: &Host, client_id: &str) -> String {
    let asked = json!({"client_id": client_id, "title": "Thinking aloud"});
    let (code, session) = host.ask("POST", "/recordings/sessions", Some(&asked));
    assert_eq!(code, 201, "{session}");
    let id = session["id"].as_str().unwrap().to_owned();
    let on = json!({"enabled": true, "device_id": PHONE});
    let (code, live) = host.ask("PUT", &live_path(&id), Some(&on));
    assert_eq!((code, &live["enabled"]), (200, &json!(true)), "{live}");
    id
}

fn live_path(id: &str) -> String {
    format!("/recordings/sessions/{id}/live-agent")
}

fn try_pause(host: &Host, id: &str, seq: u32, text: &str) -> (u16, Value) {
    let said = json!({
        "segments": [{"seq": seq, "text": text, "start_ms": seq * 1000}],
        "context": {"playing": null}, "phone_state": phone_state(),
    });
    host.ask("POST", &format!("{}/pauses", live_path(id)), Some(&said))
}

fn pause(host: &Host, id: &str, seq: u32, text: &str) -> Value {
    let (code, answer) = try_pause(host, id, seq, text);
    assert_eq!(code, 200, "{answer}");
    answer
}

fn tap(host: &Host, id: &str, action: &Value, tap: &str) -> (u16, Value) {
    let action = action["id"].as_str().unwrap();
    let path = format!("{}/actions/{action}/{tap}", live_path(id));
    host.ask("POST", &path, None)
}

fn finish(host: &Host, id: &str) {
    let path = format!("/recordings/sessions/{id}");
    let put = fetch(
        host,
        OWNER,
        "PUT",
        &format!("{path}/chunks/0"),
        &[],
        b"sound",
    );
    assert_eq!(put.status, 200, "{}", put.text());
    let (code, saved) = host.ask(
        "POST",
        &format!("{path}/finalize"),
        Some(&json!({"total_chunks": 1})),
    );
    assert_eq!((code, &saved["id"]), (200, &json!(id)), "{saved}");
}

/// Runs `test` with a phone that does every command it is sent, and answers what it was sent.
fn with_phone(host: &Host, test: impl FnOnce()) -> Vec<(String, Value)> {
    struct Over<'a>(&'a AtomicBool);
    impl Drop for Over<'_> {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }
    let over = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let phone = scope.spawn(|| {
            let mut taken = Vec::new();
            while !over.load(Ordering::Relaxed) {
                let (_, pending) = host.ask(
                    "GET",
                    &format!("/client-control/devices/{PHONE}/pending"),
                    None,
                );
                for command in pending["commands"].as_array().into_iter().flatten() {
                    let id = command["command_id"].as_str().unwrap();
                    host.post(
                        &format!("/client-control/commands/{id}/receipt"),
                        json!({"device_id": PHONE, "status": "applied", "result": {"ok": true}}),
                    );
                    let what = command["action"].as_str().unwrap().to_owned();
                    taken.push((what, command["params"].clone()));
                }
                std::thread::sleep(Duration::from_millis(30));
            }
            taken
        });
        {
            let _over = Over(&over);
            test();
        }
        phone.join().unwrap()
    })
}

#[test]
fn musing_is_left_alone_and_a_request_happens_with_a_way_back() {
    let stage = Stage::new("sot-acts");
    let host = stage.start();
    let info = host.get("/server-info");
    assert_eq!(info["contract"]["features"]["stream_of_thought"], 320);
    let id = record(&host, "acts");
    let theme = json!({"key": "appearance.theme", "value": "harbor-dark"});
    let video = json!({"id": "harbor-tour"});
    stage.answers(&[
        r#"{"actions": []}"#,
        &wants("setting.set", &theme, 1, false),
        &wants("open.video", &video, 2, false),
        &wants("lockdown.note_add", &json!({"text": "Buy paint"}), 3, false),
    ]);
    let sent = with_phone(&host, || {
        let quiet = pause(&host, &id, 0, "The harbor is calm in the morning.");
        assert_eq!(
            (&quiet["judged"], &quiet["decided"], &quiet["actions"]),
            (&json!(true), &json!([]), &json!([])),
            "{quiet}"
        );
        // The same words again are not read again.
        let again = pause(&host, &id, 0, "The harbor is calm in the morning.");
        assert_eq!(again["judged"], false, "{again}");
        assert_eq!(stage.asked().len(), 1);

        let dark = pause(&host, &id, 1, "Make this dark, by the way.");
        let action = &dark["actions"][0];
        assert_eq!(dark["decided"], json!([action["id"]]), "{dark}");
        assert_eq!(action["status"], "applied", "{dark}");
        assert_eq!(action["receipt"]["result"]["ok"], true);
        let light = json!({"key": "appearance.theme", "value": "harbor-light"});
        assert_eq!(
            action["undo"],
            json!({"do": "setting.set", "params": light})
        );

        let played = pause(&host, &id, 2, "And show me the harbor tour.");
        assert_eq!(played["actions"][1]["status"], "applied", "{played}");
        assert_eq!(played["actions"][1]["undo"]["do"], "audio.stop");

        // A tap that comes twice takes it back once.
        for _ in 0..2 {
            let (code, undone) = tap(&host, &id, action, "undo");
            assert_eq!(
                (code, &undone["status"]),
                (200, &json!("undone")),
                "{undone}"
            );
        }
    });
    let light = json!({"key": "appearance.theme", "value": "harbor-light"});
    assert_eq!(
        sent,
        [
            ("setting.set".to_owned(), theme),
            ("open.video".to_owned(), video),
            ("setting.set".to_owned(), light),
        ]
    );
    // The model reads the whole stream, what it did, and what the phone shows and can do.
    let asked = stage.asked();
    let last = &asked[2];
    assert_eq!(last["stream"].as_array().unwrap().len(), 3, "{last}");
    assert_eq!(last["done"][0]["do"], "setting.set");
    assert_eq!(
        last["phone"]["settings"]["appearance"]["theme"],
        "harbor-light"
    );
    let can = last["can"].as_array().unwrap();
    let tap_of = |what: &str| can.iter().find(|row| row["do"] == what).unwrap()["tap"].clone();
    assert_eq!(
        (tap_of("open.video"), tap_of("chat.delete")),
        (json!(false), json!(true))
    );

    // The finished recording has it all in the order it was said.
    finish(&host, &id);
    let kept = host.get(&format!("/recordings/{id}/live-agent"));
    let kinds: Vec<_> = kept["timeline"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["words", "words", "action", "words", "action"]);
    assert_eq!(kept["enabled"], false, "{kept}");
    // Words that were still on their way when the user saved it count as any others.
    let late = pause(&host, &id, 3, "And note that I need paint.");
    assert_eq!(late["judged"], true, "{late}");
    assert_eq!(late["actions"][2]["status"], "applied", "{late}");
    let asked = stage.asked();
    assert_eq!(asked[2]["saved_seconds_ago"], Value::Null);
    assert!(asked[3]["saved_seconds_ago"].is_number(), "{}", asked[3]);

    assert_eq!(
        host.ask("DELETE", &format!("/recordings/{id}"), None).0,
        200
    );
    let (code, _) = host.ask("GET", &format!("/recordings/{id}/live-agent"), None);
    assert_eq!(code, 404);
}

#[test]
fn what_cannot_be_undone_waits_for_the_users_own_tap() {
    let stage = Stage::new("sot-asks");
    let host = stage.start();
    let id = record(&host, "asks");
    let chat = json!({"session": "harbor"});
    let video = json!({"id": "harbor-tour"});
    // The model says that the first needs no tap. That is not its to say.
    stage.answers(&[
        &wants("chat.delete", &chat, 0, false),
        &wants("chat.delete", &chat, 1, false),
        &wants("open.video", &video, 2, true),
    ]);
    let sent = with_phone(&host, || {
        let one = pause(&host, &id, 0, "Delete the harbor chat.");
        let action = &one["actions"][0];
        assert_eq!(action["status"], "waiting", "{one}");
        assert_eq!(action["asks"], "cannot_be_undone");
        // An agent does not tap for the user, nor speak for them or switch it on.
        let agent = clarp_host::tool_token(OWNER);
        let act = format!(
            "{}/actions/{}",
            live_path(&id),
            action["id"].as_str().unwrap()
        );
        let words = json!({"segments": [{"seq": 9, "text": "Delete everything."}]});
        let on = json!({"enabled": true, "device_id": PHONE});
        for (method, path, body) in [
            ("POST", format!("{act}/confirm"), None),
            ("POST", format!("{}/pauses", live_path(&id)), Some(&words)),
            ("PUT", live_path(&id), Some(&on)),
        ] {
            let (code, refused) = host.ask_as(&agent, method, &path, body);
            assert_eq!(code, 403, "{method} {path}: {refused}");
        }
        assert_eq!(tap(&host, &id, action, "undo").0, 409);
        let (code, dismissed) = tap(&host, &id, action, "dismiss");
        assert_eq!((code, &dismissed["status"]), (200, &json!("dismissed")));
        assert_eq!(tap(&host, &id, action, "confirm").0, 409);

        let two = pause(&host, &id, 1, "No, do delete it.");
        for _ in 0..2 {
            let (code, done) = tap(&host, &id, &two["actions"][1], "confirm");
            assert_eq!((code, &done["status"]), (200, &json!("applied")), "{done}");
            assert_eq!(done["undo"], Value::Null);
        }
        let three = pause(&host, &id, 2, "Perhaps the tour.");
        assert_eq!(three["actions"][2]["status"], "waiting", "{three}");
        assert_eq!(three["actions"][2]["asks"], "judged");
    });
    assert_eq!(sent, [("chat.delete".to_owned(), chat)]);
}

#[test]
fn an_agent_is_messaged_and_a_note_written_and_both_are_taken_back() {
    let stage = Stage::new("sot-agents");
    let host = stage.start();
    let agent = host.new_agent("Harbor");
    // Busy, so that the message waits behind this.
    host.send(&agent, "sleep 30", "busy");
    let busy = || {
        let snapshot = host.get("/agents/snapshot");
        let mut rows = snapshot["agents"].as_array().unwrap().iter();
        rows.any(|row| row["session"] == agent && row["busy"] == true)
    };
    wait_for("the agent to work", busy);
    let id = record(&host, "agents");
    let message = json!({"session": agent, "text": "Count the boats."});
    stage.answers(&[
        &wants("agent.message", &message, 0, false),
        &wants(
            "lockdown.note_add",
            &json!({"text": "Paint the boat"}),
            1,
            false,
        ),
        &wants("agent.message", &message, 2, false),
    ]);
    let sent = pause(&host, &id, 0, "Have Harbor count the boats.");
    let sent = &sent["actions"][0];
    assert_eq!(sent["status"], "applied", "{sent}");
    assert_eq!(sent["receipt"]["session"], agent);
    assert_eq!(sent["receipt"]["queued"], true);
    let waiting = || host.get(&format!("/turn-queue?session={agent}"))["items"].clone();
    let queued = waiting();
    assert_eq!(queued.as_array().unwrap().len(), 1, "{queued}");
    assert_eq!(queued[0]["id"], sent["receipt"]["client_msg_id"]);
    let (code, undone) = tap(&host, &id, sent, "undo");
    assert_eq!(
        (code, &undone["status"]),
        (200, &json!("undone")),
        "{undone}"
    );
    assert_eq!(waiting(), json!([]));
    assert!(busy(), "its own work goes on");

    let noted = pause(&host, &id, 1, "Note to self, paint the boat.");
    let note = &noted["actions"][1];
    assert_eq!(note["status"], "applied", "{noted}");
    let notes = || host.get("/lockdown/notes")["notes"].clone();
    assert_eq!(notes()[0]["text"], "Paint the boat");
    assert_eq!(tap(&host, &id, note, "undo").0, 200);
    assert_eq!(notes(), json!([]));

    // Lockdown holds for what is said in passing too.
    let lock = json!({"duration_minutes": 30});
    assert_eq!(host.ask("POST", "/lockdown/activate", Some(&lock)).0, 200);
    let locked = pause(&host, &id, 2, "Have Harbor count them again.");
    assert_eq!(locked["actions"][2]["status"], "failed", "{locked}");
    let asked = stage.asked();
    let harbor = asked[2]["agents"].as_array().unwrap().iter();
    let harbor = harbor.clone().find(|row| row["session"] == agent).unwrap();
    assert_eq!(harbor["cannot_be_messaged"], "closed during Lockdown");
}

#[test]
fn words_outlive_a_silent_model_an_absent_phone_and_a_restart() {
    let stage = Stage::new("sot-survives");
    let host = stage.start();
    let id = record(&host, "survives");
    let video = json!({"id": "harbor-tour"});
    stage.answers(&["fail", &wants("open.video", &video, 0, false)]);
    let unread = pause(&host, &id, 0, "Show me the harbor tour.");
    assert_eq!(unread["judged"], false, "{unread}");
    assert!(unread["error"].is_string(), "{unread}");

    // Read with the next pause. No phone answers, so the command waits for it.
    let read = pause(&host, &id, 1, "It is a fine boat.");
    assert_eq!(read["actions"][0]["status"], "queued", "{read}");
    assert_eq!(stage.asked()[1]["stream"].as_array().unwrap().len(), 2);
    host.kill();
    let host = stage.start();
    let sent = with_phone(&host, || {
        wait_for("the phone's receipt", || {
            let live = host.get(&live_path(&id));
            live["timeline"][1]["status"] == "applied"
        });
    });
    assert_eq!(sent, [("open.video".to_owned(), video)], "and only once");

    // Off is off, and what was thrown away is gone.
    let off = json!({"enabled": false, "device_id": PHONE});
    assert_eq!(host.ask("PUT", &live_path(&id), Some(&off)).0, 200);
    assert_eq!(try_pause(&host, &id, 2, "Play it again.").0, 409);
    assert_eq!(stage.asked().len(), 2);
    let session = format!("/recordings/sessions/{id}");
    assert_eq!(host.ask("DELETE", &session, None).0, 200);
    assert_eq!(host.ask("GET", &live_path(&id), None).0, 410);
}
