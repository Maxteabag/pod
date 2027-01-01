//! All that is new, in one answer.
use super::*;
use org_core::now_ms;

const HOUR: i64 = 60 * 60 * 1000;

fn cursor(pulled: &Value) -> String {
    format!("since={}", text(&pulled["cursor"]))
}

/// What was said, by the room it was said in.
fn said(pulled: &Value) -> Vec<(String, Vec<String>)> {
    let rooms = pulled["rooms"].as_array().expect("rooms");
    let said = rooms.iter().map(|room| {
        let bodies = fields(&room["messages"], "body");
        (text(&room["room_id"]), bodies)
    });
    said.filter(|(_, bodies)| !bodies.is_empty()).collect()
}

fn words(room: &str, said: &[&str]) -> (String, Vec<String>) {
    let said = said.iter().map(|word| word.to_string());
    (room.to_string(), said.collect())
}

#[tokio::test]
async fn the_first_one_is_everything_and_the_next_what_is_new() {
    let scene = Scene::new().await;
    let Scene { alice, bob, .. } = &scene;
    let podcast = json!({"artifact_kind":"podcast","version_label":"v1",
        "payload":{"chapters":[{"title":"Start","start_sec":0}]}});
    let podcast = scene.publish(bob, "Podcast", podcast).await;
    let private = json!({"scope":"private"});
    let note = scene.publish(alice, "Note", private.clone()).await;
    let draft = scene.publish(bob, "Draft", private.clone()).await;

    let first = scene.pull(&scene.host, "").await;
    let listed = scene.org.get(ARTIFACTS, &scene.host).await;
    assert_eq!(first["artifacts"], listed["artifacts"]);
    assert_eq!(fields(&first["artifacts"], "id"), [&*note, &podcast]);
    let rest = json!([
        first["from_start"],
        first["has_more"],
        first["gone"],
        first["rooms"]
    ]);
    assert_eq!(rest, json!([true, false, [], []]));

    let none = scene.pull(&scene.host, &cursor(&first)).await;
    let expected = json!({"org_id":scene.org.state.org_id,"cursor":none["cursor"],
        "has_more":false,"from_start":false,"artifacts":[],"gone":[],"rooms":[]});
    assert_eq!(none, expected);

    scene
        .change(alice, &podcast, json!({"content":"Second"}))
        .await;
    scene
        .change(
            bob,
            &podcast,
            json!({"content":"Third","version_label":"v2"}),
        )
        .await;
    scene.share(bob, &draft, &[alice]).await;
    scene.delete(alice, &format!("{ARTIFACTS}/{note}")).await;
    let next = scene.pull(&scene.host, &cursor(&none)).await;
    // Once, however often it changed, and as it is now.
    assert_eq!(fields(&next["artifacts"], "id"), [&*podcast, &draft]);
    let now = &next["artifacts"][0];
    assert_eq!(
        json!([now["revision"], now["version_label"]]),
        json!([3, "v2"])
    );
    assert_eq!(next["gone"], json!([note]));

    scene.share(bob, &draft, &[]).await;
    let last = scene.pull(&scene.host, &cursor(&next)).await;
    assert_eq!(
        json!([last["artifacts"], last["gone"]]),
        json!([[], [draft]])
    );
}

#[tokio::test]
async fn a_page_says_that_there_is_more() {
    let scene = Scene::new().await;
    let begin = scene.pull(&scene.host, "").await;
    let mut made = Vec::new();
    for title in ["One", "Two", "Three", "Four", "Five"] {
        made.push(scene.publish(&scene.bob, title, json!({})).await);
    }
    let mut place = cursor(&begin);
    let mut pages = Vec::new();
    loop {
        let page = scene.pull(&scene.host, &format!("{place}&limit=2")).await;
        pages.push(fields(&page["artifacts"], "id"));
        place = cursor(&page);
        if page["has_more"] == false {
            break;
        }
        assert!(pages.len() < 9, "it has no end");
    }
    assert_eq!(pages, [&made[..2], &made[2..4], &made[4..]]);
    let after = scene.pull(&scene.host, &place).await;
    assert_eq!(after["artifacts"], json!([]));
}

/// What is large comes in more answers, each of which a Host can read.
#[tokio::test]
async fn an_answer_is_no_larger_than_a_host_reads() {
    let scene = Scene::new().await;
    let begin = scene.pull(&scene.host, "").await;
    let large = "x".repeat(1_000_000);
    let mut made = Vec::new();
    for n in 0..17 {
        // One of them is said to have changed again, long after it was new.
        let rows = json!({"payload":{"rows":large}});
        made.push(scene.publish(&scene.bob, &n.to_string(), rows).await);
    }
    scene
        .change(&scene.bob, &made[0], json!({"title":"0"}))
        .await;
    for said in 0..11 {
        let words = format!("{said:02} {}", "x".repeat(1_500_000));
        scene.say(&scene.bob, &scene.with_bob, &words).await;
    }

    let mut place = cursor(&begin);
    let (mut artifacts, mut words) = (Vec::new(), Vec::new());
    for turn in 0.. {
        assert!(turn < 28, "it has no end");
        let path = format!("/v1/pull?include_rooms=1&limit=500&{place}");
        let reply = scene.org.read(&path, &scene.host).await;
        assert!(reply.body.len() <= 16 * 1024 * 1024, "too large");
        let pulled = reply.is(200);
        artifacts.extend(fields(&pulled["artifacts"], "id"));
        for (_, bodies) in said(&pulled) {
            words.extend(bodies.iter().map(|body| body[..2].to_string()));
        }
        place = cursor(&pulled);
        if pulled["has_more"] == false {
            break;
        }
    }
    // The one that changed again may be told twice, and is told as it was last.
    artifacts.dedup();
    assert_eq!(artifacts[..17], made);
    let expected: Vec<_> = (0..11).map(|said| format!("{said:02}")).collect();
    assert_eq!(words, expected);
    assert!(artifacts[17..].iter().all(|again| *again == made[0]));
}

#[tokio::test]
async fn a_pull_leaves_out_payloads_where_that_is_asked() {
    let scene = Scene::new().await;
    let begin = scene.pull(&scene.host, "").await;
    let shown = json!({"payload":{"n":1},"scope":format!("room:{}", scene.with_bob)});
    scene.publish(&scene.bob, "Shown", shown).await;
    let open = json!({"payload":{"n":2}});
    scene.publish(&scene.bob, "Open", open).await;
    // One for everybody, and one of the room.
    let both = |pulled: &Value| {
        let mut rooms = pulled["rooms"].as_array().unwrap().iter();
        let room = rooms.find(|room| room["room_id"] == *scene.with_bob);
        [&pulled["artifacts"][0], &room.unwrap()["artifacts"][0]].map(Value::clone)
    };
    for since in [String::new(), cursor(&begin)] {
        let asked = format!("include_rooms=1&{since}");
        let mut rows = both(&scene.pull(&scene.host, &asked).await);
        for row in &mut rows {
            let row = row.as_object_mut().unwrap();
            let payload = row.remove("payload");
            assert!(payload.is_some_and(|payload| payload.is_object()));
            row.insert("payload_left_out".into(), json!(true));
        }
        let asked = format!("{asked}&payload=none");
        assert_eq!(
            both(&scene.pull(&scene.host, &asked).await),
            rows,
            "{asked}"
        );
    }
    let refused = scene.org.read("/v1/pull?payload=some", &scene.host).await;
    refused.refused(400, "invalid_payload");
}

#[tokio::test]
async fn a_time_does_as_well_as_a_cursor() {
    let scene = Scene::new().await;
    let old = scene.publish(&scene.bob, "Old", json!({})).await;
    scene
        .org
        .sql(&format!("UPDATE org_events SET at_ms = at_ms - {HOUR}"));
    let new = scene.publish(&scene.bob, "New", json!({})).await;

    let since = |since: i64| format!("since={since}");
    let pulled = scene.pull(&scene.host, &since(now_ms() - HOUR / 2)).await;
    assert_eq!(fields(&pulled["artifacts"], "id"), [&*new]);
    assert_eq!(pulled["from_start"], false);
    let later = scene.pull(&scene.host, &cursor(&pulled)).await;
    assert_eq!(later["artifacts"], json!([]));

    // What is from before the log is in no event. So whoever goes back as far as that, or comes
    // from the log of another server, is told everything that is there.
    for since in [since(now_ms() - 2 * HOUR), since(0), since(999_999)] {
        let pulled = scene.pull(&scene.host, &since).await;
        assert_eq!(fields(&pulled["artifacts"], "id"), [&*new, &old], "{since}");
        assert_eq!(pulled["from_start"], true, "{since}");
    }
}

#[tokio::test]
async fn an_agent_is_told_of_the_conversations_it_sits_in() {
    let scene = Scene::new().await;
    let Scene {
        alice,
        bob,
        erin,
        host,
        ..
    } = &scene;
    let Scene {
        with_bob,
        with_erin,
        team,
        ..
    } = &scene;
    let begin = scene.pull(host, "include_rooms=1").await;
    scene.say(bob, with_bob, "for the first").await;
    scene.say(erin, with_erin, "for the second").await;
    scene.say(bob, team, "for the group").await;
    let shown = json!({"scope": format!("room:{with_bob}")});
    let shown = scene.publish(alice, "Shown to bob", shown).await;

    let first = words(with_bob, &["for the first"]);
    let second = words(with_erin, &["for the second"]);
    let group = words(team, &["for the group"]);
    for (agent, expected) in [
        ("agent-one", vec![first.clone(), group.clone()]),
        ("agent-two", vec![second.clone(), group.clone()]),
        // One that nobody let in anywhere.
        ("agent-three", vec![group.clone()]),
    ] {
        for since in [String::new(), cursor(&begin)] {
            let asked = format!("include_rooms=1&agent_name={agent}&{since}");
            let pulled = scene.pull(host, &asked).await;
            let mut told = said(&pulled);
            told.sort_by_key(|(room, _)| expected.iter().position(|(id, _)| id == room));
            assert_eq!(told, expected, "{asked}");
            let its = pulled.to_string().contains(&shown);
            assert_eq!(its, agent == "agent-one", "{asked}");
        }
    }
    let all = scene
        .pull(host, &format!("include_rooms=1&{}", cursor(&begin)))
        .await;
    assert_eq!(said(&all), [first, second, group]);
    let room = &all["rooms"][0];
    assert_eq!(json!([room["name"], room["kind"]]), json!(["bob", "dm"]));
    assert_eq!(fields(&room["artifacts"], "id"), [&*shown]);

    // Whoever does not ask for the rooms is told nothing of them.
    let told = |pulled: Value| json!([pulled["artifacts"], pulled["gone"], pulled["rooms"]]);
    let without = scene.pull(host, &cursor(&begin)).await;
    assert_eq!(told(without), json!([[], [], []]));

    scene.delete(alice, &format!("{ARTIFACTS}/{shown}")).await;
    let gone = scene
        .pull(host, &format!("include_rooms=1&{}", cursor(&all)))
        .await;
    assert_eq!(
        json!([gone["gone"], gone["rooms"][0]["gone"]]),
        json!([[], [shown]])
    );
    let without = scene.pull(host, &cursor(&all)).await;
    assert_eq!(told(without), json!([[], [], []]));
}

#[tokio::test]
async fn an_agent_that_was_sent_away_is_told_nothing_more() {
    let scene = Scene::new().await;
    let begin = scene.pull(&scene.host, "include_rooms=1").await;
    let seat = scene.seat(&scene.with_erin, "agent-one", "all").await;
    scene.say(&scene.erin, &scene.with_erin, "for both").await;
    let asked = format!("include_rooms=1&agent_name=agent-one&{}", cursor(&begin));
    let told = said(&scene.pull(&scene.host, &asked).await);
    assert_eq!(told, [words(&scene.with_erin, &["for both"])]);

    scene.delete(&scene.erin, &seat).await;
    let pulled = scene.pull(&scene.host, &asked).await;
    assert_eq!(pulled["rooms"], json!([]));
}

#[tokio::test]
async fn what_an_administrator_may_look_into_is_not_new_to_them() {
    let scene = Scene::new().await;
    let host = scene.org.host(&scene.erin).await;
    let begin = scene.pull(&host, "include_rooms=1").await;
    let plan = json!({"scope":"group:engineering"});
    let plan = scene.publish(&scene.bob, "Plan", plan).await;
    scene.say(&scene.bob, &scene.team, "among us").await;
    // It is all open to erin, who asks for it.
    let listed = scene.org.get(ARTIFACTS, &host).await;
    assert_eq!(fields(&listed["artifacts"], "id"), [&*plan]);
    let rooms = scene.org.get("/v1/rooms", &host).await;
    assert_eq!(fields(&rooms["rooms"], "room_id"), [&*scene.team]);

    for since in [String::new(), cursor(&begin)] {
        let pulled = scene.pull(&host, &format!("include_rooms=1&{since}")).await;
        let told = json!([pulled["artifacts"], pulled["gone"], pulled["rooms"]]);
        assert_eq!(told, json!([[], [], []]), "{since}");
    }
}

#[tokio::test]
async fn a_person_pulls_for_themselves() {
    let scene = Scene::new().await;
    let pulled = scene.pull(&scene.bob, "include_rooms=1").await;
    assert_eq!(
        said(&pulled),
        [words(&scene.with_bob, &["before the agent"])]
    );
    assert_eq!(fields(&pulled["rooms"], "room_id").len(), 2);
    for (who, agent, code) in [
        (&scene.bob, "agent-one", "agent_name_not_allowed"),
        (&scene.host, "%20", "invalid_agent_name"),
    ] {
        let path = format!("/v1/pull?agent_name={agent}");
        scene.org.read(&path, who).await.refused(400, code);
    }
}

#[tokio::test]
async fn the_first_one_has_the_latest_of_each_room() {
    let scene = Scene::new().await;
    for body in ["one", "two", "three"] {
        scene.say(&scene.bob, &scene.team, body).await;
    }
    let pulled = scene.pull(&scene.host, "include_rooms=1&limit=2").await;
    assert_eq!(said(&pulled), [words(&scene.team, &["two", "three"])]);
    // Also those in which nothing was said, so that it is a list of them.
    let rooms = fields(&pulled["rooms"], "room_id");
    assert_eq!(rooms, [&*scene.team, &scene.with_bob, &scene.with_erin]);
}
