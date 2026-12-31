use super::*;

/// The next thing that is told of a member: about whom, what, and at which revision.
async fn next(events: &mut Events) -> (String, String, i64) {
    let event = events.next("member_updated").await;
    let data = &event.data;
    let mut fields: Vec<_> = data.as_object().unwrap().keys().collect();
    fields.sort();
    // Neither a name nor words, for the log keeps them.
    assert_eq!(fields, ["change", "org_id", "profile_revision", "user_id"]);
    let revision = data["profile_revision"].as_i64().unwrap();
    (text(&data["user_id"]), text(&data["change"]), revision)
}

#[tokio::test]
async fn the_members_hear_of_each_other() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let host = org.host(&carol).await;
    let mut events = org.listen(EVENTS, &carol, "").await;
    let mut hosts = org.listen(EVENTS, &host, "").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    org.rename(&alice, json!({"display_name":"ally"})).await;
    org.ask("PUT", AVATAR, &alice)
        .send(pictures::png(9, 9))
        .await
        .is(200);
    let path = format!("/v1/users/{}", alice.id);
    let role = json!({"role":"org_admin"});
    org.ask("PATCH", &path, &carol).json(role).await.is(200);
    let group = json!({"slug":"team","name":"Team"});
    org.post("/v1/groups", &carol, group).await.is(201);
    let member = json!({"user_id":alice.id});
    org.post("/v1/groups/team/members", &carol, member.clone())
        .await
        .is(200);
    // Nothing changes by saying it again.
    org.post("/v1/groups/team/members", &carol, member)
        .await
        .is(200);
    org.offboard(&carol, &alice).await;
    let back = json!({"active":true});
    org.ask("PATCH", &path, &carol).json(back).await.is(200);
    for events in [&mut events, &mut hosts] {
        for (change, revision) in [
            ("joined", 1),
            ("profile", 2),
            ("profile", 3),
            ("role", 3),
            ("role", 3),
            ("role", 3),
            ("left", 3),
            ("joined", 3),
        ] {
            let expected = (alice.id.clone(), change.to_string(), revision);
            assert_eq!(next(events).await, expected);
        }
    }
}

#[tokio::test]
async fn a_sign_in_by_the_directory_tells_only_what_is_new() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let idp = Idp::of(&org, &carol).await;
    let mut events = org.listen(EVENTS, &carol, "").await;
    let team = json!({"groups":["team"]});
    let bob = idp.person(&org, "bob", team.clone()).await;
    idp.person(&org, "bob", team).await;
    idp.person(&org, "bob", json!({"groups":[]})).await;
    let renamed = json!({"groups":[],"name":"bobby"});
    idp.person(&org, "bob", renamed).await;
    for (change, revision) in [("joined", 1), ("role", 1), ("role", 1), ("profile", 2)] {
        let expected = (bob.id.clone(), change.to_string(), revision);
        assert_eq!(next(&mut events).await, expected);
    }
}

#[tokio::test]
async fn guests_hear_nothing_of_the_members_and_nobody_of_what_has_no_reader() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let desktop = org.second(&carol, &alice, "alice").await;
    let host = org.host(&alice).await;
    let guest = json!({"role":"external_guest"});
    let dave = org.join(&carol, "dave", guest).await;
    let mut listeners = Vec::new();
    for who in [&carol, &alice, &desktop, &host, &dave] {
        listeners.push(org.listen(EVENTS, who, "").await);
    }
    org.rename(&alice, json!({"bio":"Release planning"})).await;
    let event = |event_type: &str, audience: &Person| {
        format!(
            "INSERT INTO org_events(event_type,audience_user_id,data_json)
             VALUES('{event_type}',nullif('{}',''),'{{\"for\":\"marigold\"}}');",
            audience.id
        )
    };
    // One that no server of this version knows, for everybody and for alice; and one that is
    // hers alone.
    org.sql(&event("mystery", &Person::nobody()));
    org.sql(&event("mystery", &alice));
    org.sql(&event("member_updated", &alice));
    let shared = json!({"name":"room-shared","member_user_ids":[alice.id],
        "guest_user_ids":[dave.id]});
    org.post("/v1/rooms", &carol, shared).await.is(201);

    for (n, events) in listeners.iter_mut().enumerate() {
        let (is_guest, is_alice) = (n == 4, n == 1 || n == 2);
        if !is_guest {
            let first = events.next("member_updated").await;
            assert_eq!(first.data["user_id"], alice.id);
        }
        if is_alice {
            let own = events.next("member_updated").await;
            assert_eq!(own.data["for"], "marigold");
        }
        events.next("room_notice").await;
    }
}
