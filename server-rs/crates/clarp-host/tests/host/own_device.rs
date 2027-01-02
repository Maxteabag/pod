//! A phone that an agent paired (feature `paired_device_confirm`). It works at once, and its user
//! says once that it is theirs before it shares anything or answers what only they may: on a device
//! that they use already or in a terminal on the computer, never on the phone itself.

use super::agent_capabilities::{Scene, scene};
use super::bound_privacy::{bound_agent, own_home};
use super::client_control::by_agent::HeldTurns;
use super::*;

const LINK: &str = "https://host.example:7690";

/// What the code of a pairing is handed in for.
fn exchanged(host: &Host, code: &Value) -> Value {
    let code = json!({ "code": code, "device_name": "" });
    let (status, paired) = host.ask_as("", "POST", "/pairing/exchange", Some(&code));
    assert_eq!(status, 201, "{paired}");
    paired["device"].clone()
}

fn text(of: &Value) -> String {
    of.as_str().unwrap().to_owned()
}

/// The agent of the scene pairs a phone: its token, and its id.
fn paired(at: &Scene, name: &str) -> (String, String) {
    let asked = json!({ "device_name": name, "scope": "full", "url": LINK });
    let issued = at.done("POST", "/pairing/issue", &asked);
    let phone = exchanged(&at.host, &issued["code"]);
    assert_eq!(phone["unconfirmed"], true, "{phone}");
    (text(&phone["token"]), text(&phone["device_id"]))
}

/// How the Host has this device now. `None`: it is paired no more.
fn device(host: &Host, id: &str) -> Option<Value> {
    let listed = host.get("/paired-devices")["devices"].take();
    let mut listed = listed.as_array().unwrap().clone().into_iter();
    listed.find(|one| one["device_id"] == id)
}

/// The questions that wait, by the device that each is about.
fn questions(host: &Host) -> Vec<(String, String)> {
    let waiting = host.get("/attention?decision_format=2");
    let asked = waiting["items"].as_array().unwrap().iter();
    let asked = asked.filter_map(|card| {
        let question = card["question"].as_str()?;
        let (_, named) = question.split_once(" paired “")?;
        let (named, _) = named.split_once("” with Pod. Is it a phone or computer of your own?")?;
        let resolve = format!("/decisions/{}/resolve", card["decision_id"].as_str()?);
        Some((named.to_owned(), resolve))
    });
    asked.collect()
}

fn yes() -> Value {
    json!({ "choice": "accepted", "expected_revision": 1 })
}

/// Whether what this phone asked was refused until its user says that it is theirs.
fn waits((status, said): (u16, Value)) -> bool {
    let waits = said["error"] == "device_unconfirmed";
    if waits {
        assert_eq!(status, 403, "{said}");
        let why = said["message"].as_str().unwrap();
        assert!(why.contains("pod-admin pair confirm"), "{why}");
    }
    waits
}

/// An artifact of this agent's.
fn trip(host: &Host, session: &str) -> String {
    let trip = json!({ "session": session, "type": "document", "title": "Our trip",
        "payload": { "content": "Made up." } });
    let (status, made) = host.ask("POST", "/artifacts", Some(&trip));
    assert_eq!(status, 201, "{made}");
    text(&made["artifact"]["artifact_id"])
}

#[test]
fn a_phone_that_an_agent_paired_is_its_users_after_one_yes_on_a_device_they_use() {
    let place = Place::new("own-device-yes");
    let at = scene(&place);
    let host = &at.host;
    let features = host.get("/server-info")["contract"]["features"].clone();
    assert_eq!(features["paired_device_confirm"], 395);
    let (phone, id) = paired(&at, "Phone one");
    assert_eq!(device(host, &id).unwrap()["unconfirmed"], true);
    let asks = |method: &str, path: &str, body: Value| {
        let body = (!body.is_null()).then_some(body);
        host.ask_as(&phone, method, path, body.as_ref())
    };

    // Its user writes there and answers what agents ask.
    let words = "Hello from the phone";
    let said = json!({ "session": at.open, "text": words, "client_msg_id": "hello" });
    assert_eq!(asks("POST", "/send", said).0, 200);
    wait_for("the message", || {
        let rows = host.turns(&at.open);
        rows.iter()
            .any(|row| row["id"] == "u-hello" && row["origin"] == "user")
    });
    let card = json!({ "session": at.open, "question": "Proceed?" });
    let asked = host.ask("POST", "/decisions", Some(&card)).1;
    let asked = text(&asked["artifact"]["decision"]["decision_id"]);
    let (status, answered) = asks("POST", &format!("/decisions/{asked}/resolve"), yes());
    assert_eq!(status, 200, "{answered}");
    let file = [("x-session", at.open.as_str()), ("x-file-name", "notes.md")];
    let sent = fetch(host, &phone, "POST", "/upload", &file, b"# Notes\n");
    assert_eq!(sent.status, 200, "{}", sent.text());
    // The original of a picture goes after it by itself. This one is no picture.
    let sent: Value = serde_json::from_slice(&sent.body).unwrap();
    let sent = format!("/uploads/{}", text(&sent["upload"]["id"]));
    let original = format!("{sent}/original");
    let original = fetch(host, &phone, "PUT", &original, &[], b"# Notes\n");
    assert_eq!(original.status, 415, "{}", original.text());
    // What an app looks up by itself has nobody asked either.
    for path in ["/connectors", "/uploads"] {
        assert!(waits(asks("GET", path, Value::Null)), "{path}");
    }
    assert_eq!(questions(host), []);

    // A link waits for their word, and they are asked for that once.
    let links = format!("/artifacts/{}/links", trip(host, &at.open));
    for _ in 0..2 {
        assert!(waits(asks("POST", &links, json!({}))));
        assert!(waits(asks("PUT", "/connectors/docs", json!({}))));
        assert!(waits(asks("DELETE", &sent, Value::Null)));
    }
    let [(named, resolve)] = &questions(host)[..] else {
        panic!("{:?}", questions(host));
    };
    assert_eq!(named, "Phone one");
    // Neither the phone says that it is theirs, nor an agent for them, whatever it quotes.
    assert!(waits(asks("POST", resolve, yes())));
    let confirm = json!({ "device_id": id });
    assert!(waits(asks("POST", "/paired-devices/confirm", confirm)));
    let mut quoted = yes();
    quoted["on_behalf_session"] = json!(at.open);
    quoted["reason"] = json!(words);
    assert_eq!(at.ask("POST", resolve, &quoted).0, 403);
    assert_eq!(questions(host).len(), 1);

    // They do, in Desktop on that computer.
    host.post(resolve, yes());
    assert!(device(host, &id).unwrap().get("unconfirmed").is_none());
    // No server for links is set up here, which it is told only once it may make one.
    let (status, why) = asks("POST", &links, json!({}));
    assert_eq!((status, &why["error"]), (503, &json!("share_links_off")));
    // Where an agent uses the phone it makes none and ends none, as it does not at this address.
    let one = format!("{links}/{}", "L".repeat(22));
    for (method, path) in [("POST", &links), ("DELETE", &one)] {
        let used = [("x-pod-agent-action", "1")];
        let refused = fetch(host, &phone, method, path, &used, b"");
        let why: Value = serde_json::from_slice(&refused.body).unwrap();
        let told = (refused.status, &why["error"]);
        assert_eq!(told, (403, &json!("full_access_required")), "{method}");
    }
    assert!(!waits(asks("PUT", "/connectors/docs", json!({}))));
    assert_eq!(asks("GET", "/uploads", Value::Null).1["total"], 1);
    // It is a device of theirs now, which can say the same of the next one.
    let (_, second) = paired(&at, "Phone two");
    let asked = at.said(&place, &["pod-admin", "pair", "confirm", &second]);
    assert_eq!(asked["device"]["unconfirmed"], true, "{asked}");
    let [(named, resolve)] = &questions(host)[..] else {
        panic!("{:?}", questions(host));
    };
    assert_eq!(named, "Phone two");
    let (status, answered) = asks("POST", resolve, yes());
    assert_eq!(status, 200, "{answered}");
    assert!(device(host, &second).unwrap().get("unconfirmed").is_none());
}

#[test]
fn a_no_disconnects_the_phone_and_nothing_is_asked_about_one_that_is_gone() {
    let place = Place::new("own-device-no");
    let at = scene(&place);
    let links = format!("/artifacts/{}/links", trip(&at.host, &at.open));
    let asks = |phone: &str| at.host.ask_as(phone, "POST", &links, Some(&json!({})));
    let (phone, id) = paired(&at, "Emulator one");
    assert!(waits(asks(&phone)));
    // Words of their own are no no.
    let (_, resolve) = questions(&at.host).remove(0);
    let which = json!({ "answer": { "text": "Which one is that?" }, "expected_revision": 1 });
    at.host.post(&resolve, which);
    assert!(waits(asks(&phone)), "it is paired still");
    let (_, resolve) = questions(&at.host).remove(0);
    let no = json!({ "choice": "rejected", "expected_revision": 1 });
    at.host.post(&resolve, no);
    assert_eq!(asks(&phone).0, 401);
    assert_eq!(device(&at.host, &id), None);

    let (phone, id) = paired(&at, "Emulator two");
    assert!(waits(asks(&phone)));
    assert_eq!(questions(&at.host).len(), 1);
    at.host
        .post("/paired-devices/revoke", json!({ "device_id": id }));
    assert_eq!(questions(&at.host), []);
}

/// Somebody whose only phone an agent paired has the computer that runs Pod.
#[test]
fn in_a_terminal_on_the_computer_its_user_says_so_without_naming_the_only_one() {
    let place = Place::new("own-device-terminal");
    let at = scene(&place);
    let typed = |words: &[&str]| {
        let mut command = place.host_command();
        let words = [&["tool", "pod-admin", "pair", "confirm"], words].concat();
        let command = command.args(words).current_dir(&place.root);
        let command = command.env("CLARP_HOST_ADDR", &at.host.address);
        let ended = command.env("CLARP_HOST_TOKEN", &at.host.token).ended();
        let said = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        let code = ended.status.code().unwrap();
        (code, said(&ended.stdout) + &said(&ended.stderr))
    };
    let (code, said) = typed(&[]);
    assert!(code == 0 && said.contains("No device is waiting"), "{said}");
    let (phone, id) = paired(&at, "Phone one");
    // An agent that runs it has them asked, and so has the phone: it is one question.
    at.said(&place, &["pod-admin", "pair", "confirm"]);
    let links = format!("/artifacts/{}/links", trip(&at.host, &at.open));
    let asks = || at.host.ask_as(&phone, "POST", &links, Some(&json!({})));
    assert!(waits(asks()));
    assert_eq!(questions(&at.host).len(), 1);

    let (code, said) = typed(&[]);
    assert!(code == 0 && said.contains("Phone one"), "{said}");
    assert!(device(&at.host, &id).unwrap().get("unconfirmed").is_none());
    assert_eq!(questions(&at.host), [], "nothing is left to ask");
    assert!(!waits(asks()));

    let ids = ["Phone two", "Phone three"].map(|name| paired(&at, name).1);
    let (code, said) = typed(&[]);
    assert!(
        code == 2 && ids.iter().all(|id| said.contains(id)),
        "{said}"
    );
    let (code, said) = typed(&[&ids[1]]);
    assert!(code == 0 && said.contains("Phone three"), "{said}");
    assert_eq!(device(&at.host, &ids[0]).unwrap()["unconfirmed"], true);
    assert_eq!(typed(&["device_none"]).0, 1);
}

/// It shares as before. What it never could, it can after one yes, and is told so.
#[test]
fn one_that_was_paired_before_this_was_asked_is_asked_about_only_for_what_it_never_could() {
    use clarp_ports::kv::KeyValueEngine as _;
    let place = Place::new("own-device-older");
    let at = scene(&place);
    let (phone, id) = paired(&at, "Older phone");
    let links = format!("/artifacts/{}/links", trip(&at.host, &at.open));
    let Scene { host, .. } = at;
    let token = host.token.clone();
    host.kill();
    let fleet = place.root.join("data/fleet.db");
    let mut kept = clarp_store_sqlite::SqliteKeyValue.open(&fleet).unwrap();
    let row = kept.get("device", &id).unwrap().unwrap();
    let mut row: Value = serde_json::from_slice(&row).unwrap();
    assert_eq!(
        row.as_object_mut().unwrap().remove("unconfirmed"),
        Some(json!(true))
    );
    kept.put("device", &id, row.to_string().as_bytes()).unwrap();
    drop(kept);

    let host = place.start_with_token(&token);
    let asks = |method: &str, path: &str| host.ask_as(&phone, method, path, Some(&json!({})));
    assert_eq!(asks("POST", &links).1["error"], "share_links_off");
    assert_eq!(questions(&host), []);
    assert_eq!(device(&host, &id).unwrap()["unconfirmed"], true);
    assert!(waits(asks("PUT", "/connectors/docs")));
    assert!(waits(asks("DELETE", "/connectors/docs")));
    let [(named, resolve)] = &questions(&host)[..] else {
        panic!("{:?}", questions(&host));
    };
    assert_eq!(named, "Older phone");
    host.post(resolve, yes());
    assert!(!waits(asks("PUT", "/connectors/docs")));
}

/// Who reads an agent with a provider of its own, and which provider that is, an agent asks its user
/// for: also where it has a phone do it that it paired, or that is theirs.
#[test]
fn an_agent_that_is_kept_apart_stays_so_whatever_phone_an_agent_uses() {
    let place = Place::new("own-device-provider");
    let at = scene(&place);
    let host = &at.host;
    let private = bound_agent(host, "Private", &own_home(&place, "private-home"));
    let (new, _) = paired(&at, "Phone one");
    let (own, _) = pair(host, "Own phone", "full");
    let of_it = |mut asked: Value| {
        asked["session"] = json!(private);
        asked
    };
    let stands = || host.post("/agent-provider", of_it(json!({})));
    let before = stands();
    let none = json!({ "codex_home": null, "codex_provider": null });
    let again = json!({ "replace_sid": private, "name": "Private", "backend": "codex",
        "codex_home": "", "codex_provider": "" });
    for (path, body, becomes) in [
        (
            "/agent-provider",
            of_it(json!({ "add_readers": [at.open] })),
            "asked",
        ),
        ("/agent-provider", of_it(none), "asked"),
        ("/agents", again, "own_provider"),
    ] {
        assert!(
            waits(host.ask_as(&new, "POST", path, Some(&body))),
            "{path}"
        );
        let used = [
            ("content-type", "application/json"),
            ("x-pod-agent-action", "1"),
        ];
        let said = fetch(host, &own, "POST", path, &used, body.to_string().as_bytes());
        let said: Value = serde_json::from_slice(&said.body).unwrap();
        match becomes {
            "asked" => assert!(said["asked"].is_array(), "{path}: {said}"),
            code => assert_eq!(said["error"], code, "{path}: {said}"),
        }
        assert_eq!(stands(), before, "{path}");
    }
    assert_eq!(questions(host).len(), 1);
    // For one that is not kept apart nobody has to be asked.
    let speaks = json!({ "session": at.open, "cloud_speech": false });
    let (status, said) = host.ask_as(&new, "POST", "/agent-provider", Some(&speaks));
    assert_eq!(
        (status, &said["cloud_speech"]),
        (200, &json!(false)),
        "{said}"
    );
}

/// Whichever way words come to an agent, they are the user's word for what it would otherwise ask
/// them for: not while nobody knows whose phone it is, and not where an agent has the app say them.
#[test]
fn what_is_said_on_such_a_phone_is_its_users_word_once_they_said_that_it_is_theirs() {
    const OWNER: &str = "own-device-owner";
    let place = Place::new("own-device-words");
    let turns = HeldTurns::new(&place);
    let claude = place.root.join("claude");
    let world = [("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap())];
    let host = place.start_in(OWNER, &["--modules-preset", "full"], &world);
    host.post("/send-settings", json!({ "while_busy": "after_turn" }));
    let made = host.post("/agents", json!({ "name": "Aster", "backend": "claude" }));
    let agent = made["session"].as_str().unwrap();
    let trip = trip(&host, agent);

    host.send(agent, "Pair my phone", "pair");
    let turn = turns.begins();
    let headers = [
        ("content-type", "application/json"),
        ("x-clarp-turn", turn.as_str()),
    ];
    let asked = json!({ "device_name": "Phone", "scope": "full" }).to_string();
    let tools = clarp_host::tool_token(OWNER);
    let issued = fetch(
        &host,
        &tools,
        "POST",
        "/pairing/issue",
        &headers,
        asked.as_bytes(),
    );
    assert_eq!(issued.status, 200, "{}", issued.text());
    let issued: Value = serde_json::from_slice(&issued.body).unwrap();
    let phone = exchanged(&host, &issued["code"]);
    turns.ends();

    let has_their_word = |turn: &str| {
        let asked = json!({ "tool": "pod-agent-artifacts", "argv": ["link", trip],
            "env": { "CLARP_PROVIDER_TURN": turn } });
        let tried = host.post("/tools/run", asked).to_string();
        // No server for links is set up here, which it is told only once it may make one.
        let may = tried.contains("is not set up on this computer");
        assert_ne!(
            may,
            tried.contains("this is your user's to decide"),
            "{tried}"
        );
        may
    };
    let pick = json!({ "type": "object", "properties": { "choice": { "type": "string" } } });
    let says = |round: &str, more: &[(&str, &str)], word: bool| {
        form_attention::publish_form(&host, agent, round, pick.clone());
        let item = json!({ "title": "Ship", "source_prompts": ["Ship it"], "status": "blocked",
            "owner_session": agent });
        let intention = format!("/intentions/{round}");
        let (status, kept) = host.ask("PUT", &intention, Some(&item));
        assert_eq!(status, 200, "{kept}");
        for (path, body) in [
            (
                "/send".to_owned(),
                json!({ "session": agent, "text": "Go on", "client_msg_id": round }),
            ),
            (
                format!("/agents/{agent}/diff-comments"),
                json!({ "comments": [{ "path": "main.rs", "line": 1, "body": "Why?" }] }),
            ),
            (
                format!("/artifacts/{round}/submit"),
                json!({ "version": "1", "submission_id": format!("submission-of-{round}"),
                    "answers": { "choice": "yes" } }),
            ),
            (format!("{intention}/action"), json!({ "action": "resume" })),
            (
                "/oracle/delegations".to_owned(),
                json!({ "delegation_id": format!("delegation-{round}"), "session": agent,
                    "request": "Go on" }),
            ),
        ] {
            let headers = [&[("content-type", "application/json")], more].concat();
            let (token, body) = (phone["token"].as_str().unwrap(), body.to_string());
            let said = fetch(&host, token, "POST", &path, &headers, body.as_bytes());
            assert_eq!(said.status, 200, "{path}: {}", said.text());
            assert_eq!(has_their_word(&turns.begins()), word, "{round}: {path}");
            turns.ends();
        }
    };
    says("unknown", &[], false);
    host.post(
        "/paired-devices/confirm",
        json!({ "device_id": phone["device_id"] }),
    );
    says("theirs", &[], true);
    says("driven", &[("x-pod-agent-action", "1")], false);
}
