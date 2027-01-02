//! What a phone is told of a room that is no direct message.
use super::key::Key;
use super::*;
use std::time::{Duration, Instant};

const KEY: Key = Key([7; 32]);

/// What an app sends that can open such a room, from a phone that gave a key.
fn opens_rooms(address: &str) -> Value {
    let mut body = registration(address);
    body["features"] = json!(["org_room/1"]);
    body["sealing_key"] = json!(KEY.public());
    body
}

impl Scene {
    /// The room of this scene is one of all three. alice has an app of before.
    async fn team() -> Self {
        let mut scene = Self::new().await;
        for (who, name) in [(&scene.bob, "bob"), (&scene.carol, "carol")] {
            register(&scene.org, who, opens_rooms(name)).await.is(200);
        }
        let all = json!({"name":"Launch team","member_user_ids":[scene.bob.id,scene.carol.id]});
        let made = scene.org.post("/v1/rooms", &scene.alice, all).await;
        scene.room = text(&made.is(201)["room_id"]);
        scene
    }

    /// Who reads what on their phone, once it is opened there.
    async fn reads(&self) -> Vec<(String, String)> {
        let told = self.told().await.into_iter();
        let read = told.map(|(to, push)| {
            let opened = KEY.opens(&push.payload);
            (to, text(&opened["aps"]["alert"]["body"]))
        });
        read.collect()
    }
}

/// Of everything else it says nothing, for agents may write a lot in such a room.
#[tokio::test]
async fn a_phone_is_told_of_what_is_meant_for_its_owner() {
    let scene = Scene::team().await;
    let Scene {
        org,
        carol,
        alice,
        bob,
        ..
    } = &scene;
    let post = |who: &Person, message: Value| {
        let (path, who) = (scene.path("/messages"), who.clone());
        async move { org.post(&path, &who, message).await.is(201) }
    };
    let host = org.host(bob).await;
    let of_bob = post(bob, json!({"body":"one"})).await["id"].clone();
    let two = json!({"body":"two","from_agent":"agent-bob"});
    let of_his_agent = post(&host, two).await["id"].clone();
    assert_eq!(scene.reads().await, []);

    let named = |who: &str| {
        (
            format!("pg1.{who}"),
            "alice mentioned you in Launch team".to_string(),
        )
    };
    let answered = (
        "pg1.bob".to_string(),
        "alice replied to you in Launch team".to_string(),
    );
    for (message, expected) in [
        (json!({"body":"anybody there?"}), vec![]),
        (json!({"body":"Look, @Bob: it is done"}), vec![named("bob")]),
        (json!({"body":"bob@bob.example.test and @bobby"}), vec![]),
        // Agents are called like that, and name each other.
        (
            json!({"body":"@bob-helper, @bob_2 and @bob.helper"}),
            vec![],
        ),
        (json!({"body":"It is @bob's turn"}), vec![named("bob")]),
        (json!({"body":"That was @bob. Look"}), vec![named("bob")]),
        (
            json!({"body":"@bob and @carol"}),
            vec![named("bob"), named("carol")],
        ),
        (
            json!({"body":"look","mentions":["@Bob"]}),
            vec![named("bob")],
        ),
        (
            json!({"body":"look","mentions":[carol.id]}),
            vec![named("carol")],
        ),
        (json!({"body":"yes","reply_to":of_bob}), vec![answered]),
        (
            json!({"body":"@bob yes","reply_to":of_bob}),
            vec![named("bob")],
        ),
        // That was the agent's word, and is answered to the agent.
        (json!({"body":"good","reply_to":of_his_agent}), vec![]),
    ] {
        post(alice, message.clone()).await;
        assert_eq!(scene.reads().await, expected, "{message}");
    }
    // One's own words are no news, and those of one's agent are.
    post(bob, json!({"body":"@bob note this"})).await;
    assert_eq!(scene.reads().await, []);
    let done = json!({"body":"@bob it is done","from_agent":"agent-bob"});
    post(&host, done).await;
    let by_agent = "agent-bob mentioned you in Launch team".to_string();
    assert_eq!(scene.reads().await, [("pg1.bob".to_string(), by_agent)]);
    // Her app would not know what to do with it.
    post(bob, json!({"body":"@alice look"})).await;
    assert_eq!(scene.reads().await, []);
}

#[tokio::test]
async fn the_first_word_of_a_name_is_enough_where_nobody_else_has_it() {
    let scene = Scene::team().await;
    let Scene {
        org,
        carol,
        alice,
        bob,
        ..
    } = &scene;
    org.rename(bob, json!({"display_name":"Bob Example"})).await;
    let who = |expected: &'static [&str]| expected.iter().map(|who| format!("pg1.{who}"));
    for (renamed, body, expected) in [
        (None, "@bob look", &["bob"][..]),
        (Some("Bob Stone"), "@bob look", &[]),
        (None, "@Bob example, look", &["bob"]),
        (None, "@bob stone look", &["carol"]),
        // At one place the longest name counts.
        (Some("Bob"), "@bob example look", &["bob"]),
        (None, "@bob look", &["carol"]),
        (Some("Bob-Ann Stone"), "@bob-ann look", &["carol"]),
        (None, "@bob look", &["bob"]),
    ] {
        if let Some(name) = renamed {
            org.rename(carol, json!({ "display_name": name })).await;
        }
        scene.say(alice, body).await;
        assert_eq!(
            scene.who().await,
            who(expected).collect::<Vec<_>>(),
            "{body}"
        );
    }
}

/// Nobody else is served while the server looks for whom a message names.
#[tokio::test]
async fn a_long_message_to_many_people_holds_nobody_up() {
    let scene = Scene::team().await;
    let Scene { org, alice, .. } = &scene;
    org.sql(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 400)
         INSERT INTO users (id, email, display_name, role, created_at)
         SELECT 'many-' || i, i || '@example.test', 'Person' || i || ' Example', 'member', 0
         FROM n",
    );
    org.sql(&format!(
        "INSERT INTO room_members (room_id, user_id)
         SELECT '{}', id FROM users WHERE id LIKE 'many-%'",
        scene.room
    ));
    let began = Instant::now();
    for message in [
        json!({"body":"@".repeat(200_000)}),
        json!({"body":"@bob ".repeat(40_000)}),
        json!({"body":"look","mentions":vec!["@nobody"; 40_000]}),
    ] {
        let path = scene.path("/messages");
        org.post(&path, alice, message).await.is(201);
    }
    let took = began.elapsed();
    assert!(took < Duration::from_secs(10), "{took:?}");
    assert_eq!(scene.who().await, ["pg1.bob"]);
}

#[tokio::test]
async fn everybody_says_for_each_room_what_they_hear_of_it() {
    let scene = Scene::team().await;
    let Scene {
        org, alice, bob, ..
    } = &scene;
    let set = |settings: Value| {
        org.ask("PATCH", &scene.path("/settings"), bob)
            .json(settings)
    };
    let later = now_ms() + 3_600_000;
    for (settings, of_all, of_his) in [
        (json!({"notify":"all"}), true, true),
        (json!({"notify":"none"}), false, false),
        (json!({"notify":"mentions"}), false, true),
        (json!({ "muted_until": later }), false, false),
        (json!({"muted_until":null}), false, true),
    ] {
        let answer = set(settings.clone()).await.is(200)["settings"].clone();
        for (field, value) in settings.as_object().unwrap() {
            assert_eq!(answer[field], *value);
        }
        for (body, is_told) in [("anybody?", of_all), ("@bob?", of_his)] {
            scene.say(alice, body).await;
            let who = scene.who().await;
            assert_eq!(!who.is_empty(), is_told, "{settings}, {body}: {who:?}");
        }
    }
    for (body, code) in [
        (json!({"notify":"loud"}), "invalid_settings"),
        (json!({"transcribe":"always"}), "invalid_settings"),
        (json!({}), "empty_patch"),
    ] {
        set(body).await.refused(400, code);
    }
    // What he has read where he is, his phone does not tell him.
    let said = scene.say(alice, "@bob here").await;
    let read = org.ask("PUT", &scene.path("/read"), bob);
    read.json(json!({"seq":said["seq"]})).await.is(200);
    assert_eq!(scene.who().await, [] as [&str; 0]);
}

/// What a room is called goes out only sealed.
#[tokio::test]
async fn nobody_on_the_way_reads_what_a_room_is_called() {
    let scene = Scene::team().await;
    let Scene {
        org, alice, bob, ..
    } = &scene;
    let set = org.ask("PATCH", &scene.path("/settings"), bob);
    set.json(json!({"notify":"all"})).await.is(200);
    let mut wants_words = opens_rooms("bob");
    wants_words["previews"] = json!(true);
    let mut without_a_key = opens_rooms("bob");
    without_a_key["sealing_key"] = Value::Null;
    let mut plain_words = without_a_key.clone();
    plain_words["previews"] = json!(true);
    for (phone, expected) in [
        (
            opens_rooms("bob"),
            json!({"body":"New message from alice in Launch team"}),
        ),
        (
            wants_words,
            json!({"title":"Launch team","body":"alice: the marigold plan"}),
        ),
        (without_a_key, json!({"body":"New message from alice"})),
        (
            plain_words,
            json!({"title":"alice","body":"the marigold plan"}),
        ),
    ] {
        let is_sealed = register(org, bob, phone).await.is(200)["sealed"] == true;
        scene.say(alice, "the marigold plan").await;
        let told = scene.told().await;
        let [(_, push)] = &told[..] else {
            panic!("{told:?}");
        };
        assert!(!push.payload.to_string().contains("Launch team"));
        let read = match is_sealed {
            true => KEY.opens(&push.payload),
            false => push.payload.clone(),
        };
        assert_eq!(read["aps"]["alert"], expected);
    }
    // An Android phone is told where there is something, and looks for itself.
    let mut phone = android("bob");
    phone["features"] = json!(["org_room/1"]);
    register(org, bob, phone).await.is(200);
    let said = scene.say(alice, "the marigold plan").await;
    let told = scene.told().await;
    let expected = json!({"kind":"org-message","org_id":org.state.org_id,
        "device_id":bob.device,"room_id":scene.room,"seq":said["seq"]});
    assert_eq!(told[0].1.payload, expected);
}
