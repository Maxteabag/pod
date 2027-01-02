//! What one of the two keeps about the room, and finds again in it.
use super::*;

#[tokio::test]
async fn how_far_somebody_has_read_is_for_their_own_devices() {
    let two = Two::new().await;
    let Two {
        org,
        carol,
        alice,
        bob,
        ..
    } = &two;
    let desktop = org.second(carol, bob, "bob").await;
    let host = org.host(alice).await;
    two.seat(alice, &host, "agent-alice", "new").await;
    let first = two.say(alice, "one").await;
    let second = two.say(alice, "two").await;
    let agent = json!({"body":"three","from_agent":"agent-alice"});
    let last = two.post(&host, agent).await.is(201);
    two.say(bob, "four").await;
    let read = |who: &Person, seq: &Value| {
        let ask = org.ask("PUT", &two.path("/read"), who);
        ask.json(json!({ "seq": seq }))
    };
    let mut own = org.listen(EVENTS, &desktop, "").await;
    let mut hers = org.listen(EVENTS, alice, "").await;
    // One's own words are not news, and those of one's agent are.
    assert_eq!(two.listed(bob).await["unread"], 3);
    assert_eq!(two.listed(alice).await["unread"], 2);
    let answer = read(bob, &second["seq"]).await.is(200);
    assert_eq!(answer["unread"], 1);
    assert_eq!(own.next("dm_updated").await.data["change"], "read");
    assert_eq!(two.listed(&desktop).await["last_read_seq"], second["seq"]);
    // It does not go back, nor past what there is.
    for (seq, stands, unread) in [
        (&first["seq"], &second["seq"], 1),
        (&last["seq"], &last["seq"], 0),
        (&json!(1000), &json!(4), 0),
    ] {
        let answer = read(&desktop, seq).await.is(200);
        assert_eq!(answer["last_read_seq"], *stands);
        assert_eq!(answer["unread"], unread);
    }
    let said = two.say(bob, "five").await;
    // alice hears the message next, and nothing of what bob has read.
    assert_eq!(hers.next("room_notice").await.data["seq"], said["seq"]);
    assert_eq!(two.listed(alice).await["last_read_seq"], 0);
}

#[tokio::test]
async fn settings_are_changed_one_by_one_and_are_nobody_elses() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    two.say(alice, "hello").await;
    let change = |body: Value| org.ask("PATCH", &two.path("/settings"), bob).json(body);
    let mut hers = org.listen(EVENTS, alice, "").await;
    let mut own = org.listen(EVENTS, bob, "").await;
    let answer = change(json!({"muted_until":1_900_000_000_000_i64,"calls":"silent"})).await;
    let expected = json!({"muted_until":1_900_000_000_000_i64,"notify":"all","calls":"silent",
        "transcribe":"default","tags":[]});
    assert_eq!(answer.is(200)["settings"], expected);
    assert_eq!(own.next("dm_updated").await.data["change"], "settings");
    let answer = change(json!({"muted_until":null,"notify":"none","transcribe":"never"})).await;
    let expected = json!({"muted_until":null,"notify":"none","calls":"silent",
        "transcribe":"never","tags":[]});
    assert_eq!(answer.is(200)["settings"], expected);
    assert_eq!(two.listed(bob).await["settings"], expected);
    for transcribe in ["always", "ask", "default", "never"] {
        let answer = change(json!({"transcribe":transcribe})).await;
        assert_eq!(answer.is(200)["settings"]["transcribe"], transcribe);
    }
    let untouched = json!({"muted_until":null,"notify":"all","calls":"ring",
        "transcribe":"default","tags":[]});
    assert_eq!(two.listed(alice).await["settings"], untouched);
    let said = two.say(bob, "bye").await;
    assert_eq!(hers.next("room_notice").await.data["seq"], said["seq"]);

    for (body, code) in [
        (json!({"notify":"mentions"}), "invalid_settings"),
        (json!({"calls":"loud"}), "invalid_settings"),
        (json!({"transcribe":"yes"}), "invalid_settings"),
        (json!({"muted_until":-1}), "invalid_settings"),
        (json!({}), "empty_patch"),
    ] {
        change(body).await.refused(400, code);
    }
    assert_eq!(change(json!({"colour":"blue"})).await.status, 422);
    assert_eq!(two.listed(bob).await["settings"], expected);
}

#[tokio::test]
async fn what_was_said_is_found_by_the_two_and_only_among_their_own() {
    let two = Two::new().await;
    let Two {
        org,
        alice,
        bob,
        carol,
        ..
    } = &two;
    let carols = text(&open(org, alice, carol).await.is(201)["room_id"]);
    for n in 1..=5 {
        two.say(bob, &format!("Tea number {n}")).await;
        two.say(alice, "coffee").await;
    }
    let said = json!({"body":"TEA with carol"});
    org.post(&format!("/v1/rooms/{carols}/messages"), carol, said)
        .await
        .is(201);
    let search = |who: &Person, query: &str| {
        let (org, who) = (org.clone(), who.clone());
        let path = format!("/v1/dms/search?{query}");
        async move {
            let found = org.get(&path, &who).await;
            let messages = found["messages"].as_array().unwrap().iter();
            let bodies = messages.map(|m| text(&m["body"])).collect::<Vec<_>>();
            (bodies.join(", "), found["next_before"].clone())
        }
    };
    let (found, next) = search(alice, "q=tea&limit=3").await;
    assert_eq!(found, "TEA with carol, Tea number 5, Tea number 4");
    let more = format!("q=tea&limit=3&before={next}");
    let rest = "Tea number 3, Tea number 2, Tea number 1".to_string();
    assert_eq!(search(alice, &more).await, (rest, Value::Null));
    let (found, _) = search(alice, &format!("q=TEA&room_id={carols}")).await;
    assert_eq!(found, "TEA with carol");
    let (found, _) = search(carol, "q=tea").await;
    assert_eq!(found, "TEA with carol");
    let (found, _) = search(alice, "q=5%20tea").await;
    assert_eq!(found, "Tea number 5");
    let (found, _) = search(alice, "q=tea%20coffee").await;
    assert_eq!(found, "");
    let (found, _) = search(bob, "q=carol").await;
    assert_eq!(found, "");
    org.read("/v1/dms/search?q=%20", alice)
        .await
        .refused(400, "empty_query");
    let host = org.host(alice).await;
    let read = org.read("/v1/dms/search?q=tea", &host).await;
    read.refused(403, "person_required");
}

#[tokio::test]
async fn a_search_looks_past_what_others_said_meanwhile() {
    let two = Two::new().await;
    let Two {
        org,
        alice,
        bob,
        carol,
        ..
    } = &two;
    two.say(bob, "the needle").await;
    let group = json!({"name":"loud","member_user_ids":[carol.id]});
    let group = text(&org.post("/v1/rooms", alice, group).await.is(201)["room_id"]);
    // More than are looked at in one go, the needle being before them.
    org.sql(&format!(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 4500)
         INSERT INTO room_messages (id, room_id, from_user_id, from_display_name, trust_tier, body,
                                    ts_ms, org_signature)
         SELECT 'msg_' || i, '{group}', 'x', 'x', 'internal', 'a needle in the group', i, 'x' FROM n"
    ));
    let found = org.get("/v1/dms/search?q=needle", alice).await;
    let messages = found["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 1, "{found}");
    assert_eq!(messages[0]["body"], "the needle");
}
