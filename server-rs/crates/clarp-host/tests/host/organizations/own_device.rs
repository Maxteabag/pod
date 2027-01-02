//! A phone that an agent paired, and an organization: before its user has said that it is theirs it
//! shares there what an agent of theirs shares by itself. Who reads it, and that it is there no
//! more, waits for their word.

use super::*;

#[test]
fn a_phone_that_nobody_confirmed_changes_no_readers_and_ends_nothing_at_an_organization() {
    let alpha = OrgServer::start(ALPHA);
    let alice = Computer::new("own-device-org");
    joins(&alice, &alpha, &alpha.person("alice", "admin"));
    let bob = alpha.person("bob", "member");
    alice.agent("agent-own", None);
    let code = "https://host.example:7690";
    let code = ["pod-admin", "pair", "create", "--json", "--url", code];
    let code = alice.run("agent-own", &code).done();
    let link = url::Url::parse(code["uri"].as_str().unwrap()).unwrap();
    let (_, code) = link.query_pairs().find(|(key, _)| key == "code").unwrap();
    let handed_in = json!({ "code": code, "device_name": "" });
    let exchange = "/pairing/exchange";
    let (status, phone) = alice.host().ask_as("", "POST", exchange, Some(&handed_in));
    assert_eq!(status, 201, "{phone}");
    let phone = phone["device"]["token"].as_str().unwrap();
    let asks = |(method, path, body): (&str, String, Value)| {
        alice.host().ask_as(phone, method, &path, Some(&body))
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
