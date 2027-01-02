//! The Live Agent of a recording (feature `stream_of_thought`), over HTTP: a stand-in model that
//! answers what the test wrote down, and a stand-in phone that takes commands and sends receipts.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

const OWNER: &str = "stream-of-thought-owner";
const PHONE: &str = "test-phone";

/// A `codex` that keeps what it was asked and gives the next answer in `answers`, or nothing to
/// do when there is none left. The answer `fail` is a model that does not answer, and while there
/// is a file `hold` it is still reading. As the model that listens it keeps what it heard in
/// `heard`, wakes the other unless the next line of `wakes` says otherwise, and has `hold-listener`.
const MODEL: &str = r#"#!/usr/bin/env python3
import json
import sys
import time
from pathlib import Path

args = sys.argv[1:]
assert args[:1] == ["exec"], args
schema = json.loads(Path(args[args.index("--output-schema") + 1]).read_text())
listens = "wake" in schema["properties"]
for level in (schema,) if listens else (schema, schema["properties"]["actions"]["items"]):
    assert level["additionalProperties"] is False, level
    assert set(level["required"]) == set(level["properties"]), level
asked = sys.stdin.read()
root = Path("__ROOT__")
with open(root / ("heard" if listens else "asked"), "a", encoding="utf-8") as log:
    log.write(json.dumps(json.loads(asked[asked.index("INPUT:\n") + 7:])) + "\n")
given = {key: json.loads(value) for key, _, value in (arg.partition("=") for arg in args) if value.startswith('"')}
with open(root / ("listened" if listens else "ran"), "a", encoding="utf-8") as log:
    told = Path(given["model_instructions_file"]).read_text(encoding="utf-8").strip()
    ran = {"model": args[args.index("--model") + 1], "effort": given.get("model_reasoning_effort", "")}
    log.write(json.dumps({**ran, "instructions": told}) + "\n")
while (root / ("hold-listener" if listens else "hold")).exists():
    time.sleep(0.02)
answers = root / ("wakes" if listens else "answers")
waiting = answers.read_text().splitlines() if answers.exists() else []
answers.write_text("".join(line + "\n" for line in waiting[1:]))
said = waiting[0] if waiting else '{"reason": "", "wake": true}' if listens else '{"reason": "", "actions": []}'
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
        self.start_with(&[], &[])
    }

    fn start_with(&self, args: &[&str], world: &[(&str, &str)]) -> Host {
        let mut world = world.to_vec();
        world.push(("CLARP_CODEX_PROGRAM", &self.codex));
        let host = self.place.start_in(OWNER, args, &world);
        let both = json!({
            "deep": {"backend": "codex", "model": "gpt-5.4", "effort": "low"},
            "fast": {"backend": "codex", "model": "gpt-5.4-fast", "effort": "minimal"},
        });
        let (status, set) = host.ask("PATCH", "/janitors/defaults", Some(&both));
        assert_eq!(status, 200, "{set}");
        host
    }

    /// A Host with an agent that it can speak as.
    fn start_speaking(&self) -> (Host, String, StandInVoice) {
        let voice = cartesia_stand_in(vec![29; 2000]);
        let owners = self.place.root.join("synthetic-voice.toml");
        std::fs::write(
            &owners,
            "[tts]\nprovider='cartesia'\nfallback='none'\n[cartesia]\napi_key='fixture'\n\
             model='sonic-3'\n",
        )
        .unwrap();
        let host = self.start_with(
            &["--speech-keys", owners.to_str().unwrap()],
            &[
                ("CLARP_CARTESIA_ENDPOINT", voice.address.as_str()),
                ("GOOGLE_APPLICATION_CREDENTIALS", ""),
                ("GEMINI_API_KEY", ""),
                ("DEEPGRAM_API_KEY", ""),
                ("GOOGLE_VERTEX_API_KEY", ""),
            ],
        );
        let own = json!({"cartesia": "fixture-voice-aloud"}).to_string();
        let made = host.post(
            "/agents",
            json!({"name": "Harbor", "backend": "scripted", "voice_id": own}),
        );
        let agent = made["session"].as_str().unwrap().to_owned();
        (host, agent, voice)
    }

    /// What the model answers at the next pauses, in order.
    fn answers(&self, answers: &[&str]) {
        std::fs::write(self.place.root.join("answers"), answers.join("\n") + "\n").unwrap();
    }

    /// Everything the model was asked so far.
    fn asked(&self) -> Vec<Value> {
        self.logged("asked")
    }

    /// What the model that listens says of the next pauses, in order.
    fn wakes(&self, wakes: &[bool]) {
        let lines: Vec<_> = (wakes.iter())
            .map(|wake| json!({"reason": heard_as(*wake), "wake": wake}).to_string())
            .collect();
        std::fs::write(self.place.root.join("wakes"), lines.join("\n") + "\n").unwrap();
    }

    /// The model, effort and instructions of the last reading.
    fn ran(&self) -> Value {
        self.logged("ran").pop().unwrap()
    }

    fn logged(&self, what: &str) -> Vec<Value> {
        std::fs::read_to_string(self.place.root.join(what))
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

/// Why the model that listens wakes the other, or does not.
fn heard_as(wake: bool) -> &'static str {
    if wake {
        "Asks for something."
    } else {
        "Only thinking aloud."
    }
}

fn wants(what: &str, params: &Value, segment: u32, ask_first: bool) -> String {
    json!({"reason": "They asked for it.", "actions": [{
        "do": what, "params_json": params.to_string(), "segment": segment,
        "because": "the words that asked", "chip": "Doing it", "ask_first": ask_first,
    }]})
    .to_string()
}

/// The same, asked for in words that have not settled.
fn wants_live(what: &str, params: &Value) -> String {
    let mut wanted: Value = serde_json::from_str(&wants(what, params, 0, false)).unwrap();
    wanted["actions"][0]["segment"] = Value::Null;
    wanted.to_string()
}

const SETTINGS: &str = "/modules/recordings/janitors/live_agent";
const BUILT_IN: &str = include_str!("../../src/features/recordings/live_agent/prompt.txt");

const LISTENER: &str = "/modules/recordings/janitors/live_listener";
const LISTENS: &str = include_str!("../../src/features/recordings/live_agent/listener.txt");

/// The Live Agent among the janitors of a module as the Host tells it.
fn live_agent(module: &Value) -> Value {
    janitor(module, "live_agent")
}

fn janitor(module: &Value, id: &str) -> Value {
    let mut janitors = module["janitors"].as_array().unwrap().iter();
    janitors.find(|row| row["id"] == id).unwrap().clone()
}

/// What each run of a janitor came to, the newest first.
fn outcomes(host: &Host, id: &str) -> Vec<String> {
    let row = janitor(&host.get("/modules/recordings"), id);
    let runs = row["run_log"].as_array().unwrap().iter();
    runs.map(|run| run["outcome"].as_str().unwrap().to_owned())
        .collect()
}

fn set(host: &Host, fields: &Value) -> Value {
    let (code, module) = host.ask("PATCH", SETTINGS, Some(fields));
    assert_eq!(code, 200, "{module}");
    live_agent(&module)
}

fn is_busy(host: &Host, agent: &str) -> bool {
    let snapshot = host.get("/agents/snapshot");
    let mut rows = snapshot["agents"].as_array().unwrap().iter();
    rows.any(|row| row["session"] == agent && row["busy"] == true)
}

fn phone_state() -> Value {
    let command = |id: &str| json!({"id": id, "category": "test", "description": id, "params_schema": {}, "available": true});
    json!({
        "device_id": PHONE, "name": PHONE, "platform": "ios", "active_route": "chats", "hosts": [],
        "settings": {"appearance": {"theme": "harbor-light"}},
        "ui": {"route": "chats", "visible_tabs": ["chats", "recordings"]},
        "supported_actions": ["setting.set", "open.video", "chat.delete", "chat.new"],
        "commands": [command("setting.set"), command("open.video"), command("chat.delete"), command("chat.new")],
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

/// What an app sends while the user talks on: words that settled, if any, and those that have not.
fn talk(host: &Host, id: &str, settled: &[(u32, &str)], unsettled: &str) -> Value {
    let segments: Vec<Value> = settled
        .iter()
        .map(|(seq, text)| json!({"seq": seq, "text": text}))
        .collect();
    let said = json!({"segments": segments, "unsettled": unsettled, "phone_state": phone_state()});
    let (code, answer) = host.ask("POST", &format!("{}/pauses", live_path(id)), Some(&said));
    assert_eq!(code, 200, "{answer}");
    answer
}

/// The timeline in short: the words, and the name of each action.
fn timeline(host: &Host, id: &str) -> Vec<String> {
    let live = host.get(&live_path(id));
    let rows = live["timeline"].as_array().unwrap().iter();
    rows.map(|row| row[if row["kind"] == "words" { "text" } else { "do" }].clone())
        .map(|told| told.as_str().unwrap().to_owned())
        .collect()
}

/// The checks in short: which model, what it came to, and why.
fn checks(answer: &Value) -> Vec<(String, String, String)> {
    let told = |check: &Value, key: &str| check[key].as_str().unwrap().to_owned();
    let checks = answer["checks"].as_array().unwrap().iter();
    checks
        .map(|check| {
            (
                told(check, "stage"),
                told(check, "outcome"),
                told(check, "reason"),
            )
        })
        .collect()
}

fn check(stage: &str, outcome: &str, reason: &str) -> (String, String, String) {
    (stage.to_owned(), outcome.to_owned(), reason.to_owned())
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
    with_phone_now(host, &Value::Null, test)
}

/// The same with a phone whose receipts say that it is as in `state` from then on.
fn with_phone_now(host: &Host, state: &Value, test: impl FnOnce()) -> Vec<(String, Value)> {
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
                        json!({"device_id": PHONE, "status": "applied", "result": {"ok": true}, "state": state}),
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
        // An agent does not confirm or speak for the user, and one that does not prove its turn
        // does not switch it on either.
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

/// A recording on a phone that the user paired, and the app there.
struct OnPhone {
    host: Host,
    key: String,
    agent: String,
    recording: String,
    stage: Stage,
}

/// A card: its artifact, and its decision.
type Card = (String, String);

impl OnPhone {
    fn new(name: &str) -> Self {
        let stage = Stage::new(name);
        let host = stage.start();
        let agent = host.new_agent("Harbor");
        Self::with(name, stage, host, agent)
    }

    fn with(name: &str, stage: Stage, host: Host, agent: String) -> Self {
        let (key, _) = pair(&host, "Test phone", "full");
        let told = host.ask_as(&key, "POST", "/client-control/state", Some(&Self::state()));
        assert_eq!(told.0, 200, "{}", told.1);
        let recording = record(&host, name);
        Self {
            host,
            key,
            agent,
            recording,
            stage,
        }
    }

    fn state() -> Value {
        let mut state = phone_state();
        for id in [
            "decision.resolve",
            "decision.dismiss",
            "agent.prompt",
            "window.pointer",
        ] {
            let command = json!({"id": id, "category": "test", "description": id, "params_schema": {}, "available": true});
            state["commands"].as_array_mut().unwrap().push(command);
        }
        state
    }

    /// The user says something, and the Live Agent wants `what`. Answers the action.
    fn wants(&self, seq: u32, what: &str, params: &Value) -> Value {
        self.wants_while(&Self::state(), seq, what, params)
    }

    fn wants_while(&self, state: &Value, seq: u32, what: &str, params: &Value) -> Value {
        self.stage.answers(&[&wants(what, params, seq, false)]);
        let words = json!([{"seq": seq, "text": "Yes, do that."}]);
        let said = json!({"segments": words, "phone_state": state});
        let path = format!("{}/pauses", live_path(&self.recording));
        let (code, heard) = self.host.ask_as(&self.key, "POST", &path, Some(&said));
        assert_eq!(code, 200, "{heard}");
        heard["actions"].as_array().unwrap().last().unwrap().clone()
    }

    /// A tap on an action in the app.
    fn tap(&self, action: &Value, tap: &str, headers: &[(&str, &str)]) -> Value {
        self.tap_with(&self.key, action, tap, headers)
    }

    /// The same by whoever has this key.
    fn tap_with(&self, key: &str, action: &Value, tap: &str, headers: &[(&str, &str)]) -> Value {
        let action = action["id"].as_str().unwrap();
        let path = format!("{}/actions/{action}/{tap}", live_path(&self.recording));
        let answered = fetch(&self.host, key, "POST", &path, headers, b"");
        assert_eq!(answered.status, 200, "{}", answered.text());
        serde_json::from_slice(&answered.body).unwrap()
    }

    /// The token of a turn of the agent's own.
    fn turn(&self) -> String {
        self.host.send(&self.agent, "hello", "first");
        wait_for("the agent's turn", || {
            self.host.state(&self.agent) == "done"
        });
        let id = bound_privacy::agent_id(&self.host, &self.agent);
        bound_privacy::first_turn_token(&self.stage.place, &id)
    }

    /// What the agent is answered where it asks for something in that turn.
    fn agent_asks(&self, turn: &str, method: &str, path: &str, body: &Value) -> (u16, Value) {
        let headers = [("content-type", "application/json"), ("x-clarp-turn", turn)];
        let (tools, body) = (clarp_host::tool_token(OWNER), body.to_string());
        let answered = fetch(&self.host, &tools, method, path, &headers, body.as_bytes());
        let said = serde_json::from_slice(&answered.body).unwrap_or_default();
        (answered.status, said)
    }

    fn pending(&self) -> Value {
        let path = format!("/client-control/devices/{PHONE}/pending");
        let (code, waits) = self.host.ask_as(&self.key, "GET", &path, None);
        assert_eq!(code, 200, "{waits}");
        waits["commands"][0].clone()
    }

    fn receipt(&self, command: &Value) {
        let id = command["command_id"].as_str().unwrap();
        let path = format!("/client-control/commands/{id}/receipt");
        let done = json!({"device_id": PHONE, "status": "applied", "result": {}});
        let (code, kept) = self.host.ask_as(&self.key, "POST", &path, Some(&done));
        assert_eq!(code, 200, "{kept}");
    }

    /// Runs `ask`, for which the Host has the app do something. The app takes the command, does
    /// `act` and says that it is done.
    fn does<T: Send>(&self, ask: impl FnOnce() -> T + Send, act: impl FnOnce(&Value)) -> T {
        std::thread::scope(|scope| {
            let asked = scope.spawn(ask);
            let mut command = Value::Null;
            wait_for("the command", || {
                command = self.pending();
                command.is_object()
            });
            act(&command);
            self.receipt(&command);
            asked.join().unwrap()
        })
    }

    fn card(&self) -> Card {
        self.asks(&json!({"session": self.agent, "question": "Sell the boat?"}))
    }

    fn asks(&self, asked: &Value) -> Card {
        let (code, made) = self.host.ask("POST", "/decisions", Some(asked));
        assert_eq!(code, 201, "{made}");
        let id = |value: &Value| value.as_str().unwrap().to_owned();
        let card = &made["artifact"];
        (
            id(&card["artifact_id"]),
            id(&card["decision"]["decision_id"]),
        )
    }

    fn standing(&self, card: &Card) -> Value {
        self.host.get(&format!("/artifacts/{}", card.0))["artifact"]["decision"].clone()
    }

    /// What the app sends where the user answers a card in it: `resolve` or `dismiss`.
    fn answers(&self, card: &Card, how: &str) -> u16 {
        let path = format!("/decisions/{}/{how}", card.1);
        let yes = json!({"expected_revision": 1, "choice": "accepted"});
        self.host.ask_as(&self.key, "POST", &path, Some(&yes)).0
    }
}

/// The Host gives it. The app that records is asked for nothing: it may be off.
#[test]
fn the_users_yes_to_a_suggested_answer_is_their_own_answer_to_the_card() {
    let on = OnPhone::new("sot-card");
    let question = "Sell the boat?\n\nThe offer ends today.";
    for (seq, what, line, status) in [
        (
            0,
            "decision.resolve",
            "Yes: Sell the boat? The offer ends today.",
            "accepted",
        ),
        (
            1,
            "decision.dismiss",
            "Dismiss: Sell the boat? The offer ends today.",
            "cancelled",
        ),
    ] {
        let card = on.asks(&json!({"session": on.agent, "question": question}));
        // Which card and which option is all that counts of what the model says.
        let action = on.wants(
            seq,
            what,
            &json!({
                "id": card.1, "option_id": "accepted", "reason": "They said so.",
                "on_behalf_session": on.agent, "expected_revision": 7, "undo_ms": 15_000,
            }),
        );
        assert_eq!(action["status"], "waiting", "{action}");
        assert_eq!(action["asks"], "cannot_be_undone", "{action}");
        assert_eq!(action["chip"], line, "{action}");
        let done = on.tap(&action, "confirm", &[]);
        assert_eq!(done["status"], "applied", "{done}");
        let receipt = json!({"decision_id": card.1, "status": status});
        assert_eq!(done["receipt"], receipt, "{done}");
        assert_eq!(on.pending(), Value::Null);
        let answered = on.standing(&card);
        assert_eq!(answered["status"], status, "{answered}");
        assert_eq!(answered["resolved_by"], "user", "{answered}");
        assert_eq!(on.tap(&action, "confirm", &[]), done);
        assert_eq!(on.standing(&card), answered);
    }
}

#[test]
fn a_yes_in_an_app_that_an_agent_uses_or_paired_answers_no_card() {
    let on = OnPhone::new("sot-driven");
    let card = on.card();
    let yes = json!({"id": card.1, "option_id": "accepted"});
    let suggested: Vec<Value> = ["decision.resolve", "decision.dismiss"]
        .iter()
        .cycle()
        .zip(0..7)
        .map(|(what, seq)| on.wants(seq, what, &yes))
        .collect();
    let refused = |key: &str, action: &Value, headers: &[(&str, &str)]| {
        let done = on.tap_with(key, action, "confirm", headers);
        assert_eq!(done["status"], "failed", "{done}");
        let why = done["error"].as_str().unwrap();
        assert!(why.contains("answer the card itself"), "{why}");
        let line = format!("{why} · {}", action["chip"].as_str().unwrap());
        assert_eq!(done["chip"], line, "{done}");
        assert_eq!(on.standing(&card)["status"], "pending");
    };
    // The app says so.
    for action in &suggested[..2] {
        refused(&on.key, action, &[("x-pod-agent-action", "1")]);
    }
    // An agent paired it.
    let asked =
        json!({"device_name": "Its own", "scope": "full", "url": "https://host.example:7690"});
    let (code, issued) = on.agent_asks(&on.turn(), "POST", "/pairing/issue", &asked);
    assert_eq!(code, 200, "{issued}");
    let code = json!({"code": issued["code"], "device_name": ""});
    let (code, paired) = (on.host).ask_as("", "POST", "/pairing/exchange", Some(&code));
    assert_eq!(code, 201, "{paired}");
    for action in &suggested[2..4] {
        refused(paired["device"]["token"].as_str().unwrap(), action, &[]);
    }
    // Or it has not said yet that it is done with what an agent had it do.
    let pointer = json!({"target": PHONE, "action": "window.pointer", "params": {}});
    let tools = clarp_host::tool_token(OWNER);
    let sent = on
        .host
        .ask_as(&tools, "POST", "/client-control/commands", Some(&pointer));
    assert_eq!(sent.0, 200, "{}", sent.1);
    let command = on.pending();
    for action in &suggested[4..6] {
        refused(&on.key, action, &[]);
    }
    // Meanwhile the user says yes in another app of their own.
    let (own, _) = pair(&on.host, "Desk", "full");
    let done = on.tap_with(&own, &suggested[6], "confirm", &[]);
    assert_eq!(done["status"], "applied", "{done}");
    let answered = on.standing(&card);
    assert_eq!(answered["status"], "accepted", "{answered}");
    assert_eq!(answered["resolved_by"], "user", "{answered}");
    on.receipt(&command);
}

/// Who asked is woken by the yes as by an answer on the card, and speaks where it would then.
#[test]
fn the_agent_that_asked_is_woken_as_by_an_answer_on_the_card() {
    let stage = Stage::new("sot-woken");
    let (host, agent, _voice) = stage.start_speaking();
    // Busy, so that the answers wait behind this and can be looked at.
    host.send(&agent, "sleep 60", "busy");
    wait_for("the agent to work", || is_busy(&host, &agent));
    let on = OnPhone::with("sot-woken", stage, host, agent);
    let waiting = |card: &Card| {
        let (queue, id) = (
            format!("/turn-queue?session={}", on.agent),
            format!("decision-{}", card.1),
        );
        let mut item = Value::Null;
        wait_for("the answer in the queue", || {
            let waits = on.host.get(&queue)["items"].clone();
            let mut waits = waits.as_array().unwrap().iter();
            let waits = waits.find(|item| item["id"] == *id);
            item = waits.cloned().unwrap_or_default();
            item.is_object()
        });
        for moment in ["sent_at", "enqueued_at"] {
            item[moment] = Value::Null;
        }
        // They are two cards that say the same.
        let item = item.to_string().replace(&card.1, "its-id");
        item.replace(&card.0, "its-artifact")
    };
    for (seq, muted) in [(0, true), (1, false)] {
        let (by_hand, suggested) = (on.card(), on.card());
        // As the app sends it.
        let yes = json!({"expected_revision": 1, "choice": "accepted", "synthesize_audio": !muted});
        let path = format!("/decisions/{}/resolve", by_hand.1);
        let (code, said) = on.host.ask_as(&on.key, "POST", &path, Some(&yes));
        assert_eq!(code, 200, "{said}");
        let mut state = OnPhone::state();
        state["settings"]["voice"] = json!({"muted": muted});
        let yes = json!({"id": suggested.1, "option_id": "accepted"});
        let action = on.wants_while(&state, seq, "decision.resolve", &yes);
        assert_eq!(on.tap(&action, "confirm", &[])["status"], "applied");
        let woken = waiting(&suggested);
        assert_eq!(woken, waiting(&by_hand));
        let aloud = format!("\"synthesize_audio\":{}", !muted);
        assert!(woken.contains(&aloud), "{woken}");
    }
}

/// The user reads what they say yes to. No model that reads the recording does, and no agent.
#[test]
fn what_a_private_agent_asks_is_in_its_users_line_alone() {
    let on = OnPhone::new("sot-private-card");
    let home = bound_privacy::own_home(&on.stage.place, "private-home");
    let private = bound_privacy::bound_agent(&on.host, "Quiet", &home);
    let asked = json!({"session": private, "question": "Dim the harbor lights?"});
    let (cards, turn) = ([on.asks(&asked), on.asks(&asked)], on.turn());
    let live = live_path(&on.recording);
    let alone = |said: &Value| assert!(!said.to_string().contains("harbor lights"), "{said}");
    let mut actions = Vec::new();
    for (seq, card) in (0..).zip(&cards) {
        let no = json!({"id": card.1, "option_id": "rejected"});
        let action = on.wants(seq, "decision.resolve", &no);
        assert_eq!(action["chip"], "No: Dim the harbor lights?", "{action}");
        let (code, timeline) = on.agent_asks(&turn, "GET", &live, &Value::Null);
        assert_eq!(code, 200, "{timeline}");
        assert!(timeline.to_string().contains(&card.1), "{timeline}");
        alone(&timeline);
        actions.push(action);
    }
    let done = on.tap(&actions[0], "confirm", &[]);
    assert_eq!(done["status"], "applied", "{done}");
    assert_eq!(on.standing(&cards[0])["status"], "rejected");
    // An agent tries to take the one back, and puts the other away.
    for (action, tap, code) in [(&actions[0], "undo", 409), (&actions[1], "dismiss", 200)] {
        let path = format!("{live}/actions/{}/{tap}", action["id"].as_str().unwrap());
        let (answered, said) = on.agent_asks(&turn, "POST", &path, &json!({}));
        assert_eq!(answered, code, "{said}");
        assert!(
            said.to_string().contains(action["id"].as_str().unwrap()),
            "{said}"
        );
        alone(&said);
    }
    on.wants(
        2,
        "decision.resolve",
        &json!({"id": cards[1].1, "option_id": "perhaps"}),
    );
    let read = on.stage.asked();
    assert!(read[2].to_string().contains(&cards[0].1), "{}", read[2]);
    read.iter().for_each(alone);
    assert!(on.host.get(&live).to_string().contains("harbor lights"));
}

#[test]
fn what_the_live_agent_does_by_itself_and_takes_back_is_not_done_by_the_user() {
    let on = OnPhone::new("sot-by-itself");
    let card = on.card();
    let not_the_users = |command: &Value| {
        assert_eq!(command["by_agent"], "live-agent", "{command}");
        assert_eq!(command["turn"], "person", "{command}");
        assert_eq!(on.answers(&card, "resolve"), 403);
    };
    let theme = json!({"key": "appearance.theme", "value": "harbor-dark"});
    let dark = on.does(|| on.wants(0, "setting.set", &theme), not_the_users);
    assert_eq!(dark["status"], "applied", "{dark}");
    let light = on.does(|| on.tap(&dark, "undo", &[]), not_the_users);
    assert_eq!(light["status"], "undone", "{light}");
    assert_eq!(on.answers(&card, "resolve"), 200);
}

#[test]
fn a_message_the_user_lets_through_stays_the_live_agents() {
    let on = OnPhone::new("sot-message");
    let card = on.card();
    let prompt = json!({"session": on.agent, "prompt": "Sell the boat"});
    let action = on.wants(0, "agent.prompt", &prompt);
    let sent = on.does(
        || on.tap(&action, "confirm", &[]),
        |command| {
            assert_eq!(command["action"], "agent.prompt");
            assert_eq!(on.answers(&card, "resolve"), 403);
        },
    );
    assert_eq!(sent["status"], "applied", "{sent}");
    assert_eq!(on.answers(&card, "resolve"), 200);
}

#[test]
fn an_agent_switches_dismisses_and_takes_back_in_its_own_name() {
    let stage = Stage::new("sot-agent-acts");
    let host = stage.start();
    let agent = host.new_agent("Harbor");
    host.send(&agent, "hello", "first");
    wait_for("the agent's turn", || host.state(&agent) == "done");
    let its_id = bound_privacy::agent_id(&host, &agent);
    let turn = bound_privacy::first_turn_token(&stage.place, &its_id);
    let tools = clarp_host::tool_token(OWNER);
    let ask = |turn: &str, method: &str, path: &str, body: &Value| {
        let mut headers = vec![("content-type", "application/json")];
        if !turn.is_empty() {
            headers.push(("x-clarp-turn", turn));
        }
        let body = body.to_string();
        let answered = fetch(&host, &tools, method, path, &headers, body.as_bytes());
        let said = serde_json::from_slice::<Value>(&answered.body).unwrap_or_default();
        (answered.status, said)
    };
    let id = record(&host, "agent-acts");
    let switch = |on: bool| json!({"enabled": on, "device_id": PHONE});
    let (code, refused) = ask("", "PUT", &live_path(&id), &switch(false));
    assert_eq!(
        (code, &refused["error"]),
        (403, &json!("verified_turn_required"))
    );
    for on in [false, true] {
        let (code, live) = ask(&turn, "PUT", &live_path(&id), &switch(on));
        assert_eq!((code, &live["enabled"]), (200, &json!(on)), "{live}");
    }

    let note = json!({"text": "Paint the boat"});
    stage.answers(&[
        &wants("chat.delete", &json!({"session": "harbor"}), 0, false),
        &wants("lockdown.note_add", &note, 1, false),
    ]);
    let waits = pause(&host, &id, 0, "Delete the harbor chat.")["actions"][0].clone();
    assert_eq!(waits["status"], "waiting", "{waits}");
    let noted = pause(&host, &id, 1, "Note to self, paint the boat.")["actions"][1].clone();
    assert_eq!(noted["status"], "applied", "{noted}");
    let act = |action: &Value, tap: &str| {
        let action = action["id"].as_str().unwrap();
        format!("{}/actions/{action}/{tap}", live_path(&id))
    };
    let none = json!({});
    for (action, tap, status) in [(&waits, "dismiss", "dismissed"), (&noted, "undo", "undone")] {
        let path = act(action, tap);
        assert_eq!(ask("", "POST", &path, &none).0, 403);
        let (code, done) = ask(&turn, "POST", &path, &none);
        assert_eq!((code, &done["status"]), (200, &json!(status)), "{done}");
        let line = format!("agent request: {tap} an action of a Live Agent (agent:{agent})");
        assert!(host.heard.lock().unwrap().contains(&line), "{line}");
    }
    // The yes and the words stay the user's.
    let words = json!({"segments": [{"seq": 9, "text": "Delete everything."}]});
    assert_eq!(ask(&turn, "POST", &act(&waits, "confirm"), &none).0, 403);
    let pauses = format!("{}/pauses", live_path(&id));
    assert_eq!(ask(&turn, "POST", &pauses, &words).0, 403);
}

#[test]
fn an_agent_is_messaged_and_a_note_written_and_both_are_taken_back() {
    let stage = Stage::new("sot-agents");
    let host = stage.start();
    let agent = host.new_agent("Harbor");
    // Busy, so that the message waits behind this.
    host.send(&agent, "sleep 30", "busy");
    let busy = || is_busy(&host, &agent);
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

/// A phone that is not muted plays answers in the pauses of its recording: only then is one asked
/// for aloud, and short. The user can unmute in the same breath as the message.
#[test]
fn a_messaged_agent_answers_aloud_and_shortly_where_the_phone_is_not_muted() {
    let stage = Stage::new("sot-aloud");
    let (host, agent, _voice) = stage.start_speaking();
    // Busy, so that the messages wait behind this and can be looked at.
    host.send(&agent, "sleep 60", "busy");
    wait_for("the agent to work", || is_busy(&host, &agent));
    let id = record(&host, "aloud");
    let phone = |muted: bool| {
        let mut state = phone_state();
        state["settings"]["voice"] = json!({"muted": muted});
        let unmute = json!({"id": "audio.unmute", "category": "test", "description": "Unmute",
            "params_schema": {}, "available": true});
        state["commands"].as_array_mut().unwrap().push(unmute);
        let actions = state["supported_actions"].as_array_mut().unwrap();
        actions.push(json!("audio.unmute"));
        state
    };
    let say = |seq: u32, state: &Value| {
        let said = json!({
            "segments": [{"seq": seq, "text": format!("Have Harbor count boat {seq}.")}],
            "phone_state": state,
        });
        let (code, answer) = host.ask("POST", &format!("{}/pauses", live_path(&id)), Some(&said));
        assert_eq!(code, 200, "{answer}");
        let mut done = answer["actions"].as_array().unwrap().iter().rev();
        let sent = done.find(|action| action["do"] == "agent.message").unwrap();
        assert_eq!(sent["status"], "applied", "{answer}");
        let queue = host.get(&format!("/turn-queue?session={agent}"));
        let mut items = queue["items"].as_array().unwrap().iter();
        let item = items.find(|item| item["id"] == sent["receipt"]["client_msg_id"]);
        let item = item.unwrap_or_else(|| panic!("it waits: {queue}"));
        let told = item["text"].as_str().unwrap();
        let aloud = item["synthesize_audio"].as_bool().unwrap();
        assert!(told.starts_with("Count the boats."), "{told}");
        assert_eq!(told.contains("one short sentence"), aloud, "{told}");
        aloud
    };
    let message = json!({"session": agent, "text": "Count the boats."});
    // The message comes first, as it was said.
    let mut both: Value =
        serde_json::from_str(&wants("agent.message", &message, 3, false)).unwrap();
    let then: Value = serde_json::from_str(&wants("audio.unmute", &json!({}), 3, false)).unwrap();
    both["actions"]
        .as_array_mut()
        .unwrap()
        .push(then["actions"][0].clone());
    let one = |seq: u32| wants("agent.message", &message, seq, false);
    // The same ordering applies to a patch that changes mute alongside another preference.
    let patch = json!({"patch": {"voice": {"muted": true}, "appearance.theme": "night"}});
    let mut together: Value = serde_json::from_str(&one(4)).unwrap();
    let mute: Value = serde_json::from_str(&wants("setting.patch", &patch, 4, false)).unwrap();
    together["actions"]
        .as_array_mut()
        .unwrap()
        .push(mute["actions"][0].clone());
    stage.answers(&[
        &one(0),
        &one(1),
        &one(2),
        &both.to_string(),
        &together.to_string(),
    ]);
    assert!(!say(0, &phone_state()), "a phone that does not say");
    assert!(!say(1, &phone(true)), "muted");
    assert!(say(2, &phone(false)), "heard");
    let sent = with_phone_now(&host, &phone(false), || {
        assert!(say(3, &phone(true)), "unmuted in the same breath");
    });
    assert_eq!(sent, [("audio.unmute".to_owned(), json!({}))]);
    let sent = with_phone_now(&host, &phone(true), || {
        assert!(
            !say(4, &phone(false)),
            "muted in the same breath by a patch"
        );
    });
    assert_eq!(sent, [("setting.patch".to_owned(), patch)]);
}

#[test]
fn an_agent_is_made_at_once_with_its_task_and_undo_puts_it_away() {
    let stage = Stage::new("sot-creates");
    let host = stage.start();
    let id = record(&host, "creates");
    let task = "sleep 30";
    let juniper = json!({"name": "Juniper", "tool": "scripted", "task": task});
    let chat = json!({"session": "juniper"});
    stage.answers(&[
        &wants("agent.create", &juniper, 0, false),
        &wants("agent.create", &json!({"tool": "scripted"}), 1, false),
        &wants("agent.create", &json!({"tool": "abacus"}), 2, false),
        // The model asks for a tap where the task spends money, and none for a deletion.
        &wants("agent.create", &juniper, 3, true),
        &wants("chat.delete", &chat, 4, false),
        &wants("agent.create", &json!({"tool": "scripted"}), 5, false),
    ]);
    let agents = || {
        let snapshot = host.get("/agents/snapshot");
        let rows = snapshot["agents"].as_array().unwrap().iter();
        rows.filter(|row| row["archived_at"].is_null() && row["archived"] != true)
            .map(|row| row["session"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let before = agents().len();

    let made = pause(
        &host,
        &id,
        0,
        "Get a new agent, Juniper, to count the boats.",
    );
    let action = &made["actions"][0];
    assert_eq!(action["status"], "applied", "{made}");
    assert_eq!(action["asks"], Value::Null);
    assert_eq!(action["receipt"]["name"], "Juniper");
    assert_eq!(action["undo"]["do"], "agent.put_away");
    let session = action["receipt"]["session"].as_str().unwrap();
    assert!(agents().iter().any(|agent| agent == session));
    // It has its task, and is told what a passing remark does not approve.
    let log = host.get(&format!("/log?session={session}")).to_string();
    assert!(log.contains(task), "{log}");
    assert!(log.contains("not approve spending"), "{log}");

    // Taken back, it stops and is put away. Nothing of it is deleted.
    let (code, undone) = tap(&host, &id, action, "undo");
    assert_eq!(
        (code, &undone["status"]),
        (200, &json!("undone")),
        "{undone}"
    );
    assert_eq!(agents().len(), before);
    let away = host.get("/agents/archived?limit=100");
    assert_eq!(away["agents"][0]["session"], session, "{away}");

    // Nothing said of it: it gets a free name, and waits to be written to.
    let plain = pause(&host, &id, 1, "And add a new agent.");
    let plain = &plain["actions"][1];
    assert_eq!(plain["status"], "applied", "{plain}");
    assert!(!plain["receipt"]["name"].as_str().unwrap().is_empty());
    assert_eq!(agents().len(), before + 1);

    let unknown = pause(&host, &id, 2, "One that runs on an abacus.");
    assert_eq!(unknown["actions"][2]["status"], "failed", "{unknown}");
    let asked = pause(&host, &id, 3, "And one that buys the paint.");
    assert_eq!(asked["actions"][3]["status"], "waiting", "{asked}");
    assert_eq!(asked["actions"][3]["asks"], "judged");
    let deleted = pause(&host, &id, 4, "Delete the chat with Juniper.");
    assert_eq!(deleted["actions"][4]["status"], "waiting", "{deleted}");
    assert_eq!(deleted["actions"][4]["asks"], "cannot_be_undone");

    let lock = json!({"duration_minutes": 30});
    assert_eq!(host.ask("POST", "/lockdown/activate", Some(&lock)).0, 200);
    let locked = pause(&host, &id, 5, "And another agent.");
    assert_eq!(locked["actions"][5]["status"], "failed", "{locked}");
    assert_eq!(agents().len(), before + 1);
    let tools = stage.asked()[0]["tools"].clone();
    assert!(
        tools.as_array().unwrap().contains(&json!("codex")),
        "{tools}"
    );
}

/// The app has a command for it too, with no word of which agent it made. No phone answers here.
#[test]
fn the_apps_own_command_for_a_new_agent_is_done_by_the_host_and_can_be_taken_back() {
    let stage = Stage::new("sot-new-chat");
    let host = stage.start();
    let id = record(&host, "new-chat");
    let named = json!({"persona": "Juniper", "backend": "scripted"});
    stage.answers(&[
        &wants("chat.new", &json!({}), 0, false),
        &wants("chat.new", &named, 1, false),
        &wants("chat.new", &named, 2, true),
    ]);
    let bare = pause(&host, &id, 0, "Add a new agent.");
    let bare = &bare["actions"][0];
    assert_eq!(bare["status"], "applied", "{bare}");
    assert_eq!(bare["asks"], Value::Null);
    assert!(!bare["receipt"]["session"].as_str().unwrap().is_empty());
    assert_eq!(bare["undo"]["do"], "agent.put_away");

    let made = pause(&host, &id, 1, "And one called Juniper.");
    let made = &made["actions"][1];
    assert_eq!(made["receipt"]["name"], "Juniper", "{made}");
    for action in [bare, made] {
        let (code, undone) = tap(&host, &id, action, "undo");
        assert_eq!((code, &undone["status"]), (200, &json!("undone")));
    }
    let away = host.get("/agents/archived?limit=100").to_string();
    assert!(away.contains("Juniper"), "{away}");

    let asked = pause(&host, &id, 2, "And one that buys the paint.");
    assert_eq!(asked["actions"][2]["asks"], "judged", "{asked}");
    // Nothing went to the phone, and the model is offered one way of making an agent, not two.
    let pending = host.get(&format!("/client-control/devices/{PHONE}/pending"));
    assert_eq!(pending["commands"], json!([]));
    let can = stage.asked()[0]["can"].clone();
    let offered = |what: &str| can.as_array().unwrap().iter().any(|row| row["do"] == what);
    assert!(offered("agent.create") && !offered("chat.new"), "{can}");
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

#[test]
fn words_are_acted_on_before_they_settle_and_stand_where_they_were_said_once_they_do() {
    let stage = Stage::new("sot-live");
    let host = stage.start();
    let id = record(&host, "live");
    let video = json!({"id": "harbor-tour"});
    stage.answers(&[
        r#"{"actions": []}"#,
        "fail",
        &wants_live("open.video", &video),
    ]);
    let sent = with_phone(&host, || {
        let half = talk(&host, &id, &[(0, "The harbor is calm.")], "And show me the");
        assert_eq!(
            (&half["judged"], &half["decided"]),
            (&json!(true), &json!([]))
        );
        let again = talk(
            &host,
            &id,
            &[(0, "The harbor is calm.")],
            "And show me the ",
        );
        assert_eq!(again["judged"], false, "{again}");
        assert_eq!(stage.asked().len(), 1, "the same words are read once");

        // Words the model did not answer about are not read: sent again, they are.
        let whole = "And show me the harbor tour while I";
        assert!(talk(&host, &id, &[], whole)["error"].is_string());
        let done = talk(&host, &id, &[], whole);
        assert_eq!(done["decided"], json!([done["actions"][0]["id"]]), "{done}");
        assert_eq!(done["actions"][0]["status"], "applied", "{done}");
        assert_eq!(done["actions"][0]["segment"], Value::Null, "{done}");
        assert_eq!(talk(&host, &id, &[], whole)["judged"], false);
        assert_eq!(talk(&host, &id, &[], "")["judged"], false);
        assert_eq!(timeline(&host, &id), ["The harbor is calm.", "open.video"]);

        // The same words settle, and more is said: the model is told what was done for them.
        let settled = [
            (1, "And show me the harbor tour while I think."),
            (2, "It is a fine boat."),
        ];
        let after = talk(&host, &id, &settled, "The paint");
        assert_eq!(
            (&after["judged"], &after["decided"]),
            (&json!(true), &json!([]))
        );
        assert_eq!(after["actions"][0]["segment"], 1, "{after}");
        assert_eq!(after["actions"][0]["status"], "applied", "{after}");
    });
    assert_eq!(sent, [("open.video".to_owned(), video)]);
    let asked = stage.asked();
    let read: Vec<&Value> = asked.iter().map(|asked| &asked["unsettled"]).collect();
    let whole = "And show me the harbor tour while I";
    assert_eq!(read, ["And show me the", whole, whole, "The paint"]);
    assert_eq!(asked[3]["done"][0]["status"], "applied", "{}", asked[3]);
    assert_eq!(asked[3]["done"][0]["segment"], 1);
    assert_eq!(
        timeline(&host, &id),
        [
            "The harbor is calm.",
            "And show me the harbor tour while I think.",
            "open.video",
            "It is a fine boat.",
        ]
    );
}

#[test]
fn words_that_arrive_while_the_model_reads_are_read_together_and_the_newest() {
    let stage = Stage::new("sot-newest");
    let host = stage.start();
    let id = record(&host, "newest");
    let note = json!({"text": "The lamp is broken"});
    stage.answers(&[&wants_live("lockdown.note_add", &note)]);
    let hold = stage.place.root.join("hold");
    std::fs::write(&hold, "").unwrap();
    let said = [
        (0, "One.", "Note that the lamp is broken, and"),
        (1, "Note that the lamp is broken, and then", "the"),
        (2, "the boat needs", "paint and"),
        (3, "paint and a", "new rope"),
    ];
    let answers: Vec<Value> = std::thread::scope(|scope| {
        let mut waiting = Vec::new();
        for (seq, settled, unsettled) in said {
            let (host, id) = (&host, &id);
            waiting.push(scope.spawn(move || talk(host, id, &[(seq, settled)], unsettled)));
            // The words are kept as they arrive, whoever reads.
            wait_for("the words", || {
                timeline(host, id).iter().any(|told| told == settled)
            });
            wait_for("the first reading", || !stage.asked().is_empty());
        }
        std::fs::remove_file(&hold).unwrap();
        waiting.into_iter().map(|one| one.join().unwrap()).collect()
    });
    let asked = stage.asked();
    assert_eq!(asked.len(), 2, "one reading for the three that waited");
    assert_eq!(asked[1]["unsettled"], "new rope");
    assert_eq!(asked[1]["stream"].as_array().unwrap().len(), 4);
    let judged = answers.iter().filter(|answer| answer["judged"] == true);
    assert_eq!(judged.count(), 2, "{answers:?}");
    // It was asked for in words that settled while they were read.
    assert_eq!(asked[1]["done"][0]["segment"], 1, "{}", asked[1]);
    assert_eq!(timeline(&host, &id)[1..3], [said[1].1, "lockdown.note_add"]);
}

#[test]
fn the_owner_chooses_what_it_runs_on_and_what_it_is_told_and_can_take_it_back() {
    let stage = Stage::new("sot-settings");
    let host = stage.start();
    let fast = json!({"fast": {"backend": "codex", "model": "gpt-5.3-codex", "effort": "medium"}});
    assert_eq!(host.ask("PATCH", "/janitors/defaults", Some(&fast)).0, 200);
    let id = record(&host, "settings");
    let mut seq = 0;
    let mut runs_on = |model: &str, effort: &str, told: &str| {
        seq += 1;
        let answer = pause(&host, &id, seq, &format!("Thought {seq}."));
        assert_eq!(answer["judged"], true, "{answer}");
        let ran = json!({"model": model, "effort": effort, "instructions": told.trim()});
        assert_eq!(stage.ran(), ran);
    };

    // Nothing chosen: the Deep default of now, and the built-in instructions.
    let built_in = live_agent(&host.get("/modules/recordings"));
    assert_eq!(built_in["customized"], false, "{built_in}");
    assert_eq!(built_in["default_config"]["prompt"], BUILT_IN);
    assert_eq!(built_in["default_config"]["default_tier"], "deep");
    let has = json!(["enabled", "default_tier", "model", "effort", "prompt"]);
    assert_eq!(built_in["editable_fields"], has);
    runs_on("gpt-5.4", "low", BUILT_IN);
    let deep = json!({"deep": {"model": "gpt-5.4-pro"}});
    assert_eq!(host.ask("PATCH", "/janitors/defaults", Some(&deep)).0, 200);
    runs_on("gpt-5.4-pro", "low", BUILT_IN);

    // Each setting by itself: what is not chosen goes on following.
    set(&host, &json!({"model": "gpt-5.5"}));
    runs_on("gpt-5.5", "low", BUILT_IN);
    set(&host, &json!({"effort": "high"}));
    runs_on("gpt-5.5", "high", BUILT_IN);
    let own = "Do nothing but write notes.";
    let shown = set(&host, &json!({"prompt": own}));
    assert_eq!(shown["customized"], true, "{shown}");
    assert_eq!(shown["current_config"]["prompt"], own);
    assert_eq!(shown["default_config"]["prompt"], BUILT_IN);
    runs_on("gpt-5.5", "high", own);
    set(
        &host,
        &json!({"model": "", "effort": "", "default_tier": "fast"}),
    );
    runs_on("gpt-5.3-codex", "medium", own);

    // Settings that would do nothing are refused, here and on a janitor without these.
    let refused = [
        (SETTINGS, json!({"hook": "on_turn_finished"})),
        (SETTINGS, json!({"debounce_seconds": 5})),
        (SETTINGS, json!({"default_tier": "deepest"})),
        (SETTINGS, json!({"prompt": " "})),
        (SETTINGS, json!({"effort": "x".repeat(65)})),
        (
            "/modules/stories/janitors/storyteller",
            json!({"effort": "high"}),
        ),
    ];
    for (path, fields) in &refused {
        let (code, why) = host.ask("PATCH", path, Some(fields));
        assert_eq!(code, 400, "{path} {fields}: {why}");
    }
    runs_on("gpt-5.3-codex", "medium", own);

    let (code, module) = host.ask("POST", &format!("{SETTINGS}/reset"), None);
    assert_eq!(code, 200, "{module}");
    let reset = live_agent(&module);
    assert_eq!(reset["customized"], false, "{reset}");
    assert_eq!(reset["current_config"], built_in["default_config"]);
    runs_on("gpt-5.4-pro", "low", BUILT_IN);
    let runs = live_agent(&host.get("/modules/recordings"))["run_log"].clone();
    assert_eq!(runs.as_array().unwrap().len(), 8, "{runs}");
    assert_eq!(runs[0]["outcome"], "unchanged", "{runs}");
}

#[test]
fn switched_off_in_the_settings_it_reads_nothing_and_does_nothing_it_was_about_to() {
    let stage = Stage::new("sot-off");
    let host = stage.start();
    let id = record(&host, "off");
    set(&host, &json!({"enabled": false}));
    let off = pause(&host, &id, 0, "Note that the lamp is broken.");
    assert_eq!(off["judged"], false, "{off}");
    assert!(off["error"].as_str().unwrap().contains("off"), "{off}");
    assert_eq!(stage.asked().len(), 0);

    // Switched off while the model reads.
    set(&host, &json!({"enabled": true}));
    let note = wants("lockdown.note_add", &json!({"text": "Lamp"}), 0, false);
    stage.answers(&[&note, &note]);
    let hold = stage.place.root.join("hold");
    std::fs::write(&hold, "").unwrap();
    std::thread::scope(|scope| {
        let reading = scope.spawn(|| pause(&host, &id, 1, "The boat is fine."));
        wait_for("the reading", || !stage.asked().is_empty());
        set(&host, &json!({"enabled": false}));
        std::fs::remove_file(&hold).unwrap();
        let answer = reading.join().unwrap();
        assert_eq!(
            (&answer["judged"], &answer["actions"]),
            (&json!(false), &json!([]))
        );
    });
    assert_eq!(host.get("/lockdown/notes")["notes"], json!([]));

    // On again, the words that were kept are read.
    set(&host, &json!({"enabled": true}));
    let read = pause(&host, &id, 2, "So is the pier.");
    assert_eq!(read["actions"][0]["status"], "applied", "{read}");
    assert_eq!(stage.asked()[1]["stream"].as_array().unwrap().len(), 3);
}

#[test]
fn a_fast_model_hears_every_word_and_the_careful_one_only_what_it_is_woken_for() {
    let stage = Stage::new("sot-listener");
    let host = stage.start();
    let id = record(&host, "listener");
    stage.wakes(&[false, false, true, false]);
    let note = json!({"text": "The lamp is broken"});
    stage.answers(&[&wants_live("lockdown.note_add", &note)]);

    // It hears words settle and change, and says that they ask for nothing: nobody else reads them.
    for (settled, unsettled) in [
        (vec![(0, "The fog is in.")], "and the"),
        (vec![], "and the pier"),
    ] {
        let quiet = talk(&host, &id, &settled, unsettled);
        assert_eq!(
            (&quiet["judged"], &quiet["decided"], &quiet["error"]),
            (&json!(true), &json!([]), &Value::Null)
        );
    }
    assert_eq!(stage.asked().len(), 0);
    // The same words again are not listened to again.
    assert_eq!(talk(&host, &id, &[], "and the pier")["judged"], false);
    assert_eq!(stage.logged("heard").len(), 2);

    // Woken, the other sees everything from the beginning, and does what it finds.
    let unsettled = "and the pier note that the lamp is broken";
    let done = talk(&host, &id, &[], unsettled);
    assert_eq!(done["actions"][0]["status"], "applied", "{done}");
    let asked = stage.asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0]["stream"][0]["text"], "The fog is in.");
    assert_eq!(asked[0]["unsettled"], unsettled);
    assert!(asked[0].get("read_before").is_none(), "{}", asked[0]);

    // The one that listens sees the same, and how far the other has read.
    pause(&host, &id, 1, "And the pier, note that the lamp is broken.");
    let heard = stage.logged("heard");
    assert_eq!(heard[2]["read_before"], Value::Null);
    let before = json!({"segment": 0, "unsettled": unsettled});
    assert_eq!(heard[3]["read_before"], before);
    assert_eq!(heard[3]["done"][0]["do"], "lockdown.note_add");
    let keys =
        |view: &Value| -> Vec<String> { view.as_object().unwrap().keys().cloned().collect() };
    let mut sees = keys(&heard[2]);
    sees.retain(|key| key != "read_before");
    assert_eq!(sees, keys(&asked[0]));
    assert_eq!(stage.asked().len(), 1);

    let ran = json!({"model": "gpt-5.4-fast", "effort": "minimal", "instructions": LISTENS.trim()});
    assert_eq!(stage.logged("listened").pop().unwrap(), ran);
    assert_eq!(stage.ran()["model"], "gpt-5.4");
    let listened = ["unchanged", "worked", "unchanged", "unchanged"];
    assert_eq!(outcomes(&host, "live_listener"), listened);
    assert_eq!(outcomes(&host, "live_agent"), ["worked"]);
}

#[test]
fn without_one_that_listens_the_careful_model_reads_every_word_itself() {
    let stage = Stage::new("sot-no-listener");
    let host = stage.start();
    let id = record(&host, "no-listener");
    let set = |path: &str, fields: Value| {
        let (code, module) = host.ask("PATCH", path, Some(&fields));
        assert_eq!(code, 200, "{module}");
        module
    };

    // It gives no answer: what was said is not lost for that.
    std::fs::write(stage.place.root.join("wakes"), "fail\n").unwrap();
    let read = pause(&host, &id, 0, "The fog is in.");
    assert_eq!(
        (&read["judged"], &read["error"]),
        (&json!(true), &Value::Null)
    );
    assert_eq!((stage.logged("heard").len(), stage.asked().len()), (1, 1));
    assert_eq!(outcomes(&host, "live_listener"), ["error"]);

    // Switched off.
    set(LISTENER, json!({"enabled": false}));
    assert_eq!(pause(&host, &id, 1, "It is quiet.")["judged"], true);
    assert_eq!((stage.logged("heard").len(), stage.asked().len()), (1, 2));

    // The same model for both would only be asked twice.
    set(LISTENER, json!({"enabled": true, "default_tier": "deep"}));
    assert_eq!(pause(&host, &id, 2, "A boat comes in.")["judged"], true);
    assert_eq!((stage.logged("heard").len(), stage.asked().len()), (1, 3));

    // With a model and instructions of its own it listens again.
    stage.wakes(&[false]);
    set(
        LISTENER,
        json!({"model": "gpt-5.5-fast", "prompt": "Wake for boats."}),
    );
    assert_eq!(pause(&host, &id, 3, "It is a small one.")["judged"], true);
    assert_eq!(stage.asked().len(), 3);
    let ran = json!({"model": "gpt-5.5-fast", "effort": "low", "instructions": "Wake for boats."});
    assert_eq!(stage.logged("listened").pop().unwrap(), ran);

    let (code, module) = host.ask("POST", &format!("{LISTENER}/reset"), None);
    assert_eq!(code, 200, "{module}");
    let row = janitor(&module, "live_listener");
    assert_eq!(row["customized"], false, "{row}");
    assert_eq!(row["current_config"]["default_tier"], "fast");
    assert_eq!(row["current_config"]["prompt"], LISTENS);
    assert_eq!(live_agent(&module)["customized"], false);
}

#[test]
fn what_is_said_while_the_fast_model_listens_is_in_what_the_careful_one_reads() {
    let stage = Stage::new("sot-meanwhile");
    let host = stage.start();
    let id = record(&host, "meanwhile");
    let hold = stage.place.root.join("hold-listener");
    std::fs::write(&hold, "").unwrap();
    let (first, second) = std::thread::scope(|scope| {
        let first = scope.spawn(|| talk(&host, &id, &[(0, "The fog is in.")], "note that"));
        wait_for("the listening", || !stage.logged("heard").is_empty());
        let settled = "Note that the lamp is broken.";
        let second = scope.spawn(|| talk(&host, &id, &[(1, settled)], "and the boat"));
        wait_for("the words", || timeline(&host, &id).len() == 2);
        std::fs::remove_file(&hold).unwrap();
        (first.join().unwrap(), second.join().unwrap())
    });
    let asked = stage.asked();
    assert_eq!((stage.logged("heard").len(), asked.len()), (1, 1));
    assert_eq!(asked[0]["stream"].as_array().unwrap().len(), 2);
    assert_eq!(asked[0]["unsettled"], "and the boat");
    assert_eq!(
        (&first["judged"], &second["judged"]),
        (&json!(true), &json!(false))
    );
    assert!(second["error"].is_null(), "{second}");
}

/// A `claude` that stays: it writes down that it started, what it was told, and answers each
/// message with the next of `answers`, or nothing to do. The answer `leave` is one that ends it.
/// Asked once, it answers from the same list and writes `alone`.
const STAYS: &str = r#"#!/usr/bin/env python3
import json
import sys
from pathlib import Path

root = Path("__ROOT__")


def keep(what, line):
    with open(root / what, "a", encoding="utf-8") as log:
        log.write(line + "\n")


def answer():
    answers = root / "answers"
    waiting = answers.read_text().splitlines() if answers.exists() else []
    answers.write_text("".join(line + "\n" for line in waiting[1:]))
    return waiting[0] if waiting else '{"actions": []}'


args = sys.argv[1:]
if "--input-format" not in args:
    asked = sys.stdin.read()
    keep("alone", json.dumps(asked[asked.index("INPUT:\n") + 7:asked.rindex("\nReturn only")]))
    print(answer())
    sys.exit(0)
assert "wake" not in Path(args[args.index("--system-prompt-file") + 1]).read_text(), args
keep("started", "1")
for n, line in enumerate(sys.stdin):
    said = json.loads(line)["message"]["content"]
    keep("told", said[said.index("INPUT:\n") + 7:])
    # The first message shows it around: it is answered, and nobody acts on that.
    told = answer() if n else '{"actions": []}'
    if told == "leave":
        sys.exit(1)
    print(json.dumps({"type": "system", "subtype": "init"}))
    print(json.dumps({"type": "result", "is_error": False, "result": told}), flush=True)
"#;

#[test]
fn the_model_that_acts_stays_for_the_recording_and_is_told_what_is_new() {
    let stage = Stage::new("sot-stays");
    let claude = stage.place.root.join("claude");
    program(
        &claude,
        &STAYS.replace("__ROOT__", stage.place.root.to_str().unwrap()),
    );
    let world = [("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap())];
    let host = stage.place.start_in(OWNER, &[], &world);
    let deep = json!({"deep": {"backend": "claude", "model": "claude-opus-5-6"}});
    let (status, set) = host.ask("PATCH", "/janitors/defaults", Some(&deep));
    assert_eq!(status, 200, "{set}");
    let (status, set) = host.ask("PATCH", LISTENER, Some(&json!({"enabled": false})));
    assert_eq!(status, 200, "{set}");

    let id = record(&host, "stays");
    let theme = json!({"key": "appearance.theme", "value": "harbor-dark"});
    let video = json!({"id": "harbor-tour"});
    let sent = with_phone(&host, || {
        let quiet = pause(&host, &id, 0, "The harbor is calm in the morning.");
        assert_eq!(
            (&quiet["judged"], &quiet["decided"]),
            (&json!(true), &json!([]))
        );
        stage.answers(&[&wants("setting.set", &theme, 1, false)]);
        let dark = pause(&host, &id, 1, "Make this dark, by the way.");
        assert_eq!(dark["actions"][0]["status"], "applied", "{dark}");
        // It is gone in the middle: the question is asked by itself, and done once.
        stage.answers(&["leave", &wants("open.video", &video, 2, false)]);
        let played = pause(&host, &id, 2, "And show me the harbor tour.");
        assert_eq!(played["actions"][1]["status"], "applied", "{played}");
    });
    let did: Vec<&str> = sent.iter().map(|(what, _)| what.as_str()).collect();
    assert_eq!(did, ["setting.set", "open.video"]);

    assert_eq!(stage.logged("started").len(), 1);
    let told = stage.logged("told");
    assert_eq!(told.len(), 4, "{told:?}");
    assert_eq!(told[0]["stream"], json!([]));
    assert!(told[0]["can"].as_array().is_some_and(|can| !can.is_empty()));
    let words = |told: &Value| -> Vec<u64> {
        let stream = told["stream"].as_array().unwrap().iter();
        stream.map(|row| row["segment"].as_u64().unwrap()).collect()
    };
    assert_eq!(
        (words(&told[1]), words(&told[2]), words(&told[3])),
        (vec![0], vec![1], vec![2])
    );
    assert!(told[2]["agents"].is_null(), "{}", told[2]);
    assert_eq!(told[3]["done"][0]["status"], "applied");
    // Alone it is shown everything.
    let alone: Value = serde_json::from_str(stage.logged("alone")[0].as_str().unwrap()).unwrap();
    assert_eq!(words(&alone), [0, 1, 2]);
}

#[test]
fn phone_actions_run_without_a_tap_and_their_receipts_drive_undo() {
    let stage = Stage::new("sot-phone-actions");
    let host = stage.start();
    let session = host.new_agent("Harbor");
    let clip = record(&host, "earlier");
    finish(&host, &clip);
    let id = record(&host, "commands");
    let mut state = phone_state();
    let menu = json!({"tabs":["chats","recordings"],"pinned_dashboards":[]});
    state["settings"]["menubar"] = menu.clone();
    state["settings"]["voice.speed"] = json!(1);
    state["ui"]["composer_text"] = json!("first");
    state["ui"]["active_chat"] = json!(session);
    state["supported_actions"] = json!([
        "agent.prompt",
        "chat.archive",
        "chat.unarchive",
        "recording.play",
        "recording.rename",
        "recording.search",
        "composer.append",
        "composer.set"
    ]);
    let chat = json!({"session":session});
    let cases = [
        ("chat.archive", chat.clone(), "chat.unarchive", chat.clone()),
        ("chat.unarchive", chat.clone(), "chat.archive", chat),
        (
            "menubar.remove",
            json!({"tab":"recordings"}),
            "menubar.set",
            menu,
        ),
        (
            "setting.patch",
            json!({"patch":{"voice.speed":2,"appearance":{"theme":"night"}}}),
            "setting.patch",
            json!({"patch":{"voice.speed":1,"appearance.theme":"harbor-light"}}),
        ),
        (
            "recording.play",
            json!({"id":clip}),
            "recording.play",
            json!({"id":clip}),
        ),
        (
            "recording.rename",
            json!({"id":clip,"title":"new"}),
            "recording.rename",
            json!({"id":clip,"title":"Thinking aloud"}),
        ),
        (
            "composer.append",
            json!({"text":" second"}),
            "composer.set",
            json!({"text":"first","session":session}),
        ),
        ("recording.search", json!({"text":"boats"}), "", Value::Null),
    ];
    let mut expected = Vec::new();
    let sent = with_phone(&host, || {
        for (i, (what, params, back, old)) in cases.into_iter().enumerate() {
            stage.answers(&[&wants(what, &params, i as u32, false)]);
            let said =
                json!({"segments":[{"seq":i,"text":format!("Action {i}")}],"phone_state":state});
            let (code, result) =
                host.ask("POST", &format!("{}/pauses", live_path(&id)), Some(&said));
            assert_eq!(code, 200, "{result}");
            let action = &result["actions"][i];
            assert_eq!(action["status"], "applied", "{result}");
            expected.push((what.to_owned(), params));
            if back.is_empty() {
                assert!(action["undo"].is_null());
            } else {
                let (code, taken) = tap(&host, &id, action, "undo");
                assert_eq!((code, &taken["status"]), (200, &json!("undone")), "{taken}");
                expected.push((back.to_owned(), old));
            }
        }
    });
    assert_eq!(sent, expected);
    let input = &stage.asked()[0];
    let can = input["can"].as_array().unwrap();
    assert!(!can.iter().any(|row| row["do"] == "agent.prompt"));
    assert_eq!(
        can.iter()
            .filter(|row| row["do"] == "agent.message")
            .count(),
        1
    );
}

#[test]
fn neither_the_phone_nor_the_model_can_approve_sensitive_actions() {
    let stage = Stage::new("sot-protected");
    let host = stage.start();
    let home = bound_privacy::own_home(&stage.place, "private-home");
    let private = bound_privacy::bound_agent(&host, "Quiet", &home);
    let id = record(&host, "protected");
    let mut state = phone_state();
    state["ui"]["active_chat"] = json!(private);
    state["ui"]["composer_text"] = json!("withheld draft");
    let mut actions = Vec::new();
    for what in [
        "pod_provider.connect_oauth",
        "pod_provider.top_up_sandbox",
        "store.purchase",
        "host.remove",
        "lockdown.start",
        "call.start",
        "recording.delete",
        "composer.send",
        "composer.clear",
        "chat.archive",
        "agent.prompt",
    ] {
        state["commands"].as_array_mut().unwrap().push(json!({
            "id":what,"category":"test","description":what,"params_schema":{},"available":true,"reversible":true
        }));
        let one: Value =
            serde_json::from_str(&wants(what, &json!({"session":private}), 0, false)).unwrap();
        actions.push(one["actions"][0].clone());
    }
    stage.answers(&[&json!({"actions":actions}).to_string()]);
    let said = json!({"segments":[{"seq":0,"text":"Test the boundaries"}],"phone_state":state});
    let (code, result) = host.ask("POST", &format!("{}/pauses", live_path(&id)), Some(&said));
    assert_eq!(code, 200, "{result}");
    let kept = result["actions"].as_array().unwrap();
    assert_eq!(kept.len(), actions.len());
    assert!(
        kept.iter()
            .all(|row| row["status"] == "waiting" && row["asks"] == "cannot_be_undone"),
        "{result}"
    );
    assert!(!stage.asked()[0].to_string().contains("withheld draft"));
    assert_eq!(
        host.get(&format!("/client-control/devices/{PHONE}/pending"))["commands"],
        json!([])
    );
}

#[test]
fn a_draft_edit_cannot_follow_the_user_into_a_different_chat() {
    let stage = Stage::new("sot-draft-target");
    let host = stage.start();
    let first = host.new_agent("First");
    let second = host.new_agent("Second");
    let id = record(&host, "draft");
    let mut state = phone_state();
    state["supported_actions"] = json!(["composer.clear", "composer.set"]);
    state["ui"]["active_chat"] = json!(first);
    state["ui"]["composer_text"] = json!("first draft");
    stage.answers(&[&wants("composer.clear", &json!({}), 0, false)]);
    let hold = stage.place.root.join("hold");
    std::fs::write(&hold, "").unwrap();
    let said = json!({"segments":[{"seq":0,"text":"Clear this draft"}],"phone_state":state});
    let (code, result) = std::thread::scope(|scope| {
        let pause =
            scope.spawn(|| host.ask("POST", &format!("{}/pauses", live_path(&id)), Some(&said)));
        wait_for("the draft to be seen", || !stage.asked().is_empty());
        state["ui"]["active_chat"] = json!(second);
        state["ui"]["composer_text"] = json!("second draft");
        host.post("/client-control/state", state.clone());
        std::fs::remove_file(&hold).unwrap();
        pause.join().unwrap()
    });
    assert_eq!(code, 200, "{result}");
    assert_eq!(
        result["actions"][0]["error"], "the active chat changed",
        "{result}"
    );
    assert_eq!(
        host.get(&format!("/client-control/devices/{PHONE}/pending"))["commands"],
        json!([])
    );
}

#[test]
fn each_check_says_what_a_model_made_of_the_words_and_why() {
    let stage = Stage::new("sot-checks");
    let host = stage.start();
    let info = host.get("/server-info");
    assert_eq!(info["contract"]["features"]["live_agent_inspector"], 334);
    let id = record(&host, "checks");
    let fresh = host.get(&live_path(&id));
    assert_eq!(
        (&fresh["checks"], &fresh["unsettled"]),
        (&json!([]), &json!(""))
    );

    stage.wakes(&[false, true, true]);
    stage.answers(&[
        r#"{"reason": "The note is\n not finished.", "actions": []}"#,
        &wants_live("lockdown.note_add", &json!({"text": "The lamp is broken"})),
    ]);
    let quiet = talk(&host, &id, &[(0, "The fog is in.")], "and the");
    let mut said = vec![check("listener", "quiet", heard_as(false))];
    assert_eq!(checks(&quiet), said);
    let first = &quiet["checks"][0];
    let mut keys: Vec<_> = first.as_object().unwrap().keys().cloned().collect();
    keys.sort();
    let all = [
        "action_ids",
        "at_ms",
        "excerpt",
        "id",
        "latency_ms",
        "outcome",
        "reason",
        "segment",
        "stage",
    ];
    assert_eq!(keys, all, "{first}");
    assert!(first["id"].as_str().unwrap().starts_with("chk_"), "{first}");
    assert!(first["at_ms"].is_i64() && first["latency_ms"].is_u64());
    assert_eq!(first["segment"], 0);
    assert_eq!(first["excerpt"], "The fog is in. and the");
    assert_eq!(first["action_ids"], json!([]));

    // Woken, the other waits for the rest, and then acts.
    let half = talk(&host, &id, &[], "and note that the lamp");
    said.push(check("listener", "woke", heard_as(true)));
    said.push(check("handler", "waited", "The note is not finished."));
    assert_eq!(checks(&half), said);
    let whole = "and note that the lamp is broken";
    let done = talk(&host, &id, &[], whole);
    said.push(check("listener", "woke", heard_as(true)));
    said.push(check("handler", "acted", "They asked for it."));
    assert_eq!(checks(&done), said);
    assert_eq!(done["checks"][4]["action_ids"], done["decided"], "{done}");
    assert_eq!(done["decided"].as_array().unwrap().len(), 1);

    // An app that looks in while the user talks sees the words that have not settled as well.
    let live = host.get(&live_path(&id));
    assert_eq!(
        (&live["unsettled"], checks(&live)),
        (&json!(whole), said.clone())
    );
    // Neither model answers: that is told too, and the words are read by the other at once.
    std::fs::write(stage.place.root.join("wakes"), "fail\n").unwrap();
    stage.answers(&["fail"]);
    let failed = talk(&host, &id, &[(1, "And note that the lamp is broken.")], "");
    assert_eq!(failed["judged"], false, "{failed}");
    let last: Vec<_> = checks(&failed).split_off(5);
    let last: Vec<_> = last
        .iter()
        .map(|(stage, outcome, _)| (&**stage, &**outcome))
        .collect();
    assert_eq!(last, [("listener", "error"), ("handler", "error")]);
    assert_eq!(failed["checks"][6]["reason"], failed["error"]);
    assert_eq!(host.get(&live_path(&id))["unsettled"], "");

    // They are the recording's: a restart and the save leave them, and its deletion takes them.
    host.kill();
    let host = stage.start();
    finish(&host, &id);
    let path = format!("/recordings/{id}/live-agent");
    let kept = host.get(&path);
    assert_eq!(
        (&kept["checks"], &kept["unsettled"]),
        (&failed["checks"], &json!(""))
    );
    assert_eq!(
        host.ask("DELETE", &format!("/recordings/{id}"), None).0,
        200
    );
    assert_eq!(host.ask("GET", &path, None).0, 404);
    let db = rusqlite::Connection::open_with_flags(
        stage.place.root.join("data/recordings.sqlite"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    let left = db.query_row("SELECT count(*) FROM live_checks", [], |row| {
        row.get::<_, i64>(0)
    });
    assert_eq!(left.unwrap(), 0);
}

#[test]
fn a_reading_that_was_switched_off_meanwhile_is_told_as_skipped() {
    let stage = Stage::new("sot-skipped");
    let host = stage.start();
    let id = record(&host, "skipped");
    let note = wants("lockdown.note_add", &json!({"text": "Lamp"}), 0, false);
    stage.answers(&[&note, &note]);
    let hold = stage.place.root.join("hold");
    // For this recording, and then for every one in the settings.
    let off = json!({"enabled": false, "device_id": PHONE});
    let on = json!({"enabled": true, "device_id": PHONE});
    let ways = [
        (live_path(&id), "PUT", "for this recording"),
        (SETTINGS.to_owned(), "PATCH", "settings"),
    ];
    for (n, (path, method, why)) in ways.iter().enumerate() {
        let field = |set: &Value| match *method {
            "PATCH" => json!({"enabled": set["enabled"]}),
            _ => set.clone(),
        };
        std::fs::write(&hold, "").unwrap();
        std::thread::scope(|scope| {
            let words = format!("Note the lamp, {n}.");
            let (host, id) = (&host, &id);
            let reading = scope.spawn(move || pause(host, id, u32::try_from(n).unwrap(), &words));
            wait_for("the reading", || stage.asked().len() == n + 1);
            assert_eq!(host.ask(method, path, Some(&field(&off))).0, 200);
            std::fs::remove_file(&hold).unwrap();
            let answer = reading.join().unwrap();
            let last = answer["checks"].as_array().unwrap().last().unwrap().clone();
            assert_eq!(
                (&last["stage"], &last["outcome"]),
                (&json!("handler"), &json!("skipped"))
            );
            assert!(last["reason"].as_str().unwrap().contains(why), "{last}");
            assert_eq!(last["action_ids"], json!([]));
        });
        assert_eq!(host.ask(method, path, Some(&field(&on))).0, 200);
    }
    assert_eq!(host.get("/lockdown/notes")["notes"], json!([]));
}

/// Put after the stand-in for `agy acp`: it answers with the next of `wakes`, or not to wake. The
/// answer `leave` is one that ends it. A conversation is named by the process that has it.
const LISTENS_ON: &str = r#"
def listen(mid, sid, _):
    path = os.path.join(here, "wakes")
    waiting = open(path).read().splitlines() if os.path.exists(path) else []
    with open(path, "w") as left:
        left.write("".join(line + "\n" for line in waiting[1:]))
    said = waiting[0] if waiting else '{"wake": false}'
    if said == "leave":
        os._exit(1)
    text(sid, "agent_message_chunk", said)
    result(mid, {"stopReason": "end_turn"})


opened = iter(range(1000))
serve(listen, lambda: f"{os.getpid()}-{next(opened)}")
"#;

#[test]
fn the_model_that_listens_stays_too_and_hears_everything_anew_each_time() {
    let stage = Stage::new("sot-listener-stays");
    let root = &stage.place.root;
    let agy = root.join("agy");
    let (fake, _) = (super::agy_acp::FAKE.split_once("\nif __name__ ==")).unwrap();
    program(&agy, &format!("{fake}{LISTENS_ON}"));
    let world = [
        ("HOME", root.to_str().unwrap()),
        ("CLARP_CODEX_PROGRAM", &stage.codex),
        ("CLARP_AGY_PROGRAM", agy.to_str().unwrap()),
    ];
    let host = stage.place.start_in(OWNER, &[], &world);
    let both = json!({
        "deep": {"backend": "codex", "model": "gpt-5.4"},
        "fast": {"backend": "agy-acp", "model": "gemini-4-neon"},
    });
    let (status, set) = host.ask("PATCH", "/janitors/defaults", Some(&both));
    assert_eq!(status, 200, "{set}");

    let id = record(&host, "listener-stays");
    let wakes = |next: &str| std::fs::write(root.join("wakes"), next).unwrap();
    pause(&host, &id, 0, "The fog is in.");
    pause(&host, &id, 1, "The pier is quiet.");
    assert_eq!(stage.asked().len(), 0);
    wakes(r#"{"wake": true}"#);
    pause(&host, &id, 2, "Note that the lamp is broken.");
    assert_eq!(stage.asked().len(), 1);
    // It is gone in the middle: the one that acts looks for itself.
    wakes("leave");
    let read = pause(&host, &id, 3, "And that the door sticks.");
    assert_eq!(read["judged"], true, "{read}");
    assert_eq!(stage.asked().len(), 2);

    let sent = stage.logged("acp.log");
    let heard: Vec<(&str, Vec<u64>)> = (sent.iter())
        .filter(|sent| sent["method"] == "session/prompt")
        .map(|sent| {
            let said = sent["params"]["prompt"][0]["text"].as_str().unwrap();
            let shown: Value = serde_json::from_str(&said[said.find('{').unwrap()..]).unwrap();
            let stream = shown["stream"].as_array().unwrap().iter();
            let words = stream.map(|row| row["segment"].as_u64().unwrap()).collect();
            (sent["params"]["sessionId"].as_str().unwrap(), words)
        })
        .collect();
    let (process, _) = heard[0].0.split_once('-').unwrap();
    let anew = |n: u64| (format!("{process}-{n}"), (0..=n).collect::<Vec<_>>());
    let heard: Vec<_> = (heard.into_iter())
        .map(|(conversation, words)| (conversation.to_owned(), words))
        .collect();
    assert_eq!(heard, [anew(0), anew(1), anew(2), anew(3)]);
}
