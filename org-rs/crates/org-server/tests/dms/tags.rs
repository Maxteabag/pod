//! A member's own tags on rooms of every kind.
use super::groups::{group, listed};
use super::*;

const WORK: &str = "Work";

fn settings(room: &str) -> String {
    format!("/v1/rooms/{room}/settings")
}

#[tokio::test]
async fn a_member_tags_a_room_for_themselves_alone() {
    let two = Two::new().await;
    let Two {
        org,
        carol,
        alice,
        bob,
        ..
    } = &two;
    let made = group(&two, json!({"member_user_ids":[bob.id]})).await;
    let none = json!({"muted_until":null,"notify":"mentions","tags":[]});
    assert_eq!(made["settings"], none);
    let team = text(&made["room_id"]);
    let desktop = org.second(carol, alice, "alice").await;
    two.say(alice, "hello").await;
    let mut own = org.listen(EVENTS, &desktop, "").await;
    let mut others = org.listen(EVENTS, bob, "").await;
    let tags = |who: &Person, room: &str, tags: Value| {
        let ask = org.ask("PATCH", &settings(room), who);
        ask.json(json!({ "tags": tags }))
    };

    // As on a Host they are names on one line, and come back sorted, each of them once.
    let answer = tags(alice, &team, json!([" Work ", "home", WORK, "Home"])).await;
    let mut hers = none.clone();
    hers["tags"] = json!(["Home", "Work", "home"]);
    assert_eq!(answer.is(200), json!({"room_id":team,"settings":hers}));
    let told = own.next("room_notice").await.data;
    let told = json!([told["room_id"], told["notice"], told["seq"]]);
    assert_eq!(told, json!([team, "settings", null]));
    // Nobody else has them. An administrator sees the room, and is not in it.
    for (who, expected) in [
        (alice, &hers),
        (&desktop, &hers),
        (bob, &none),
        (carol, &Value::Null),
    ] {
        assert_eq!(listed(org, who, &team).await["settings"], *expected);
    }
    for (body, code) in [
        (json!({"tags":[WORK,"  "]}), "invalid_settings"),
        (json!({"tags":["two\nlines"]}), "invalid_settings"),
        // Only between two people there is more to set.
        (json!({"tags":[],"calls":"silent"}), "invalid_settings"),
        (json!({}), "empty_patch"),
    ] {
        let refused = org.ask("PATCH", &settings(&team), alice).json(body).await;
        refused.refused(400, code);
    }
    let refused = tags(carol, &team, json!([WORK])).await;
    refused.refused(403, "room_forbidden");
    assert_eq!(listed(org, alice, &team).await["settings"], hers);

    // Between two people they stand beside the rest, and both lists say the same.
    let chat = two.room.clone();
    let silent = org.ask("PATCH", &settings(&chat), alice);
    silent.json(json!({"calls":"silent"})).await.is(200);
    let answer = tags(alice, &chat, json!([WORK])).await.is(200)["settings"].clone();
    let expected = json!({"muted_until":null,"notify":"all","calls":"silent","transcribe":"default",
        "tags":[WORK]});
    assert_eq!(answer, expected);
    assert_eq!(two.listed(alice).await["settings"], expected);
    assert_eq!(listed(org, alice, &chat).await["settings"], expected);
    assert_eq!(two.listed(bob).await["settings"]["tags"], json!([]));
    let answer = tags(alice, &chat, json!([])).await.is(200);
    assert_eq!(answer["settings"]["tags"], json!([]));

    // The next thing that bob hears is what somebody says.
    let said = two.say(alice, "bye").await;
    let notice = others.next("room_notice").await.data;
    assert_eq!(notice["seq"], said["seq"]);
}

/// Whoever adds a tag has to know the others.
#[tokio::test]
async fn an_agent_reads_and_changes_them_from_a_host_that_works_for_its_owner() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    let team = group(&two, json!({"member_user_ids":[bob.id]})).await;
    let team = text(&team["room_id"]);
    let host = org.host(alice).await;
    // It sees the chats in which its agent sits.
    two.seat(alice, &host, "agent-alice", "new").await;
    for room in [&team, &two.room] {
        let ask = org.ask("PATCH", &settings(room), &host);
        let ask = ask.header("pod-by-agent", "agent-alice");
        let ask = ask.header("pod-turn", "other");
        ask.json(json!({"tags":[WORK]})).await.is(200);
        for who in [&host, alice] {
            let settings = &listed(org, who, room).await["settings"];
            assert_eq!(settings["tags"], json!([WORK]), "{settings}");
        }
    }
    let of_bob = org.host(bob).await;
    assert_eq!(
        listed(org, &of_bob, &team).await["settings"]["tags"],
        json!([])
    );
    // One that does not work for her is told nothing of them.
    let hosts = format!("/v1/me/hosts/{}", host.device);
    let apart = org.ask("PATCH", &hosts, alice);
    apart.json(json!({"for_owner":false})).await.is(200);
    for room in [&team, &two.room] {
        assert_eq!(listed(org, &host, room).await["settings"], Value::Null);
    }
}

/// The address of whoever is let in again may be somebody else's by then.
#[tokio::test]
async fn what_somebody_set_for_a_room_ends_with_their_membership() {
    let two = Two::new().await;
    let Two {
        org, carol, alice, ..
    } = &two;
    let team = json!({"slug":"team","name":"Team"});
    org.post("/v1/groups", carol, team).await.is(201);
    let comes = || {
        org.post(
            "/v1/groups/team/members",
            carol,
            json!({"user_id":alice.id}),
        )
    };
    comes().await.is(200);
    let room = json!({"name":"team","group_slug":"team"});
    let room = org.post("/v1/rooms", carol, room).await.is(201);
    let room = text(&room["room_id"]);
    let begins = listed(org, alice, &room).await["settings"].clone();
    let all = json!({"tags":[WORK],"notify":"none","muted_until":1});
    let set = org.ask("PATCH", &settings(&room), alice).json(all).await;
    assert_ne!(set.is(200)["settings"], begins);

    org.offboard(carol, alice).await;
    let path = format!("/v1/users/{}", alice.id);
    let back = json!({"active":true});
    org.ask("PATCH", &path, carol).json(back).await.is(200);
    let new = org.again(carol, "alice", "alice tablet", "app").await;
    comes().await.is(200);
    assert_eq!(listed(org, &new, &room).await["settings"], begins);
}

#[tokio::test]
async fn a_guest_keeps_them_when_they_sign_in_again() {
    let two = Two::new().await;
    let Two { org, carol, .. } = &two;
    let room = group(&two, json!({})).await;
    let room = text(&room["room_id"]);
    let guest = json!({"role":"external_guest","room_ids":[room]});
    let guest = org.join(carol, "guest", guest).await;
    let all = json!({"tags":[WORK],"notify":"none","muted_until":1});
    let set = org.ask("PATCH", &settings(&room), &guest).json(all).await;
    let set = set.is(200)["settings"].clone();
    // So an identity provider does at each sign-in.
    org.sql(&format!(
        "UPDATE users SET role = 'external_guest' WHERE id = '{}'",
        guest.id
    ));
    assert_eq!(listed(org, &guest, &room).await["settings"], set);
}
