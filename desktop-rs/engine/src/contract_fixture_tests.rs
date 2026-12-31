//! Runs the golden scenarios in `contract/fixtures` through the code the
//! desktop ships: the engine's reads, its event handling, its sends and the
//! conversation they fill, and the shared audio journal.
//!
//! Three things read differently here than in the reducer the fixtures were
//! written from:
//!
//! - The desktop has no separate `drop_cache` step. The rows held stay on
//!   screen until the read that replaces them is answered, so a fixture that
//!   expects a drop must name the rows left at the end (`turn_ids`).
//! - `delivered` and `pending` are the contract's: whether the Host's row for a
//!   send has come back in `/log`. The bubble's own "sending" mark goes with
//!   the answer to `POST /send` (CLIENT-SEND-500).
//! - An answered send asks for a delta by itself; that read is asserted in the
//!   `send` step and is not one of the scenario's effects.

use std::collections::HashMap;
use std::path::Path;

use clarp_core::audio_journal::Journal;
use clarp_core::chat_key::Session;
use clarp_core::conversation::LoadKind;
use clarp_core::json::Object;
use clarp_core::protocol::{BUSY_STATES, is_busy_state};
use clarp_net::ApiReply;
use serde_json::{Value, json};

use crate::Engine;

const AREAS: [&str; 5] = ["audio", "delivery", "sse", "state", "sync"];
const SESSION: &str = "rachel";

fn fixtures() -> Vec<(String, Value)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contract/fixtures");
    let mut found = Vec::new();
    for area in AREAS {
        let mut files: Vec<_> = std::fs::read_dir(root.join(area))
            .expect("the fixture area exists")
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|kind| kind == "json"))
            .collect();
        files.sort();
        for file in files {
            let body = std::fs::read_to_string(&file).unwrap();
            let name = format!("{area}/{}", file.file_stem().unwrap().to_string_lossy());
            found.push((name, serde_json::from_str(&body).expect("a fixture is JSON")));
        }
    }
    found
}

/// A fixture may leave a client out, and then says why.
fn covers_the_desktop(name: &str, fixture: &Value) -> bool {
    let Some(clients) = fixture.get("clients") else { return true };
    let clients = clients.as_array().expect("clients is a list");
    let covered = clients.iter().any(|client| client == "desktop");
    let reason = fixture["client_scope_reason"].as_str().unwrap_or_default();
    assert!(covered || !reason.is_empty(), "{name} leaves the desktop out without a reason");
    covered
}

fn object(value: Value) -> Object {
    match value {
        Value::Object(object) => object,
        other => panic!("not an object: {other}"),
    }
}

struct Scenario {
    engine: Engine,
    /// The reads the engine asked for, in order.
    effects: Vec<&'static str>,
    /// The number of the last read this scenario has accounted for.
    seen: u64,
    /// The read a `beginFetch` step stands for.
    begun: Option<u64>,
    /// The engine mints each send's id: the fixture's id for it, and back.
    minted: HashMap<String, String>,
    replays: Vec<bool>,
}

impl Scenario {
    fn new() -> Self {
        let config = crate::Config {
            // Nothing listens here, and the engine is never pumped: every
            // answer comes from the fixture.
            base_url: "http://127.0.0.1:1".into(),
            token: String::new(),
            settings: clarp_core::settings::Settings::in_memory(),
            workspace_store: None,
            keyring: false,
            transcript_cache: None,
            form_events: None,
        };
        Self {
            engine: Engine::new(config, || {}).unwrap(),
            effects: Vec::new(),
            seen: 0,
            begun: None,
            minted: HashMap::new(),
            replays: Vec::new(),
        }
    }

    fn outstanding(&self) -> Option<(u64, LoadKind)> {
        self.engine.outage.log_sent.get(SESSION).copied()
    }

    /// The read the engine sent since the last look, if any.
    fn new_read(&mut self) -> Option<LoadKind> {
        let sent = self.engine.outage.log_seq;
        let count = sent - std::mem::replace(&mut self.seen, sent);
        assert!(count <= 1, "{count} reads for one step");
        (count == 1).then(|| self.outstanding().expect("the read is outstanding").1)
    }

    fn note_effects(&mut self) {
        match self.new_read() {
            Some(LoadKind::Tail | LoadKind::Replace) => self.effects.push("fetch_tail"),
            Some(LoadKind::Delta) => self.effects.push("fetch_delta"),
            Some(LoadKind::Older) => self.effects.push("fetch_older"),
            None => {}
        }
    }

    fn answer_log(&mut self, response: Value) {
        let (number, kind) = self.outstanding().expect("a read to answer");
        let mode = match kind {
            LoadKind::Tail => "tail",
            LoadKind::Replace => "replace",
            LoadKind::Delta => "delta",
            LoadKind::Older => "older",
        };
        let tag = format!("history:{number}:log-{mode}:{SESSION}");
        self.engine.handle_reply(ApiReply::Json { tag, object: object(response).into() });
    }

    /// A `/log` answer. A fixture may hand one over that no step asked for
    /// (the user scrolled up, a timer ran): the desktop then asks first.
    fn log(&mut self, mode: &str, response: &Value) {
        if self.outstanding().is_none() {
            match mode {
                "delta" => self.engine.request_delta(SESSION),
                "older" => self.engine.load_older(&Session::new(SESSION)),
                other => panic!("a {other} page nothing asked for"),
            }
            self.new_read();
        }
        let asked = self.outstanding().expect("the read was sent").1;
        let fits = match mode {
            "tail" => matches!(asked, LoadKind::Tail | LoadKind::Replace),
            "delta" => asked == LoadKind::Delta,
            "older" => asked == LoadKind::Older,
            other => panic!("unknown log mode {other}"),
        };
        assert!(fits, "the fixture answers a {mode}, the desktop asked for {asked:?}");
        let mut response = response.clone();
        for turn in response["turns"].as_array_mut().expect("turns") {
            let id = turn["id"].as_str().unwrap_or_default();
            if let Some(minted) = id.strip_prefix("u-").and_then(|id| self.minted.get(id)) {
                turn["id"] = json!(format!("u-{minted}"));
            }
        }
        self.answer_log(response);
    }

    /// The user sends; the bubble is shown before the Host answers.
    fn send(&mut self, id: &str, text: &str) {
        let before = self.engine.conversations.get(SESSION).map_or(0, |c| c.len());
        self.engine.send_to(&Session::new(SESSION), text, false);
        let rows = self.engine.conversations[SESSION].rows();
        assert_eq!(rows.len(), before + 1);
        let row = rows.last().unwrap();
        assert!(row.pending && row.text == text);
        let minted = row.id.strip_prefix("u-").expect("a send's row id").to_owned();
        self.minted.insert(id.to_owned(), minted);
    }

    fn send_tag(&self, id: &str) -> String {
        let client = &self.minted[id];
        let (_, token) = &self.engine.deliveries[client];
        format!("send:{token}:{client}")
    }

    /// `POST /send` is answered 2xx, and the chat reads what followed.
    fn accept(&mut self, id: &str) {
        let tag = self.send_tag(id);
        self.engine.handle_reply(ApiReply::Json { tag, object: object(json!({"ok": true})).into() });
        assert_eq!(self.new_read(), Some(LoadKind::Delta), "an answered send reads the chat");
    }

    /// The first try fails on the way; the user presses Resend.
    fn retry(&mut self, id: &str) {
        let before = self.engine.conversations[SESSION].len();
        let row = format!("u-{}", self.minted[id]);
        assert!(self.engine.resend_failed(&Session::new(SESSION), &row), "the failed row is sent again");
        assert_eq!(self.engine.conversations[SESSION].len(), before, "under its own id");
    }

    fn event(&mut self, event: &Value, rest: &[Value]) {
        self.engine.handle_event(event.as_object().expect("an event"));
        let kind = event["kind"].as_str().unwrap_or_default();
        if event["type"] == "agent-roster" && event["session"] == SESSION && kind == "relaunched" {
            // The event has the desktop read its list again; the row there
            // names the new conversation, which the next tail then holds.
            assert!(self.engine.snapshot_in_flight, "a relaunch reads the list again");
            let next = rest
                .iter()
                .find_map(|step| step.get("log"))
                .expect("a page after the relaunch");
            self.snapshot(&json!({
                "session": SESSION,
                "conversation_id": next["response"]["conversation_id"],
                "head_revision": next["response"]["latest_revision"],
            }));
        }
    }

    fn snapshot(&mut self, row: &Value) {
        self.engine.apply_snapshot(&object(json!({"agents": [row]})));
    }

    fn step(&mut self, step: &Value, rest: &[Value]) {
        let step = step.as_object().expect("a step is an object");
        assert_eq!(step.len(), 1, "one act per step: {step:?}");
        let (act, with) = step.iter().next().unwrap();
        match act.as_str() {
            "open" => self.engine.open_session(&Session::new(SESSION), false),
            "snapshot" => self.snapshot(with),
            "log" => self.log(with["mode"].as_str().expect("a mode"), &with["response"]),
            "sse" => self.event(with, rest),
            "beginFetch" => {
                if self.outstanding().is_none() {
                    assert_eq!(with, "delta");
                    self.engine.request_delta(SESSION);
                    self.new_read();
                }
                let (number, kind) = self.outstanding().expect("a read in flight");
                assert_eq!(with == "delta", kind == LoadKind::Delta);
                self.begun = Some(number);
            }
            "endFetch" => {
                // Answered by a `log` step already, or here with nothing new.
                let begun = self.begun.take().expect("a read begun");
                if self.outstanding().is_some_and(|(number, _)| number == begun) {
                    let held = &self.engine.conversations[SESSION];
                    let nothing = json!({
                        "conversation_id": held.conversation_id(), "turns": [],
                        "latest_revision": held.latest_revision(), "has_more": false,
                    });
                    self.answer_log(nothing);
                }
            }
            "send" => {
                let id = with["client_msg_id"].as_str().expect("client_msg_id");
                assert_eq!(with["session"], SESSION);
                if with["retry"] == true {
                    self.retry(id);
                } else {
                    self.send(id, with["text"].as_str().expect("text"));
                }
                let tried_again = rest.iter().filter_map(|step| step.get("send")).any(|later| {
                    later["retry"] == true && later["client_msg_id"] == id
                });
                if tried_again {
                    let tag = self.send_tag(id);
                    let message = "connection reset".into();
                    self.engine.handle_reply(ApiReply::Failed { tag, message, status: 0 });
                } else {
                    self.accept(id);
                }
            }
            "optimistic" => {
                let id = with["id"].as_str().and_then(|id| id.strip_prefix("u-"));
                self.send(id.expect("a send's id"), with["text"].as_str().expect("text"));
            }
            // Identity is checked with every page: there is nothing to run.
            "confirm" => {}
            "replayCheck" => {
                let clip = |id: &Value| object(json!({"type": "audio", "clip_id": id}));
                let mut journal = Journal::new(false);
                for id in with["seen"].as_array().expect("seen") {
                    let heard = clip(id);
                    assert_eq!(journal.offer(std::slice::from_ref(&heard)).len(), 1);
                    assert!(journal.begin(&heard));
                    journal.finish(&heard);
                }
                self.replays.push(journal.offer(&[clip(&with["clip_id"])]).is_empty());
            }
            other => panic!("unknown fixture step {other}"),
        }
        self.note_effects();
    }

    /// The ids of the rows held, sends under the fixture's own ids. `filed`:
    /// only those the Host has sent.
    fn ids(&self, filed: bool) -> Vec<String> {
        let Some(chat) = self.engine.conversations.get(SESSION) else { return Vec::new() };
        let shown = |id: &str| {
            let sent = self.minted.iter().find(|(_, minted)| id.strip_prefix("u-") == Some(minted));
            sent.map_or_else(|| id.to_owned(), |(fixture, _)| format!("u-{fixture}"))
        };
        chat.rows().iter().filter(|row| !filed || row.revision > 0).map(|row| shown(&row.id)).collect()
    }

    fn sends(&self, filed: bool) -> Vec<String> {
        let known = self.ids(true);
        let mut sends: Vec<String> = self.minted.keys().map(|id| format!("u-{id}")).collect();
        sends.sort();
        sends.retain(|id| known.contains(id) == filed);
        sends
    }

    fn expect(&self, what: &str, want: &Value, all: &Object) {
        let chat = || &self.engine.conversations[SESSION];
        let got = match what {
            "effects" => {
                let mut reads = want.clone();
                let steps = reads.as_array_mut().expect("effects");
                let named = steps.len();
                steps.retain(|effect| effect != "drop_cache");
                assert!(steps.len() == named || all.contains_key("turn_ids"), "a drop names no rows");
                assert_eq!(json!(self.effects), reads, "effects");
                return;
            }
            "cursor" => json!(chat().latest_revision()),
            "turn_ids" => json!(self.ids(true)),
            "visible_ids" => json!(self.ids(false)),
            "texts" => json!(chat().rows().iter().map(|row| &row.text).collect::<Vec<_>>()),
            // A chat the Host does not have: empty, and not an error.
            "missing" => {
                assert!(!chat().history_failed() && chat().error().is_empty() && !chat().loading());
                json!(chat().is_empty())
            }
            "hasMore" => json!(chat().has_more()),
            "replays" => json!(self.replays),
            "delivered" => {
                json!(self.sends(true).iter().map(|id| &id[2..]).collect::<Vec<_>>())
            }
            "pending" => json!(self.sends(false)),
            "busy" => {
                let mut want: Vec<&str> = want.as_array().unwrap().iter().filter_map(Value::as_str).collect();
                let mut busy = BUSY_STATES.to_vec();
                want.sort_unstable();
                busy.sort_unstable();
                assert_eq!(busy, want, "busy");
                return;
            }
            "notBusy" => {
                for state in want.as_array().unwrap() {
                    assert!(!is_busy_state(state.as_str().unwrap()), "{state} is not busy");
                }
                return;
            }
            other => panic!("unsupported expectation {other}"),
        };
        assert_eq!(&got, want, "{what}");
    }
}

fn run(fixture: &Value) {
    let mut scenario = Scenario::new();
    let steps = fixture["steps"].as_array().expect("steps");
    for (at, step) in steps.iter().enumerate() {
        scenario.step(step, &steps[at + 1..]);
    }
    let expected = fixture["expect"].as_object().expect("expect");
    assert!(expected.contains_key("effects"));
    for (what, want) in expected {
        scenario.expect(what, want, expected);
    }
}

#[test]
fn every_contract_fixture_ends_in_the_expected_state() {
    let (covered, others): (Vec<_>, Vec<_>) =
        fixtures().into_iter().partition(|(name, fixture)| covers_the_desktop(name, fixture));
    for (name, fixture) in &others {
        eprintln!("not the desktop's: {name}: {}", fixture["client_scope_reason"]);
    }
    assert!(covered.len() >= 21, "the shared fixtures are there: {}", covered.len());
    let failed: Vec<&str> = covered
        .iter()
        .filter(|(_, fixture)| std::panic::catch_unwind(|| run(fixture)).is_err())
        .map(|(name, _)| name.as_str())
        .collect();
    assert!(failed.is_empty(), "fixtures that failed (each said why above): {failed:?}");
}
