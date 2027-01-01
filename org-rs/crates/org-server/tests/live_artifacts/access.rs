use super::*;

#[tokio::test]
async fn scopes_and_grants_say_who_reads_and_who_writes() {
    let org = Org::memory();
    let owner = org.person("owner", Role::OrgOwner, &[]);
    let alice = org.person("alice", Role::Member, &["team"]);
    let bob = org.person("bob", Role::Member, &["team"]);
    let other = org.member("other");
    let runner = org.runner(&owner, "inside", &["team"]).await;
    let stray = org.runner(&owner, "outside", &[]).await;
    // A guest is not in the group for anything here, and gets only what is granted.
    let guest = org.person("guest", Role::ExternalGuest, &["team"]);
    let granted = org.person("granted", Role::ExternalGuest, &[]);
    let everyone = [
        &owner, &alice, &bob, &other, &runner, &stray, &guest, &granted,
    ];
    for (scope, writers) in [
        ("private", vec![&alice]),
        ("org", vec![&owner, &alice, &bob, &other, &runner, &stray]),
        ("group:team", vec![&owner, &alice, &bob, &runner]),
    ] {
        let artifact = org.publish(&alice, json!({"scope":scope})).await;
        org.grant(&alice, &artifact, &granted).await;
        let path = path_of(&artifact);
        let mut revision = 1;
        for who in everyone {
            let writes = writers.iter().any(|writer| writer.id == who.id);
            let reads = writes || who.id == granted.id;
            let status = |may: bool| if may { 200 } else { 403 };
            for path in [
                path.clone(),
                format!("{path}/revisions"),
                format!("{path}/revisions/1"),
            ] {
                org.call("GET", &path, who, Value::Null, status(reads))
                    .await;
            }
            let change = json!({"content":"next","expected_revision":revision});
            let reply = org.call("PUT", &path, who, change, status(writes)).await;
            if writes {
                revision += 1;
                assert_eq!(reply["revision"], revision, "{scope}");
                assert_eq!(reply["updated_by"], who.id);
            } else {
                assert_eq!(reply["error"], "forbidden", "{scope}");
            }
        }
        // Somebody who may not write is not told how far it has come either.
        let stale = json!({"content":"next","expected_revision":1});
        let reply = org.call("PUT", &path, &guest, stale, 403).await;
        assert!(reply.get("current_revision").is_none());
    }
}

/// Whoever looks for something knows some of its words, and not where each of them is.
#[tokio::test]
async fn an_artifact_is_found_by_its_words_wherever_they_are() {
    let org = Org::memory();
    let alice = org.member("alice");
    let words = json!({"title":"Prices of spring","summary":"For the shop",
        "content":"Marigold seeds\ncost nine."});
    let prices = org.publish(&alice, words).await;
    for (q, is_found) in [
        ("marigold", true),
        ("MARIGOLD%20prices", true),
        ("shop%20%20seed%0Aspring", true),
        ("marigold%20tulip", false),
        ("nine%20cost%20of%20tulips", false),
    ] {
        let found = org.get(&format!("{ARTIFACTS}?q={q}"), &alice).await;
        let found = found["artifacts"].as_array().unwrap();
        let ids: Vec<_> = found.iter().map(|one| &one["id"]).collect();
        let expected = is_found.then_some(&prices["artifact_id"]);
        assert_eq!(ids, Vec::from_iter(expected), "{q}");
    }
}

#[tokio::test]
async fn nothing_is_open_without_a_session_or_an_artifact() {
    let org = Org::memory();
    let alice = org.member("alice");
    let nobody = Person {
        id: String::new(),
        token: "pod_at_unknown".into(),
    };
    let artifact = org.publish(&alice, json!({})).await;
    let media = format!("{MEDIA}/{}", org.uploaded(&alice, "picture").await);
    let path = path_of(&artifact);
    for (method, path) in [
        ("POST", ARTIFACTS.to_string()),
        ("GET", path.clone()),
        ("PUT", path.clone()),
        ("GET", format!("{path}/revisions")),
        ("GET", format!("{path}/revisions/1")),
        ("POST", MEDIA.to_string()),
        ("GET", media),
        ("GET", EVENTS.to_string()),
    ] {
        let body = json!({"title":"x","content":"x","scope":"org","expected_revision":1});
        org.call(method, &path, &nobody, body, 401).await;
    }
    for path in ["", "/revisions", "/revisions/1"] {
        org.refuse(&format!("{ARTIFACTS}/art_missing{path}"), &alice, 404)
            .await;
    }
    let change = json!({"title":"x","expected_revision":1});
    let reply = org
        .call("PUT", "/v1/artifacts/art_missing", &alice, change, 404)
        .await;
    assert_eq!(reply["error"], "artifact_not_found");
}

/// A long body can outlast the right to send it.
#[tokio::test]
async fn rights_are_those_of_the_moment_the_body_has_arrived() {
    let org = Org::memory();
    let alice = org.member("alice");
    let bob = org.person("bob", Role::Member, &["team"]);
    let carol = org.person("carol", Role::Member, &["team"]);
    let artifact = org.publish(&alice, json!({})).await;
    let shared = org.publish(&carol, json!({"scope":"group:team"})).await;

    let leave = org.clone();
    let left = format!("DELETE FROM group_members WHERE user_id = '{}'", bob.id);
    let change = json!({"content":"late","expected_revision":1}).to_string();
    let body = after(move || leave.sql(&left), change.clone());
    let reply = org
        .ask(with_json(request("PUT", &path_of(&shared), &bob), body))
        .await;
    reply.refused(403, "forbidden");

    let body = after(org.sign_out(&bob), change);
    let reply = org
        .ask(with_json(request("PUT", &path_of(&artifact), &bob), body))
        .await;
    assert_eq!(reply.status, 401);

    let other = org.member("other");
    let body = json!({"title":"late","content":"late","scope":"org"}).to_string();
    let body = after(org.sign_out(&other), body);
    let reply = org
        .ask(with_json(request("POST", ARTIFACTS, &other), body))
        .await;
    assert_eq!(reply.status, 401);
    assert_eq!(org.count("artifacts"), 2);
    assert_eq!(org.count("artifact_revisions"), 2);
}

/// What names a room is told to those in it, so only somebody in it can name it.
#[tokio::test]
async fn an_artifact_is_linked_to_a_room_by_somebody_in_it() {
    let org = Org::memory();
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    let guest = org.person("guest", Role::ExternalGuest, &[]);
    let room = org.room(&alice, &[], &[&guest]).await;
    let linked =
        json!({"title":"Plan","content":"one","scope":"private","source_room_id":room.clone()});
    let reply = org.call("POST", ARTIFACTS, &bob, linked.clone(), 403).await;
    assert_eq!(reply["error"], "room_forbidden");
    for who in [&alice, &guest] {
        let made = org.call("POST", ARTIFACTS, who, linked.clone(), 201).await;
        assert_eq!(made["source_room_id"], room);
    }
    // The name of a room elsewhere says only where it came from.
    let from_elsewhere = json!({"source_room_id":"room-elsewhere"});
    let made = org.publish(&bob, from_elsewhere).await;
    assert_eq!(made["source_room_id"], "room-elsewhere");
    let changed = org.change(&bob, &made, json!({"content":"two"})).await;
    assert_eq!(changed["source_room_id"], "room-elsewhere");
}
