use super::*;
use futures_util::future::join_all;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fifty_at_once_from_both_sides_open_one_room() {
    let disk = Disk::new();
    let org = disk.open();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let bob = org.join(&carol, "bob", json!({})).await;
    // Two servers on the same data, as while one takes over from the other.
    let servers = [org.clone(), disk.open()];
    let asked = (0..50).map(|n| {
        let (server, who, with) = match n % 4 {
            0 => (&servers[0], &alice, &bob),
            1 => (&servers[1], &bob, &alice),
            2 => (&servers[1], &alice, &bob),
            _ => (&servers[0], &bob, &alice),
        };
        let (server, who, with) = (server.clone(), who.clone(), with.clone());
        tokio::spawn(async move { open(&server, &who, &with).await })
    });
    let answers = join_all(asked).await;
    let answers: Vec<_> = answers.into_iter().map(Result::unwrap).collect();
    let made = answers.iter().filter(|answer| answer.status == 201).count();
    let found = answers.iter().filter(|answer| answer.status == 200).count();
    assert_eq!((made, found), (1, 49));
    let room = answers[0].json()["room_id"].clone();
    assert!(answers
        .iter()
        .all(|answer| answer.json()["room_id"] == room));
    let counted = org.look(
        "SELECT json_array((SELECT count(*) FROM rooms), (SELECT count(*) FROM dm_pairs),
                           (SELECT count(*) FROM room_members),
                           (SELECT count(*) FROM audit_log WHERE action = 'room.create'))",
    );
    assert_eq!(counted, json!([1, 1, 2, 1]));
}

#[tokio::test]
async fn there_is_nobody_to_talk_to_but_the_other_members() {
    let two = Two::new().await;
    let Two { org, carol, .. } = &two;
    let guest = org
        .join(carol, "guest", json!({"role":"external_guest"}))
        .await;
    let dave = org.join(carol, "dave", json!({})).await;
    org.offboard(carol, &dave).await;
    let unknown = Person {
        id: "usr_unknown".to_string(),
        ..Person::nobody()
    };
    for (who, with, status, code) in [
        (&two.alice, &two.alice, 400, "invalid_peer"),
        (&two.alice, &unknown, 404, "member_not_found"),
        (&two.alice, &dave, 404, "member_not_found"),
        (&two.alice, &guest, 403, "guest_forbidden"),
        (&guest, &two.alice, 403, "guest_forbidden"),
    ] {
        open(org, who, with).await.refused(status, code);
    }
    assert_eq!(org.look("SELECT count(*) FROM rooms"), 1);
}

#[tokio::test]
async fn the_other_one_hears_of_it_with_the_first_message() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    let mut hears = org.listen(EVENTS, bob, "0").await;
    assert_eq!(two.listed(bob).await, Value::Null);
    let rooms = org.get("/v1/rooms", bob).await;
    assert_eq!(rooms, json!({"rooms":[]}));
    let own = two.listed(alice).await;
    assert_eq!(own["peer"]["display_name"], "bob");
    assert_eq!(
        (&own["last_message"], &own["unread"]),
        (&Value::Null, &json!(0))
    );

    let said = two.say(alice, "Are you\n\n  there?").await;
    let event = hears.next("room_notice").await;
    assert_eq!(
        (&event.data["notice"], &event.data["seq"]),
        (&json!("message"), &said["seq"])
    );
    let theirs = two.listed(bob).await;
    assert_eq!(theirs["peer"]["display_name"], "alice");
    assert_eq!(theirs["unread"], 1);
    assert_eq!(
        theirs["last_message"],
        json!({"seq":said["seq"],"from_user_id":alice.id,"from_display_name":"alice",
            "from_agent":null,"written_by_agent":null,"preview":"Are you there?",
            "ts_ms":said["ts_ms"]})
    );
    // An app that knows rooms alone shows it by the name of the other one.
    let rooms = org.get("/v1/rooms", bob).await;
    let room = &rooms["rooms"][0];
    assert_eq!(
        (&room["name"], &room["kind"]),
        (&json!("alice"), &json!("dm"))
    );
}

/// That somebody opened one and wrote nothing is not for the other one to know, and so it is with
/// the agents that they let in, and with their leaving.
#[tokio::test]
async fn nobody_hears_of_a_conversation_in_which_nobody_has_written() {
    let two = Two::new().await;
    let Two {
        org,
        carol,
        alice,
        bob,
        ..
    } = &two;
    let mut hears = org.listen(EVENTS, bob, "0").await.opened().await;
    let host = org.host(alice).await;
    let seat = two.seat(alice, &host, "agent-alice", "new").await;
    let path = two.path(&format!("/agents/{}", text(&seat["seat_id"])));
    let works = json!({"working":true});
    let works = org.post(&format!("{path}/working"), &host, works).await;
    works.is(204);
    org.ask("DELETE", &path, alice).send("").await.is(200);
    org.offboard(carol, alice).await;

    let other = open(org, carol, bob).await.is(201);
    let path = format!("/v1/rooms/{}/messages", text(&other["room_id"]));
    let hello = json!({"body":"hello"});
    org.post(&path, carol, hello).await.is(201);
    let event = hears.next("room_notice").await;
    assert_eq!(event.data["room_id"], other["room_id"]);
}

#[tokio::test]
async fn an_older_app_opens_the_same_room_as_a_room() {
    let two = Two::new().await;
    for (who, with) in [(&two.alice, &two.bob), (&two.bob, &two.alice)] {
        let room = json!({"name":"a talk","kind":"dm","member_user_ids":[with.id, who.id]});
        let made = two.org.post("/v1/rooms", who, room).await.is(200);
        assert_eq!(made["room_id"], two.room.as_str());
        assert_eq!(
            made["name"],
            if who.id == two.alice.id {
                "bob"
            } else {
                "alice"
            }
        );
    }
    let room = json!({"name":"a talk","kind":"dm","member_user_ids":[two.carol.id]});
    let made = two.org.post("/v1/rooms", &two.alice, room).await.is(201);
    let again = open(&two.org, &two.alice, &two.carol).await.is(200);
    assert_eq!(made["room_id"], again["room_id"]);
}

#[tokio::test]
async fn the_list_has_the_latest_first() {
    let two = Two::new().await;
    let Two {
        org,
        alice,
        bob,
        carol,
        ..
    } = &two;
    two.say(bob, "first").await;
    let other = open(org, alice, carol).await.is(201);
    let rooms = |dms: Value| -> Vec<Value> {
        let dms = dms["dms"].as_array().unwrap().iter();
        dms.map(|dm| dm["room_id"].clone()).collect()
    };
    let expected = [other["room_id"].clone(), json!(two.room)];
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    open(org, alice, carol).await.is(200);
    assert_eq!(rooms(org.get(DMS, alice).await), expected);
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    two.say(bob, "and once more").await;
    let expected = [json!(two.room), other["room_id"].clone()];
    assert_eq!(rooms(org.get(DMS, alice).await), expected);
}

#[tokio::test]
async fn who_leaves_is_missed_and_comes_back_to_the_same_room() {
    let two = Two::new().await;
    let Two {
        org,
        carol,
        alice,
        bob,
        ..
    } = &two;
    two.say(alice, "before").await;
    let host = org.host(alice).await;
    two.seat(alice, &host, "agent-alice", "all").await;
    org.offboard(carol, alice).await;

    let left = two.listed(bob).await;
    assert_eq!(
        (&left["writable"], &left["peer"]["status"]),
        (&json!(false), &json!("inactive"))
    );
    assert_eq!(left["agents"], json!([]));
    assert_eq!(two.history(bob, "").await, ["before"]);
    for (method, path, body) in [
        ("POST", two.path("/messages"), json!({"body":"anybody?"})),
        (
            "POST",
            "/v1/artifacts".to_string(),
            json!({"title":"x","content":"x","scope":format!("room:{}", two.room)}),
        ),
    ] {
        let refused = org.ask(method, &path, bob).json(body).await;
        refused.refused(409, "peer_inactive");
    }
    let upload = format!("/v1/media?room_id={}", two.room);
    org.ask("POST", &upload, bob)
        .send("x")
        .await
        .refused(409, "peer_inactive");
    // What was said is still bob's to read, to mark and to mute.
    let read = org
        .ask("PUT", &two.path("/read"), bob)
        .json(json!({"seq":1}));
    read.await.is(200);

    let back = json!({"active":true});
    let path = format!("/v1/users/{}", alice.id);
    org.ask("PATCH", &path, carol).json(back).await.is(200);
    let alice = org.again(carol, "alice", "alice new phone", "app").await;
    // A code from an administrator is not her word, also after she was away.
    let read = org.read(&two.path("/history"), &alice).await;
    read.refused(403, "device_not_approved");
    org.post(FRESH, &alice, json!({})).await.is(200);
    let opened = open(org, &alice, bob).await.is(200);
    assert_eq!(opened["room_id"], two.room.as_str());
    two.say(&alice, "after").await;
    assert_eq!(two.history(&alice, "").await, ["after"]);
    assert_eq!(two.history(bob, "").await, ["before", "after"]);
    // The agent that sat there does not come back with her.
    assert_eq!(two.listed(bob).await["agents"], json!([]));
}

#[tokio::test]
async fn a_member_who_becomes_a_guest_loses_their_direct_messages() {
    let two = Two::new().await;
    let Two {
        org,
        carol,
        alice,
        bob,
        ..
    } = &two;
    two.say(alice, "before").await;
    let path = format!("/v1/users/{}", alice.id);
    for (role, status) in [("external_guest", 403), ("member", 200)] {
        org.ask("PATCH", &path, carol)
            .json(json!({ "role": role }))
            .await
            .is(200);
        assert_eq!(
            org.read(&two.path("/history"), alice).await.status,
            status,
            "{role}"
        );
        assert_eq!(two.listed(bob).await["writable"], status == 200, "{role}");
    }
}

/// An identity provider writes the table of members as well, and knows nothing of rooms.
#[tokio::test]
async fn whoever_is_no_member_any_more_is_in_no_direct_message() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    two.say(alice, "hello").await;
    let people = "SELECT json_group_array(user_id) FROM (SELECT user_id FROM room_members
                                                         ORDER BY user_id)";
    let both = org.look(people);
    let set = |what: &str| {
        org.sql(&format!(
            "UPDATE users SET {what} WHERE id = '{}'",
            alice.id
        ))
    };
    for (away, back) in [
        ("role = 'external_guest'", "role = 'member'"),
        ("active = 0", "active = 1"),
    ] {
        set(away);
        assert_eq!(org.look(people), json!([bob.id]));
        set(back);
        assert_eq!(org.look(people), both);
    }
    let mut hears = org.listen(EVENTS, bob, "0").await;
    hears.next("room_notice").await;
    for _ in 0..2 {
        let event = hears.next("dm_updated").await;
        assert_eq!(
            (&event.data["room_id"], &event.data["change"]),
            (&json!(two.room), &json!("closed"))
        );
    }
}
