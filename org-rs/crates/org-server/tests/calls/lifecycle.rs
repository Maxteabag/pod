//! How a call begins, is answered and ends.
use super::*;
use org_core::now_ms;
use sfu::opened;

#[tokio::test]
async fn a_call_rings_is_answered_and_ends() {
    let s = Scene::new().await;
    let made = s.call(&s.alice, "video", "first").await;
    assert_eq!(made.header("cache-control"), "no-store");
    let made = made.is(201);
    let (call, join) = (&made["call"], &made["join"]);
    let id = text(&call["call_id"]);
    assert_eq!(made["crossed"], false);
    assert_eq!(call["state"], "ringing");
    assert_eq!(call["media"], "video");
    assert_eq!(call["caller_user_id"], s.alice.id.as_str());
    assert_eq!(call["callee_user_id"], s.bob.id.as_str());
    assert_eq!(call["room_id"], s.room.as_str());
    let rings_for = call["expires_at"].as_i64().unwrap() - call["created_at"].as_i64().unwrap();
    assert_eq!(rings_for, RING);
    // It rings at bob's and not at hers.
    assert_eq!(call["ring"], false);
    let path = format!("/v1/calls/{id}");
    assert_eq!(s.org.get(&path, &s.bob).await["call"]["ring"], true);
    assert_eq!(s.org.get(&path, &s.desktop).await["call"]["ring"], true);
    assert_eq!(join["provider"], "livekit");
    assert_eq!(join["url"], "wss://calls.example.test");
    assert_eq!(s.sfu.rooms(), std::slice::from_ref(&id));

    let answered = s.act(&s.bob, &id, "answer", json!({})).await.is(200);
    assert_eq!(answered["call"]["state"], "connecting");
    assert_eq!(s.org.get(&path, &s.desktop).await["call"]["ring"], false);
    // Nobody is there yet, whatever the two say.
    s.look(&id).await;
    assert_eq!(s.state(&id).await, "connecting");
    s.there(&id, &[&s.alice]).await;
    let now = s.now(&id).await;
    assert_eq!(now["state"], "connecting");
    assert_eq!(now["people"][0]["connected"], true);
    assert_eq!(now["people"][1]["connected"], false);
    s.there(&id, &[&s.alice, &s.bob]).await;
    let now = s.now(&id).await;
    assert_eq!(now["state"], "active");
    assert!(now["active_at"].is_i64());

    let ended = s.act(&s.alice, &id, "end", json!({})).await.is(200);
    assert_eq!(ended["call"]["state"], "ended");
    assert_eq!(ended["call"]["end_reason"], "hangup");
    assert_eq!(ended["call"]["people"][1]["connected"], false);
    assert_eq!(ended["join"], Value::Null);
    s.until("the room is closed", |s| s.sfu.rooms().is_empty())
        .await;
    // Whoever hangs up second finds it ended, and nothing changes.
    let revision = ended["call"]["revision"].clone();
    let again = s.act(&s.bob, &id, "end", json!({})).await.is(200);
    assert_eq!(again["call"]["revision"], revision);
    s.act(&s.bob, &id, "answer", json!({}))
        .await
        .refused(409, "call_over");
    s.act(&s.bob, &id, "join", json!({}))
        .await
        .refused(409, "call_over");
}

/// A Host calls nobody. It asks an app of its owner to, and both of the two see whose idea it was.
#[tokio::test]
async fn a_call_says_which_agent_asked_for_it() {
    let s = &Scene::new().await;
    let by = |agent: &str| {
        let call = json!({"media":"audio","client_nonce":"first","started_by_agent":agent});
        async move { s.org.post(&s.calls(), &s.alice, call).await }
    };
    by(" ").await.refused(400, "invalid_agent_name");
    for status in [201, 200] {
        let made = by("agent-alice").await.is(status);
        let path = format!("/v1/calls/{}", text(&made["call"]["call_id"]));
        for who in [&s.alice, &s.bob] {
            let call = &s.org.get(&path, who).await["call"];
            assert_eq!(call["started_by_agent"], "agent-alice");
        }
    }
}

#[tokio::test]
async fn a_way_in_is_for_one_call_and_one_device_and_for_a_minute() {
    let s = Scene::new().await;
    let before = now_ms();
    let made = s.call(&s.alice, "audio", "first").await.is(201);
    let id = text(&made["call"]["call_id"]);
    let answered = s.act(&s.bob, &id, "answer", json!({})).await.is(200);
    let again = s.act(&s.bob, &id, "join", json!({})).await.is(200);
    for (answer, who) in [(&made, &s.alice), (&answered, &s.bob), (&again, &s.bob)] {
        let said = opened(&text(&answer["join"]["token"]));
        assert_eq!(said["iss"], sfu::KEY);
        assert_eq!(said["sub"], seat(who));
        let until = said["exp"].as_i64().unwrap() * 1000;
        assert_eq!(answer["join"]["expires_at"], until);
        assert!(
            until > before + 55_000 && until <= now_ms() + 60_000,
            "{until}"
        );
        let video = &said["video"];
        assert_eq!(video["room"], id.as_str());
        assert_eq!(video["roomJoin"], true);
        for more in [
            "roomAdmin",
            "roomCreate",
            "roomList",
            "roomRecord",
            "hidden",
            "agent",
        ] {
            assert!(!video[more].as_bool().unwrap_or(false), "{more}");
        }
        assert_eq!(video["canPublishData"], false);
        let sources = ["camera", "microphone", "screen_share", "screen_share_audio"];
        assert_eq!(video["canPublishSources"], json!(sources));
    }
    // It is in the answer to the one who asked, and nowhere else.
    let read = s.org.get(&format!("/v1/calls/{id}"), &s.alice).await;
    assert_eq!(read.get("join"), None);
}

#[tokio::test]
async fn a_call_that_nobody_wants_is_over_at_once() {
    let s = Scene::new().await;
    for (who, what, state) in [
        (&s.bob, "decline", "declined"),
        (&s.desktop, "decline", "declined"),
        (&s.alice, "cancel", "cancelled"),
        // Which button it was does not matter, but who pressed it.
        (&s.bob, "end", "declined"),
        (&s.alice, "end", "cancelled"),
    ] {
        let id = s.rings().await;
        let over = s.act(who, &id, what, json!({})).await.is(200);
        assert_eq!(over["call"]["state"], state, "{what}");
        assert_eq!(over["call"]["end_reason"], Value::Null);
        let again = s.act(who, &id, what, json!({})).await.is(200);
        assert_eq!(again["call"]["state"], state);
        s.act(&s.bob, &id, "answer", json!({}))
            .await
            .refused(409, "call_over");
        s.until("the room is closed", |s| s.sfu.room(&id).is_none())
            .await;
        s.pass(60_000);
    }
}

#[tokio::test]
async fn a_call_that_nobody_answers_is_missed_at_its_limit() {
    let mut s = Scene::new().await;
    let id = s.rings().await;
    s.later(RING - 1_000).await;
    assert_eq!(s.state(&id).await, "ringing");
    // The server is stopped, and whoever asks the next one is told how it is and not how it was.
    s.pass(60_000);
    s.restarted(true);
    let missed = s.now(&id).await;
    assert_eq!(missed["state"], "missed");
    assert_eq!(missed["ended_at"], missed["expires_at"]);
    s.act(&s.bob, &id, "answer", json!({}))
        .await
        .refused(409, "call_over");
    org_calls::watch(&s.org.state).await;
    assert_eq!(s.org.look("SELECT state FROM calls"), "missed");
    assert_eq!(s.now(&id).await["ended_at"], missed["ended_at"]);
    assert!(s.sfu.rooms().is_empty());
    // The room is free for another one.
    s.rings().await;
}

#[tokio::test]
async fn an_answered_call_in_which_nobody_is_heard_fails() {
    let s = Scene::new().await;
    let id = s.rings().await;
    s.act(&s.bob, &id, "answer", json!({})).await.is(200);
    s.there(&id, &[&s.alice]).await;
    s.later(19_000).await;
    assert_eq!(s.state(&id).await, "connecting");
    s.later(1_000).await;
    let failed = s.now(&id).await;
    assert_eq!(failed["state"], "failed");
    assert_eq!(failed["end_reason"], "no_media");
    s.until("the room is closed", |s| s.sfu.rooms().is_empty())
        .await;
}

#[tokio::test]
async fn the_first_device_that_answers_has_the_call() {
    let s = Scene::new().await;
    let id = s.rings().await;
    let (one, other) = tokio::join!(
        s.act(&s.bob, &id, "answer", json!({})),
        s.act(&s.desktop, &id, "answer", json!({})),
    );
    let mut got = [one.status, other.status];
    got.sort_unstable();
    assert_eq!(got, [200, 409]);
    let (winner, loser) = if one.status == 200 {
        (&s.bob, &s.desktop)
    } else {
        (&s.desktop, &s.bob)
    };
    for what in ["answer", "join", "end", "decline"] {
        let reply = s.act(loser, &id, what, json!({})).await;
        reply.refused(409, "answered_elsewhere");
    }
    let yes = json!({"answer":"yes"});
    let reply = s.act(loser, &id, "consent", yes).await;
    reply.refused(409, "answered_elsewhere");
    // The answer to the first one may have got lost.
    s.act(winner, &id, "answer", json!({})).await.is(200);
    assert_eq!(s.state(&id).await, "connecting");
}

#[tokio::test]
async fn nobody_answers_their_own_call_or_joins_one_that_rings() {
    let s = Scene::new().await;
    let id = s.rings().await;
    s.act(&s.alice, &id, "answer", json!({}))
        .await
        .refused(409, "own_call");
    s.act(&s.bob, &id, "join", json!({}))
        .await
        .refused(409, "not_answered");
    // The caller may be cut off while it rings.
    s.act(&s.alice, &id, "join", json!({})).await.is(200);
    assert_eq!(s.state(&id).await, "ringing");
}

#[tokio::test]
async fn asking_twice_calls_once() {
    let s = Scene::new().await;
    let first = s.call(&s.alice, "audio", "same").await.is(201);
    let again = s.call(&s.alice, "audio", "same").await.is(200);
    assert_eq!(again["call"], first["call"]);
    assert!(again["join"]["token"].is_string());
    assert_eq!(again["crossed"], false);
    let id = text(&first["call"]["call_id"]);
    s.act(&s.bob, &id, "decline", json!({})).await.is(200);
    // Once it is over the same request finds that, and does not ring again.
    let over = s.call(&s.alice, "audio", "same").await.is(200);
    assert_eq!(over["call"]["state"], "declined");
    assert_eq!(over["join"], Value::Null);
    // What bob calls his has nothing to do with it.
    let own = s.call(&s.bob, "audio", "same").await.is(201);
    assert_ne!(own["call"]["call_id"], first["call"]["call_id"]);
    // Another device of his is told of the call, and has no way into it.
    let elsewhere = s.call(&s.desktop, "audio", "same").await.is(200);
    assert_eq!(elsewhere["call"]["call_id"], own["call"]["call_id"]);
    assert_eq!(elsewhere["join"], Value::Null);
}

#[tokio::test]
async fn a_call_that_ends_while_somebody_asks_for_a_way_in_has_none() {
    let s = Scene::new().await;
    let id = s.talks().await;
    let end = format!(
        "UPDATE calls SET state = 'ended', end_reason = 'hangup', ended_at = {}, sfu_open = 0
         WHERE id = '{id}'",
        org_core::now_ms()
    );
    let org = s.org.clone();
    s.sfu.meanwhile(move || org.sql(&end));
    let reply = s.act(&s.alice, &id, "join", json!({})).await;
    reply.refused(409, "call_over");
    s.until("nobody finds an open door", |s| s.sfu.rooms().is_empty())
        .await;
}

#[tokio::test]
async fn a_call_of_both_at_once_is_one_call() {
    let s = Scene::new().await;
    for round in 0..50 {
        let (a, b) = (format!("a{round}"), format!("b{round}"));
        let (one, other) =
            tokio::join!(s.call(&s.alice, "audio", &a), s.call(&s.bob, "audio", &b),);
        let mut got = [one.status, other.status];
        got.sort_unstable();
        assert_eq!(got, [200, 201], "{} {}", one.json(), other.json());
        let (first, second) = if one.status == 201 {
            (one.json(), other.json())
        } else {
            (other.json(), one.json())
        };
        assert_eq!(first["call"]["call_id"], second["call"]["call_id"]);
        assert_eq!(
            (&first["crossed"], &second["crossed"]),
            (&json!(false), &json!(true))
        );
        assert_eq!(second["call"]["state"], "connecting");
        for answer in [&first, &second] {
            assert!(answer["join"]["token"].is_string());
        }
        let id = text(&first["call"]["call_id"]);
        s.there(&id, &[&s.alice, &s.bob]).await;
        assert_eq!(s.state(&id).await, "active");
        s.act(&s.alice, &id, "end", json!({})).await.is(200);
        // What was made ready for the other call is not left behind.
        s.until("no room is left", |s| s.sfu.rooms().is_empty())
            .await;
        s.pass(60_000);
    }
    assert_eq!(s.org.look("SELECT count(*) FROM calls"), 50);
}

#[tokio::test]
async fn whoever_is_in_a_call_is_in_no_other() {
    let s = Scene::new().await;
    let dave = s.org.join(&s.carol, "dave", json!({})).await;
    let with_dave = open(&s.org, &dave, &s.bob).await;
    let with_dave = format!("/v1/rooms/{with_dave}/calls");
    let body = |nonce: &str| json!({"media":"audio","client_nonce":nonce});
    // To be rung is not yet to be in a call, so two may ring at once.
    let first = s.rings().await;
    let second = s.org.post(&with_dave, &dave, body("d1")).await.is(201);
    let second = text(&second["call"]["call_id"]);
    s.act(&s.bob, &first, "answer", json!({})).await.is(200);
    let reply = s.act(&s.desktop, &second, "answer", json!({})).await;
    reply.refused(409, "already_in_call");
    s.act(&dave, &second, "cancel", json!({})).await.is(200);

    let busy = s.org.post(&with_dave, &dave, body("d2")).await;
    busy.refused(409, "busy");
    // Whom he talks to is not for dave to know.
    let said = String::from_utf8_lossy(&busy.body).to_string();
    for word in [
        "alice",
        s.alice.id.as_str(),
        s.room.as_str(),
        first.as_str(),
    ] {
        assert!(!said.contains(word), "{said}");
    }
    let reply = s.org.post(&with_dave, &s.desktop, body("b1")).await;
    reply.refused(409, "already_in_call");
    s.call(&s.alice, "audio", "more")
        .await
        .refused(409, "already_in_call");
    s.act(&s.bob, &first, "end", json!({})).await.is(200);
    s.org.post(&with_dave, &dave, body("d3")).await.is(201);
}

#[tokio::test]
async fn to_call_again_at_once_is_fine_until_only_a_program_is_so_quick() {
    let s = Scene::new().await;
    for _ in 0..30 {
        let id = s.rings().await;
        s.act(&s.alice, &id, "cancel", json!({})).await.is(200);
    }
    let refused = s.call(&s.alice, "audio", "one-more").await;
    refused.refused(429, "too_many_calls");
    assert_eq!(refused.header("retry-after"), "60");
    // It is about whom she calls, and so she may call another, and bob may call her.
    let dave = s.org.join(&s.carol, "dave", json!({})).await;
    let other = open(&s.org, &s.alice, &dave).await;
    let body = json!({"media":"audio","client_nonce":"d"});
    let path = format!("/v1/rooms/{other}/calls");
    let made = s.org.post(&path, &s.alice, body).await.is(201);
    let id = text(&made["call"]["call_id"]);
    s.act(&s.alice, &id, "cancel", json!({})).await.is(200);
    let made = s.call(&s.bob, "audio", "back").await.is(201);
    let id = text(&made["call"]["call_id"]);
    s.act(&s.bob, &id, "cancel", json!({})).await.is(200);
    s.pass(60_000);
    s.rings().await;
}

#[tokio::test]
async fn a_call_is_between_the_two_of_a_direct_message() {
    let s = Scene::new().await;
    let group = json!({"name":"team","kind":"group","member_user_ids":[s.alice.id, s.bob.id]});
    let group = s.org.post("/v1/rooms", &s.carol, group).await.json();
    let group = text(&group["room_id"]);
    let body = json!({"media":"audio","client_nonce":"n"});
    let path = format!("/v1/rooms/{group}/calls");
    let reply = s.org.post(&path, &s.alice, body.clone()).await;
    reply.refused(400, "dm_required");
    let path = "/v1/rooms/room_unknown/calls";
    s.org
        .post(path, &s.alice, body.clone())
        .await
        .refused(404, "room_not_found");
    s.call(&s.carol, "audio", "n")
        .await
        .refused(403, "room_forbidden");
    s.call(&s.alice, "hologram", "n")
        .await
        .refused(400, "invalid_media");
    for nonce in ["", " ", &"n".repeat(129)] {
        s.call(&s.alice, "audio", nonce)
            .await
            .refused(400, "invalid_client_nonce");
    }
    s.org.offboard(&s.carol, &s.bob).await;
    s.call(&s.alice, "audio", "n")
        .await
        .refused(409, "peer_inactive");
    assert!(s.sfu.rooms().is_empty());
    assert_eq!(s.org.look("SELECT count(*) FROM calls"), 0);
}

#[tokio::test]
async fn without_a_media_server_nobody_is_rung() {
    let s = Scene::new().await;
    s.sfu.fail(true);
    s.call(&s.alice, "audio", "n")
        .await
        .refused(503, "calls_unavailable");
    assert_eq!(s.org.look("SELECT count(*) FROM calls"), 0);
    s.sfu.fail(false);
    let id = s.rings().await;
    // It goes away before bob answers. He has the call all the same, and asks again for his way in.
    s.sfu.fail(true);
    s.act(&s.bob, &id, "answer", json!({}))
        .await
        .refused(503, "calls_unavailable");
    assert_eq!(s.state(&id).await, "connecting");
    s.sfu.restart();
    s.sfu.fail(false);
    s.act(&s.bob, &id, "answer", json!({})).await.is(200);
    assert!(s.sfu.room(&id).is_some());

    let mut state = s.org.state.clone();
    state.calls = None;
    let without = Org::over(state);
    let path = s.calls();
    let body = json!({"media":"audio","client_nonce":"n"});
    let reply = without.post(&path, &s.alice, body).await;
    reply.refused(503, "calls_unavailable");
    // No app offers any, and nobody is taken for the recorder.
    let card = without.get("/v1/peers/self/card", &Person::nobody()).await;
    let can = card["capabilities"].as_array().unwrap();
    let says = |what: &str| can.contains(&json!(what));
    assert!(
        says("direct_messages") && !says("calls") && !says("call_transcripts"),
        "{can:?}"
    );
    let scribe = Person {
        token: sfu::SCRIBE.to_string(),
        ..Person::nobody()
    };
    let reply = without.post("/v1/scribe/jobs", &scribe, json!({})).await;
    reply.refused(401, "invalid_token");
    // What there was stays readable.
    let calls = without.get(&path, &s.alice).await;
    assert_eq!(calls["calls"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn whoever_leaves_the_organization_leaves_the_call() {
    let s = Scene::new().await;
    let id = s.talks().await;
    s.org.offboard(&s.carol, &s.bob).await;
    org_calls::watch(&s.org.state).await;
    let ended = s.now(&id).await;
    assert_eq!(ended["state"], "ended");
    assert_eq!(ended["end_reason"], "person_removed");
    s.until("nobody is left in it", |s| s.sfu.rooms().is_empty())
        .await;
    s.act(&s.bob, &id, "join", json!({})).await.is(401);
}

#[tokio::test]
async fn a_device_that_is_signed_out_leaves_the_call() {
    let s = Scene::new().await;
    // Of the others of the same person nothing hangs on it.
    let id = s.talks().await;
    let path = format!("/v1/devices/{}", s.desktop.device);
    let gone = s.org.ask("DELETE", &path, &s.bob).json(json!({})).await;
    assert!(gone.status < 300, "{}", gone.json());
    org_calls::watch(&s.org.state).await;
    assert_eq!(s.state(&id).await, "active");
    let path = format!("/v1/devices/{}", s.alice.device);
    let phone = s.org.second(&s.carol, &s.alice, "alice").await;
    let gone = s.org.ask("DELETE", &path, &phone).json(json!({})).await;
    assert!(gone.status < 300, "{}", gone.json());
    org_calls::watch(&s.org.state).await;
    let ended = s.org.get(&format!("/v1/calls/{id}"), &s.bob).await;
    assert_eq!(ended["call"]["end_reason"], "person_removed");
}

#[tokio::test]
async fn a_device_whose_way_in_somebody_else_used_ends_the_call() {
    let s = Scene::new().await;
    let id = s.talks().await;
    let said = json!({"reason":"replaced"});
    // Another device of hers cannot say that of this one.
    let other = s.org.second(&s.carol, &s.alice, "alice").await;
    let reply = s.act(&other, &id, "end", said.clone()).await;
    reply.refused(409, "answered_elsewhere");
    let ended = s.act(&s.alice, &id, "end", said).await.is(200);
    assert_eq!(ended["call"]["state"], "ended");
    assert_eq!(ended["call"]["end_reason"], "security");
    s.until("everybody is out", |s| s.sfu.rooms().is_empty())
        .await;
    let log = s.audited().await;
    let noted = log.iter().find(|entry| entry["action"] == "call.security");
    assert_eq!(noted.expect("an entry")["resource"], format!("call:{id}"));
    let reply = s.act(&s.alice, &id, "end", json!({"reason":"bored"})).await;
    reply.refused(400, "invalid_reason");
}

#[tokio::test]
async fn whoever_wants_no_ring_is_told_of_it_only_afterwards() {
    let s = Scene::new().await;
    let path = format!("/v1/rooms/{}/settings", s.room);
    let silent = json!({"calls":"silent"});
    s.org.ask("PATCH", &path, &s.bob).json(silent).await.is(200);
    let id = s.rings().await;
    let path = format!("/v1/calls/{id}");
    assert_eq!(s.org.get(&path, &s.bob).await["call"]["ring"], false);
    // alice sees nothing of what he chose.
    assert_eq!(s.state(&id).await, "ringing");
    s.later(RING).await;
    assert_eq!(s.state(&id).await, "missed");
    // It is his own wish, and so her calls still ring at his when he calls her.
    let made = s.call(&s.bob, "audio", "b").await.is(201);
    let path = format!("/v1/calls/{}", text(&made["call"]["call_id"]));
    assert_eq!(s.org.get(&path, &s.alice).await["call"]["ring"], true);
}

#[tokio::test]
async fn the_calls_of_a_room_are_listed_from_the_latest_on() {
    let s = Scene::new().await;
    let mut ids = Vec::new();
    for _ in 0..5 {
        let id = s.rings().await;
        s.act(&s.bob, &id, "decline", json!({})).await.is(200);
        s.pass(20_000);
        ids.insert(0, id);
    }
    let page = |answer: &Value| -> Vec<String> {
        let calls = answer["calls"].as_array().unwrap().iter();
        calls.map(|call| text(&call["call_id"])).collect()
    };
    let all = s.org.get(&s.calls(), &s.bob).await;
    assert_eq!(page(&all), ids);
    assert_eq!(all["next_before"], Value::Null);
    let first = s.org.get(&format!("{}?limit=2", s.calls()), &s.bob).await;
    assert_eq!(page(&first), ids[..2]);
    let next = format!("{}?limit=3&before={}", s.calls(), first["next_before"]);
    let rest = s.org.get(&next, &s.bob).await;
    assert_eq!(page(&rest), ids[2..]);
    assert_eq!(rest["next_before"], Value::Null);
}
