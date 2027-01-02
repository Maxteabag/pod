//! Who a command to an app is from (feature `client_control_by_agent`): nobody where it is the
//! user's own, and otherwise an agent or a script by name, with whether the user had asked for it.
use super::super::bound_privacy::tool_as;
use super::attribution::{APP, COMMANDS, PENDING, phone, receipt};
use super::*;

/// What a command is from that no agent can be named for.
const SCRIPT: &str = "a script or tool without a turn";

/// Both fields are there also where they name nobody.
fn is_from(told: &Value, by: &Value, turn: &Value) {
    assert_eq!(told.get("by_agent"), Some(by), "{told}");
    assert_eq!(told.get("turn"), Some(turn), "{told}");
}

fn waits(host: &Host, key: &str) -> Vec<Value> {
    let (status, waits) = host.ask_as(key, "GET", PENDING, None);
    assert_eq!(status, 200, "{waits}");
    waits["commands"].as_array().unwrap().clone()
}

#[test]
fn an_app_is_told_by_name_who_has_it_do_something_and_nobody_where_its_user_does() {
    let place = Place::new("app-by-agent");
    let host = place.start_with_token(OWNER);
    let info = host.get("/server-info");
    assert_eq!(info["contract"]["features"]["client_control_by_agent"], 394);
    let key = phone(&host);
    let tools = clarp_host::tool_token(OWNER);
    host.new_agent("Cedar");
    let mut events = stream(&host, &key);
    let named = |name: &str| (json!(name), json!("person"));
    let nobody = (Value::Null, Value::Null);
    for (token, actor, (by, turn)) in [
        // The user's own is nobody's, whatever it calls itself.
        (OWNER, json!("nightly"), nobody.clone()),
        (OWNER, Value::Null, nobody.clone()),
        (key.as_str(), json!("user"), nobody),
        // Of a script the Host knows only what it calls itself. It is never nobody, nor the user.
        (tools.as_str(), json!("nightly"), named("nightly")),
        (tools.as_str(), json!(" User "), named(SCRIPT)),
        // Nor does it pass for an agent, whose name an organization would write down then.
        (tools.as_str(), json!("Cedar"), named(SCRIPT)),
        (tools.as_str(), json!("night\nrun"), named("night run")),
        (tools.as_str(), json!("  "), named(SCRIPT)),
        (tools.as_str(), Value::Null, named(SCRIPT)),
    ] {
        let mut body = json!({"target": APP, "action": "window.pointer", "params": {}});
        if actor.is_string() {
            body["actor"] = actor.clone();
        }
        let (status, sent) = host.ask_as(token, "POST", COMMANDS, Some(&body));
        assert_eq!(status, 200, "{actor}: {sent}");
        let sent = &sent["commands"][0];
        let id = sent["command_id"].as_str().unwrap();
        let kept = || host.get(&format!("{COMMANDS}/{id}"));
        for told in [sent, &event(&mut events), &waits(&host, &key)[0], &kept()] {
            assert_eq!(told["command_id"], id);
            is_from(told, &by, &turn);
        }
        assert_eq!(receipt(&host, &key, id), 200);
        is_from(&kept(), &by, &turn);
        let history = host.get("/client-control/history?limit=1");
        is_from(&history["commands"][0], &by, &turn);
    }
}

/// A stand-in for Claude Code: each of its turns leaves its token in a folder, and goes on until
/// that note is gone.
pub(crate) struct HeldTurns(PathBuf);

impl HeldTurns {
    pub(crate) fn new(place: &Place) -> Self {
        let turns = place.root.join("turns");
        std::fs::create_dir(&turns).unwrap();
        let note = format!("\"{}/$$\"", turns.display());
        let answers = STAND_IN_ANSWERS.replace("msg_1", "msg_'\"$$\"'");
        let script = format!(
            "#!/bin/sh\nread -r message\nprintf '%s' \"$CLARP_PROVIDER_TURN\" > {note}\n\
             while [ -e {note} ]; do sleep 0.1; done\n{answers}"
        );
        program(&place.root.join("claude"), &script);
        Self(turns)
    }

    fn note(&self) -> Option<PathBuf> {
        let mut notes = std::fs::read_dir(&self.0).unwrap();
        notes.next().map(|note| note.unwrap().path())
    }

    /// The token of the turn that runs, once one does.
    pub(crate) fn begins(&self) -> String {
        let mut turn = String::new();
        wait_for("a turn to begin", || {
            let token = self
                .note()
                .and_then(|note| std::fs::read_to_string(note).ok());
            turn = token.unwrap_or_default();
            !turn.is_empty()
        });
        turn
    }

    pub(crate) fn ends(&self) {
        std::fs::remove_file(self.note().unwrap()).unwrap();
    }
}

#[test]
fn a_command_keeps_whether_the_user_had_asked_its_agent_for_it_when_it_was_sent() {
    let place = Place::new("app-whose-turn");
    let turns = HeldTurns::new(&place);
    let claude = place.root.join("claude");
    let world = [("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap())];
    let host = place.start_in(OWNER, &[], &world);
    let key = phone(&host);
    let tools = clarp_host::tool_token(OWNER);
    // Its settings were kept, so that somebody can take back what became of them.
    let mut app = state(APP, "ios", "plain");
    app["supported_actions"] = json!(["window.pointer", "preset.apply"]);
    let (status, said) = host.ask_as(&key, "POST", "/client-control/state", Some(&app));
    assert_eq!(status, 200, "{said}");
    let of_the_app = |what: &str| format!("/client-control/devices/{APP}/{what}");
    host.post(&of_the_app("snapshot"), json!({}));
    host.post("/send-settings", json!({"while_busy": "after_turn"}));
    let made = host.post("/agents", json!({"name": "Aster", "backend": "claude"}));
    let agent = made["session"].as_str().unwrap();

    let (begins, ends) = (|| turns.begins(), || turns.ends());
    let says = |token: &str, id: &str| {
        let body = json!({"session": agent, "text": "Open my drafts", "client_msg_id": id});
        let (status, said) = host.ask_as(token, "POST", "/send", Some(&body));
        assert_eq!(status, 200, "{said}");
    };
    let in_turn = |turn: &str, method: &str, path: &str, body: Value| -> Value {
        let headers = [("content-type", "application/json"), ("x-clarp-turn", turn)];
        let body = body.to_string();
        let answered = fetch(&host, &tools, method, path, &headers, body.as_bytes());
        assert_eq!(answered.status, 200, "{}", answered.text());
        serde_json::from_slice(&answered.body).unwrap()
    };
    let points = |turn: &str| {
        let body =
            json!({"target": APP, "action": "window.pointer", "params": {}, "actor": "user"});
        in_turn(turn, "POST", COMMANDS, body);
    };

    // The user asked for it, over HTTP and with the agent's own command, and for a setting to be
    // taken back.
    says(OWNER, "asked");
    let turn = begins();
    points(&turn);
    in_turn(&turn, "POST", &of_the_app("rollback"), json!({}));
    let words = ["pod-app", "do", "window.pointer", "--device", APP];
    let (exit, out, err) = tool_as(&host, &place.root, &turn, &words);
    assert_eq!(exit, 0, "{out}{err}");
    // Their next message is an agent's once that agent has put it in other words.
    says(OWNER, "reworded");
    let other = json!({"text": "Open my notes"});
    in_turn(&turn, "PUT", "/turn-queue/reworded", other);
    ends();
    points(&begins());

    // The app was away until now, and the agent is in another turn. What it did in the one
    // before was asked for all the same.
    let waiting = waits(&host, &key);
    let whose = |waiting: &[Value]| -> Vec<Value> {
        let aster = json!("Aster");
        assert!(waiting.iter().all(|told| told["by_agent"] == aster));
        waiting.iter().map(|told| told["turn"].clone()).collect()
    };
    assert_eq!(whose(&waiting), ["owner", "owner", "owner", "person"]);

    // What an app sends while an agent uses it, its user did not ask for.
    says(&key, "driven");
    ends();
    points(&begins());
    for told in waits(&host, &key) {
        let id = told["command_id"].as_str().unwrap();
        assert_eq!(receipt(&host, &key, id), 200);
    }
    // And once nobody else uses it, they did.
    says(&key, "own");
    ends();
    points(&begins());
    // Nor did they ask for what somebody else tells the agent.
    says(&tools, "told");
    ends();
    points(&begins());

    host.kill();
    let host = place.start_in(OWNER, &[], &world);
    assert_eq!(whose(&waits(&host, &key)), ["owner", "person"]);
    let history = host.get(&format!("/client-control/history?device={APP}"));
    let mut said = whose(history["commands"].as_array().unwrap());
    said.reverse();
    let by_the_user = [
        "owner", "owner", "owner", "person", "person", "owner", "person",
    ];
    assert_eq!(said, by_the_user);
    ends();
}
