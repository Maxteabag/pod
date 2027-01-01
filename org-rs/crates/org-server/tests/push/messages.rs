use super::*;

fn body(push: &Notification) -> &Value {
    &push.payload["aps"]["alert"]["body"]
}

#[tokio::test]
async fn the_phone_of_the_other_one_is_told_without_the_words() {
    let scene = Scene::new().await;
    let said = scene.say(&scene.alice, "the marigold plan").await;
    let told = scene.told().await;
    let expected = Notification::alert(
        format!("org-message:{}", scene.room),
        json!({
            "aps": {
                "alert": {"body": "New message from alice"},
                "sound": "default",
                "thread-id": format!("{}/{}", scene.org.state.org_id, scene.room),
                "mutable-content": 1,
            },
            "body_loc_key": "notify.body.message_from",
            "body_loc_args": ["alice"],
            "kind": "org-message",
            "device_id": scene.bob.device,
            "org_id": scene.org.state.org_id,
            "origin": "https://org-alpha.example.test",
            "room_id": scene.room,
            "seq": said["seq"],
        }),
    );
    assert_eq!(told, [("pg1.bob".to_string(), expected)]);
    // It is said once.
    assert_eq!(scene.told().await, []);
}

#[tokio::test]
async fn what_was_read_or_is_muted_is_not_told() {
    let scene = Scene::new().await;
    let Scene {
        org, alice, bob, ..
    } = &scene;
    let settings = scene.path("/settings");
    for (settings_of_bob, is_told) in [
        (json!({"notify":"none"}), false),
        (json!({"notify":"all"}), true),
        (json!({"muted_until":now_ms() + 3_600_000}), false),
        (json!({"muted_until":now_ms() - 1}), true),
        (json!({"muted_until":null}), true),
    ] {
        let set = org.ask("PATCH", &settings, bob);
        set.json(settings_of_bob.clone()).await.is(200);
        scene.say(alice, "anybody?").await;
        let who = scene.who().await;
        assert_eq!(who.is_empty(), !is_told, "{settings_of_bob}: {who:?}");
    }
    let said = scene.say(alice, "still there?").await;
    let read = org.ask("PUT", &scene.path("/read"), bob);
    read.json(json!({"seq":said["seq"]})).await.is(200);
    assert_eq!(scene.told().await, []);
    // What alice wants for herself changes nothing for bob, and he hears of hers no more for it.
    let set = org.ask("PATCH", &settings, alice);
    set.json(json!({"notify":"none"})).await.is(200);
    scene.say(alice, "and now?").await;
    assert_eq!(scene.who().await, ["pg1.bob"]);
    scene.say(bob, "now I am").await;
    assert_eq!(scene.told().await, []);
}

#[tokio::test]
async fn several_messages_are_told_as_one() {
    let scene = Scene::new().await;
    scene.say(&scene.alice, "one").await;
    scene.say(&scene.alice, "two").await;
    // It waits for bob to read it where he is, and then for nothing.
    assert_eq!(scene.told_by(0).await, []);
    let last = scene.say(&scene.alice, "three").await;
    let told = scene.told().await;
    assert_eq!(told.len(), 1);
    assert_eq!(told[0].1.payload["seq"], last["seq"]);
    let next = scene.say(&scene.alice, "four").await;
    let told = scene.told().await;
    assert_eq!(told.len(), 1);
    assert_eq!(told[0].1.payload["seq"], next["seq"]);
}

#[tokio::test]
async fn all_phones_of_a_person_are_told_and_not_those_of_the_writer() {
    let scene = Scene::new().await;
    let Scene {
        org,
        carol,
        alice,
        bob,
        ..
    } = &scene;
    let second = org.second(carol, bob, "bob").await;
    register(org, &second, registration("bob-second"))
        .await
        .is(200);
    let own = org.second(carol, alice, "alice").await;
    register(org, &own, registration("alice-second"))
        .await
        .is(200);
    scene.say(alice, "hello").await;
    assert_eq!(scene.who().await, ["pg1.bob", "pg1.bob-second"]);
}

/// An agent writes while its owner is elsewhere.
#[tokio::test]
async fn an_agent_is_told_of_by_its_own_name_and_to_its_owner_too() {
    let scene = Scene::new().await;
    let Scene { org, alice, .. } = &scene;
    let host = org.host(alice).await;
    let seat = json!({"host_id":host.device,"agent_name":"agent-alice","history":"new"});
    org.post(&scene.path("/agents"), alice, seat).await.is(201);
    let message = json!({"body":"the marigold plan is done","from_agent":"agent-alice"});
    org.post(&scene.path("/messages"), &host, message)
        .await
        .is(201);
    let told = scene.told().await;
    let told: Vec<_> = told
        .iter()
        .map(|(to, push)| (to.as_str(), body(push)))
        .collect();
    let said = json!("New message from agent-alice");
    assert_eq!(told, [("pg1.alice", &said), ("pg1.bob", &said)]);
}

#[tokio::test]
async fn whoever_wants_the_words_gets_them_where_they_may_leave_the_organization() {
    let scene = Scene::new().await;
    let Scene {
        org,
        carol,
        alice,
        bob,
        ..
    } = &scene;
    let mut wanted = registration("bob");
    wanted["previews"] = json!(true);
    register(org, bob, wanted).await.is(200);
    let long = format!("the marigold\n\n plan {}", "x".repeat(200));
    scene.say(alice, &long).await;
    let told = scene.told().await;
    let shown = format!("the marigold plan {}", "x".repeat(122));
    let payload = &told[0].1.payload;
    assert_eq!(
        payload["aps"]["alert"],
        json!({"title":"alice","body":shown})
    );
    // Nobody has those in another language.
    assert_eq!(payload.get("body_loc_key"), None);

    let classify = |policy: &str| {
        org.sql(&format!(
            "INSERT OR REPLACE INTO org_meta (key, value) VALUES ('org_policy', '{policy}')"
        ));
    };
    // A group of either of them is enough.
    for (slug, member) in [("of-alice", alice), ("of-bob", bob)] {
        let group = json!({"slug":slug,"name":slug,"data_classification":"confidential_local"});
        org.post("/v1/groups", carol, group).await.is(201);
        let member = json!({"user_id":member.id});
        let members = format!("/v1/groups/{slug}/members");
        let added = org.post(&members, carol, member).await;
        assert!(added.status < 300, "{}", added.json());
        scene.say(alice, "the marigold plan").await;
        let told = scene.told().await;
        assert_eq!(
            told[0].1.payload["aps"]["alert"],
            json!({"body":"New message from alice"}),
            "{slug}"
        );
        org.sql("DELETE FROM group_members");
    }
    let mut policy = serde_json::to_value(org_core::OrgPolicy::default()).unwrap();
    policy["data_classification"] = json!("confidential_local");
    classify(&policy.to_string());
    scene.say(alice, "the marigold plan").await;
    assert_eq!(body(&scene.told().await[0].1), "New message from alice");
    policy["data_classification"] = json!("internal");
    classify(&policy.to_string());
    scene.say(alice, "the marigold plan").await;
    assert_eq!(body(&scene.told().await[0].1), "the marigold plan");
}

#[tokio::test]
async fn nobody_is_told_of_a_room_of_a_group() {
    let scene = Scene::new().await;
    let Scene {
        org, alice, bob, ..
    } = &scene;
    let room = json!({"name":"Launch","kind":"group","member_user_ids":[bob.id]});
    let room = text(&org.post("/v1/rooms", alice, room).await.is(201)["room_id"]);
    let path = format!("/v1/rooms/{room}/messages");
    org.post(&path, alice, json!({"body":"hello"}))
        .await
        .is(201);
    assert_eq!(scene.told().await, []);
}

#[tokio::test]
async fn whoever_is_out_of_it_is_told_nothing_more() {
    for how in ["offboard", "revoke", "guest"] {
        let scene = Scene::new().await;
        let Scene {
            org,
            carol,
            alice,
            bob,
            ..
        } = &scene;
        scene.say(alice, "hello").await;
        match how {
            "offboard" => org.offboard(carol, bob).await,
            "revoke" => {
                let path = format!("/v1/devices/{}", bob.device);
                org.ask("DELETE", &path, bob).send("").await.is(200);
            }
            _ => {
                let path = format!("/v1/users/{}", bob.id);
                let role = json!({"role":"external_guest"});
                org.ask("PATCH", &path, carol).json(role).await.is(200);
            }
        }
        assert_eq!(scene.told().await, [], "{how}");
    }
}
