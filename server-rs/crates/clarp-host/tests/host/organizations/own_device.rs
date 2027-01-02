//! A phone that an agent paired, and an organization: before its user has said that it is theirs it
//! shares there what an agent of theirs shares by itself. Who reads it, and that it is there no
//! more, waits for their word.

use super::*;
use crate::bound_privacy::{bound_agent, own_home};

/// A phone that this agent pairs: its token.
fn paired_by(alice: &Computer, agent: &str) -> String {
    let code = "https://host.example:7690";
    let code = ["pod-admin", "pair", "create", "--json", "--url", code];
    let code = alice.run(agent, &code).done();
    let link = url::Url::parse(code["uri"].as_str().unwrap()).unwrap();
    let (_, code) = link.query_pairs().find(|(key, _)| key == "code").unwrap();
    let handed_in = json!({ "code": code, "device_name": "" });
    let exchange = "/pairing/exchange";
    let (status, phone) = alice.host().ask_as("", "POST", exchange, Some(&handed_in));
    assert_eq!(status, 201, "{phone}");
    phone["device"]["token"].as_str().unwrap().to_owned()
}

#[test]
fn a_phone_that_nobody_confirmed_changes_no_readers_and_ends_nothing_at_an_organization() {
    let alpha = OrgServer::start(ALPHA);
    let alice = Computer::new("own-device-org");
    joins(&alice, &alpha, &alpha.person("alice", "admin"));
    let bob = alpha.person("bob", "member");
    alice.agent("agent-own", None);
    let phone = paired_by(&alice, "agent-own");
    let asks = |(method, path, body): (&str, String, Value)| {
        alice.host().ask_as(&phone, method, &path, Some(&body))
    };

    let id = alice.writes("agent-own", "The plan.");
    let share = json!({ "org_id": ALPHA, "scope": "org", "scope_role": "view" });
    let (status, shared) = asks(("POST", format!("/artifacts/{id}/share-to-org"), share));
    assert_eq!(status, 200, "{shared}");
    let there = shared["org_sync"]["org_artifact_id"].as_str().unwrap();
    let there = format!("/orgs/{ALPHA}/artifacts/{there}");
    let readers = || alice.host().get(&format!("{there}/sharing"));
    let only_bob = json!({ "scope": "private", "members": [{ "user_id": bob, "role": "view" }] });
    let gives_bob = || ("PUT", format!("{there}/sharing"), only_bob.clone());
    let ends = || {
        (
            "POST",
            format!("/artifacts/{id}/org-sync"),
            json!({ "stop": true }),
        )
    };
    for act in [gives_bob(), ends(), ("DELETE", there.clone(), json!({}))] {
        let what = act.1.clone();
        let (status, why) = asks(act);
        assert_eq!(status, 403, "{what}: {why}");
        assert_eq!(why["error"], "device_unconfirmed", "{what}");
    }
    assert_eq!(readers()["scope"], "org");

    let cards = alice.cards("agent-own");
    assert_eq!(cards.len(), 1, "{cards:?}");
    alice.answers(&cards[0], "accepted");
    let (status, changed) = asks(gives_bob());
    assert_eq!(
        (status, &changed["changed"]),
        (200, &json!(true)),
        "{changed}"
    );
    assert_eq!(readers()["scope"], "private");
    let (status, ended) = asks(ends());
    assert_eq!(status, 200, "{ended}");
    assert!(alice.shown(&id)["org_sync"].is_null(), "{ended}");
}

/// What an agent needs its user's yes for: whom another one works for, who reads that one, what they
/// decided for an organization, what they are called there, more answers than they allowed, and that
/// something goes there which one made that is kept apart. A phone that it paired does none of it
/// before they said that it is theirs, but for the name. On a phone that is theirs the agent asks for
/// it as it would itself.
#[test]
fn an_agent_gets_by_no_phone_what_it_would_ask_its_user_for() {
    const ROOM: &str = "room-plans";
    let alpha = OrgServer::start(ALPHA);
    let alice = Computer::new("own-device-acts");
    let me = alpha.person("alice", "admin");
    joins(&alice, &alpha, &me);
    alpha.room(ROOM, &[&me], &[]);
    alice.agent("agent-own", None);
    alice.agent("agent-alice", Some(ALPHA));
    let host = alice.host();
    let apart = bound_agent(host, "Ada", &own_home(&alice.place, "ada"));
    let apart = alice.writes(&apart, "Kept apart.");
    let new = paired_by(&alice, "agent-own");
    let (own, _) = pair(host, "Own phone", "full");
    let asks = |phone: &str, is_used: bool, act: &(&str, String, Value)| {
        let (method, path, body) = act;
        let mut headers = vec![("content-type", "application/json")];
        headers.extend(is_used.then_some(("x-pod-agent-action", "1")));
        let said = fetch(
            host,
            phone,
            method,
            path,
            &headers,
            body.to_string().as_bytes(),
        );
        let told: Value = serde_json::from_slice(&said.body).unwrap();
        (said.status, told)
    };
    let of = |path: &str| format!("/orgs/{ALPHA}/{path}");
    let hers = |mut asked: Value| {
        asked["session"] = json!("agent-alice");
        asked
    };
    let wakes = |turns: u32| {
        let asked = hers(json!({ "an_hour": turns }));
        ("POST", of("subscriptions/limit"), asked)
    };
    let answers = |turns: u32| {
        let asked = json!({ "an_hour": turns });
        ("POST", of(&format!("rooms/{ROOM}/limit")), asked)
    };
    // As it all is, told by what changes nothing.
    let stands = || {
        let rooms = host.get(&of("rooms"))["rooms"].take();
        let mut rooms = rooms.as_array().unwrap().iter();
        let room = rooms.find(|room| room["room_id"] == ROOM).unwrap();
        let wakes = hers(json!({ "max_hops": null }));
        json!({
            "settings": host.get(&of("settings")),
            "called": host.get(&of("profile"))["profile"]["display_name"],
            "moved": host.post("/agent-org", hers(json!({ "org_id": ALPHA })))["moved"],
            "readers": host.post("/agent-provider", hers(json!({})))["readers"],
            "wakes": host.post(&of("subscriptions/limit"), wakes)["turns_an_hour"],
            "answers": room["answers_an_hour"],
            "apart": alice.shown(&apart)["org_sync"],
        })
    };

    // A limit where there was none, and a lower one, is no more than there was.
    for lower in [wakes(5), wakes(3), answers(5), answers(3)] {
        let (status, set) = asks(&new, false, &lower);
        assert_eq!(status, 200, "{set}");
    }
    let before = stands();
    let limits = (&before["wakes"], &before["answers"]);
    assert_eq!(limits, (&json!(3), &json!(3)), "{before}");

    let settings = json!({ "personal_agent_read": false });
    let moves = hers(json!({ "org_id": null }));
    let reads = hers(json!({ "add_readers": ["agent-own"] }));
    let called = json!({ "display_name": "Alice of Alpha" });
    let shares = format!("/artifacts/{apart}/share-to-org");
    let acts = [
        (("PATCH", of("settings"), settings), "asked"),
        (("POST", "/agent-org".to_owned(), moves), "asked"),
        (("POST", "/agent-provider".to_owned(), reads), "asked"),
        (wakes(9), "owner_only"),
        (answers(9), "not_in_room"),
        (("POST", shares, json!({ "org_id": ALPHA })), "owner_only"),
        (("PATCH", of("profile"), called), "asked"),
    ];
    for (act, becomes) in &acts {
        let path = &act.1;
        if !path.ends_with("/profile") {
            let (status, why) = asks(&new, false, act);
            let told = (status, why["error"].as_str().unwrap_or_default());
            assert_eq!(told, (403, "device_unconfirmed"), "{path}: {why}");
        }
        let (status, said) = asks(&own, true, act);
        match *becomes {
            "asked" => assert!(status == 200 && !said["asked"].is_null(), "{path}: {said}"),
            code => assert_eq!(said["error"], code, "{path}: {status} {said}"),
        }
        assert_eq!(stands(), before, "{path}");
    }
    // Which agent it is that uses the phone is not said, and the cards name none.
    let cards = alice.cards("agent-own");
    let (about_the_phone, asked): (Vec<&Value>, Vec<&Value>) = cards
        .iter()
        .partition(|card| card.to_string().contains("Is it a phone"));
    assert_eq!((about_the_phone.len(), asked.len()), (1, 4), "{cards:?}");
    let is_nameless = |card: &&Value| card.to_string().contains("An app command asks");
    assert!(asked.iter().all(is_nameless), "{cards:?}");

    // They say that the new phone is theirs, and it does all of that as their own one does.
    alice.answers(about_the_phone[0], "accepted");
    for (act, _) in acts.iter().rev() {
        let (status, done) = asks(&new, false, act);
        assert!(
            status == 200 && done["asked"].is_null(),
            "{}: {done}",
            act.1
        );
    }
    let now = stands();
    assert_eq!(now["settings"]["personal_agent_read"], false, "{now}");
    assert_eq!(now["called"], "Alice of Alpha", "{now}");
    assert_eq!(
        now["moved"],
        json!(["agent-alice"]),
        "it worked for her alone"
    );
    assert_eq!(now["answers"], 9, "{now}");
    assert_eq!(now["apart"]["state"], "live", "{now}");
}

/// What an agent shares through its user's app is what it may share itself. Where the app does not
/// say which agent it is, nobody can tell, and nothing goes while agents of both sides are there.
#[test]
fn an_app_lends_the_agent_that_uses_it_nothing_of_what_it_shares() {
    const APP: &str = "app-test";
    let alpha = OrgServer::start(ALPHA);
    let alice = Computer::new("own-device-lends");
    joins(&alice, &alpha, &alpha.person("alice", "admin"));
    alice.agent("agent-own", None);
    let host = alice.host();
    let (phone, _) = pair(host, "Own phone", "full");
    let app = json!({
        "device_id": APP, "platform": "ios", "name": "Phone", "settings": {},
        "supported_actions": ["window.pointer"],
    });
    let asks = |method: &str, path: &str, body: Option<&Value>| {
        let (status, said) = host.ask_as(&phone, method, path, body);
        assert_eq!(status, 200, "{said}");
        said
    };
    asks("POST", "/client-control/state", Some(&app));
    let shares = |is_marked: bool, id: &str, what: &str| {
        let mut headers = vec![("content-type", "application/json")];
        headers.extend(is_marked.then_some(("x-pod-agent-action", "1")));
        let (path, body) = (
            format!("/artifacts/{id}/{what}"),
            json!({ "org_id": ALPHA }),
        );
        let body = body.to_string();
        let said = fetch(host, &phone, "POST", &path, &headers, body.as_bytes());
        let told: Value = serde_json::from_slice(&said.body).unwrap();
        let code = told["error"].as_str().unwrap_or_default().to_owned();
        (said.status, code)
    };
    let (done, other_org) = ((200, String::new()), (403, "other_organization".to_owned()));
    let unsaid = (403, "verified_turn_required".to_owned());

    // All agents here are the user's own: whichever it is, it may.
    let plan = alice.writes("agent-own", "The plan.");
    assert_eq!(shares(true, &plan, "share-to-org"), done);
    alice.agent("agent-alice", Some(ALPHA));
    let more = alice.writes("agent-own", "More of it.");
    let hers = alice.writes("agent-alice", "Of Alpha.");
    for id in [&more, &hers] {
        assert_eq!(shares(true, id, "share-to-org"), unsaid);
        assert!(alice.shown(id)["org_sync"].is_null());
    }
    assert_eq!(shares(true, &plan, "org-sync"), unsaid);

    // A command that the app is at work on says which one it is.
    let point = ["pod-app", "do", "window.pointer", "--device", APP];
    let point = [&point[..], &["--params", "{}", "--json"]].concat();
    let sent = alice.run("agent-own", &point).done();
    asks(
        "GET",
        &format!("/client-control/devices/{APP}/pending"),
        None,
    );
    assert_eq!(shares(true, &hers, "share-to-org"), other_org);
    assert!(alice.shown(&hers)["org_sync"].is_null());
    assert_eq!(shares(true, &more, "share-to-org"), done);
    assert_eq!(shares(true, &plan, "org-sync"), done);

    // And what the user taps is theirs.
    let id = sent["commands"][0]["command_id"].as_str().unwrap();
    let receipt = json!({ "device_id": APP, "status": "applied" });
    let path = format!("/client-control/commands/{id}/receipt");
    asks("POST", &path, Some(&receipt));
    assert_eq!(shares(false, &hers, "share-to-org"), done);
}

#[test]
fn a_legacy_agent_paired_phone_cannot_change_org_settings_until_confirmed() {
    use clarp_ports::kv::KeyValueEngine as _;

    let alpha = OrgServer::start(ALPHA);
    let mut alice = Computer::new("own-device-legacy-settings");
    let me = alpha.person("alice", "admin");
    joins(&alice, &alpha, &me);
    alice.agent("agent-own", None);
    let phone = paired_by(&alice, "agent-own");
    let devices = alice.host().get("/paired-devices")["devices"]
        .as_array()
        .unwrap()
        .clone();
    let id = devices[0]["device_id"].as_str().unwrap().to_owned();

    // Strip "unconfirmed" from fleet.db to simulate a phone paired by an agent before 395.
    alice.host.take().unwrap().kill();
    let fleet = alice.place.root.join("data/fleet.db");
    let mut kept = clarp_store_sqlite::SqliteKeyValue.open(&fleet).unwrap();
    let row = kept.get("device", &id).unwrap().unwrap();
    let mut row: Value = serde_json::from_slice(&row).unwrap();
    assert_eq!(
        row.as_object_mut().unwrap().remove("unconfirmed"),
        Some(json!(true))
    );
    kept.put("device", &id, row.to_string().as_bytes()).unwrap();
    drop(kept);
    alice.starts();

    let path = format!("/orgs/{ALPHA}/settings");
    let (status, why) = alice.host().ask_as(
        &phone,
        "PATCH",
        &path,
        Some(&json!({ "room_full_access": true, "org_agents_reach_owner": true })),
    );
    assert_eq!(
        (status, &why["error"]),
        (403, &json!("device_unconfirmed")),
        "{why}"
    );
    let after = alice.host().get(&path);
    assert_eq!(after["room_full_access"], false, "{after}");
    assert_eq!(after["org_agents_reach_owner"], false, "{after}");

    // Confirming the phone lifts the refusal.
    let cards = alice.cards("agent-own");
    assert_eq!(cards.len(), 1, "{cards:?}");
    alice.answers(&cards[0], "accepted");
    let (status, changed) = alice.host().ask_as(
        &phone,
        "PATCH",
        &path,
        Some(&json!({ "room_full_access": true })),
    );
    assert_eq!(status, 200, "{changed}");
    assert_eq!(changed["room_full_access"], true, "{changed}");
}
