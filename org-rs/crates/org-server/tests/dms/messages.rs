use super::*;
use org_core::{canonical_json_bytes, OrgSigningKey};

#[tokio::test]
async fn a_message_that_is_sent_again_is_the_same_one() {
    let two = Two::new().await;
    let Two { alice, bob, .. } = &two;
    let mut told = two.org.listen(&two.path("/events"), bob, "").await;
    let message = json!({"body":"once","client_message_id":"key-1"});
    let first = two.post(alice, message.clone()).await.is(201);
    // Whatever it says the second time, it was said already.
    let again = json!({"body":"twice","client_message_id":"key-1"});
    for message in [message.clone(), again] {
        assert_eq!(two.post(alice, message).await.is(200), first);
    }
    // The key is the sender's own, in this room.
    let theirs = two.post(bob, message.clone()).await.is(201);
    assert_ne!(theirs["seq"], first["seq"]);
    let host = two.org.host(alice).await;
    two.seat(alice, &host, "agent-alice", "all").await;
    let mut by_agent = message.clone();
    by_agent["from_agent"] = json!("agent-alice");
    let agents = two.post(&host, by_agent.clone()).await.is(201);
    assert_ne!(agents["seq"], first["seq"]);
    assert_eq!(two.post(&host, by_agent).await.is(200), agents);
    let carols = open(&two.org, alice, &two.carol).await.is(201);
    let elsewhere = format!("/v1/rooms/{}/messages", text(&carols["room_id"]));
    two.org.post(&elsewhere, alice, message).await.is(201);

    assert_eq!(two.history(bob, "").await, ["once", "once", "once"]);
    for message in [&first, &theirs, &agents] {
        assert_eq!(told.next("message").await.data, *message);
    }
    for key in ["", &"x".repeat(65)] {
        let message = json!({"body":"x","client_message_id":key});
        let refused = two.post(alice, message).await;
        refused.refused(400, "invalid_client_message_id");
    }
}

#[tokio::test]
async fn the_organization_vouches_for_what_was_said() {
    let two = Two::new().await;
    let message = json!({"body":"signed","client_message_id":"key-1"});
    let mut message = two.post(&two.alice, message).await.is(201);
    // What the sender calls it is not part of it, so that a Host from before reads it too.
    assert!(message.get("client_message_id").is_none(), "{message}");
    let signature = text(
        &message
            .as_object_mut()
            .unwrap()
            .remove("org_signature")
            .unwrap(),
    );
    let key = two.org.state.signing_key.public_key_b64();
    let bytes = canonical_json_bytes(&message);
    assert!(OrgSigningKey::verify_b64(&key, &bytes, &signature));
}

#[tokio::test]
async fn the_history_is_read_from_either_end() {
    let two = Two::new().await;
    for n in 1..=7 {
        let who = if n % 2 == 0 { &two.alice } else { &two.bob };
        two.say(who, &n.to_string()).await;
    }
    for (query, expected, more) in [
        ("?tail=1&limit=3", "567", true),
        ("?before_seq=5&limit=3", "234", true),
        ("?before_seq=2&limit=3", "1", false),
        ("?after_seq=2&limit=3", "345", true),
        ("?after_seq=4&limit=3", "567", false),
        ("?limit=3", "123", true),
        ("?tail=1", "1234567", false),
        ("?tail=0", "1234567", false),
        ("?after_seq=7", "", false),
        ("?before_seq=1", "", false),
    ] {
        let path = two.path(&format!("/history{query}"));
        let page = two.org.get(&path, &two.alice).await;
        let bodies = page["messages"].as_array().unwrap().iter();
        let bodies: String = bodies.map(|message| text(&message["body"])).collect();
        assert_eq!(
            (bodies.as_str(), &page["has_more"]),
            (expected, &json!(more)),
            "{query}"
        );
    }
    for query in [
        "?tail=1&before_seq=3",
        "?after_seq=1&before_seq=3",
        "?tail=1&after_seq=1",
    ] {
        let page = two.path(&format!("/history{query}"));
        let page = two.org.read(&page, &two.alice).await;
        page.refused(400, "invalid_paging");
    }
}

/// Each of these is as long as a Host lets its agents write. It reads no more than 16 MiB of an
/// answer, and has to hear of what was said after them.
#[tokio::test]
async fn long_messages_come_in_pages_that_a_host_can_read() {
    let two = Two::new().await;
    let long = "marigold ".repeat(1_500_000 / 9);
    for n in 1..=12 {
        two.say(&two.bob, &format!("{n:02} {long}")).await;
    }
    let host = two.org.host(&two.alice).await;
    two.seat(&two.alice, &host, "agent-alice", "all").await;

    let history = two.path("/history");
    let search = "/v1/dms/search?q=marigold&limit=200".to_string();
    // Forward, backward, and only what was looked for.
    let forward = (&host, format!("{history}?limit=500"), "after_seq", false);
    let backward = (&host, format!("{history}?limit=500"), "before_seq", true);
    let found = (&two.alice, search, "before", true);
    for (who, path, part, from_the_end) in [forward, backward, found] {
        let mut read: Vec<String> = Vec::new();
        let mut place = match part {
            "before_seq" => "&tail=1".to_string(),
            _ => String::new(),
        };
        for turn in 0.. {
            assert!(turn < 12, "{part}: it has no end");
            let reply = two.org.read(&format!("{path}{place}"), who).await;
            let page = reply.is(200);
            assert!(reply.body.len() <= 16 * 1024 * 1024, "{part}: too large");
            let messages = page["messages"].as_array().unwrap();
            let mut bodies: Vec<_> = messages.iter().map(|one| text(&one["body"])).collect();
            // The history has the oldest first, whichever way it is read.
            if part == "before_seq" {
                bodies.reverse();
            }
            read.extend(bodies.iter().map(|body| body[..2].to_string()));
            let more = page["has_more"] == true || page["next_before"].is_i64();
            if !more {
                break;
            }
            let end = match part {
                "before_seq" => messages.first(),
                _ => messages.last(),
            };
            place = format!("&{part}={}", end.expect("a message")["seq"]);
        }
        let mut expected: Vec<_> = (1..=12).map(|n| format!("{n:02}")).collect();
        if from_the_end {
            expected.reverse();
        }
        assert_eq!(read, expected, "{part}");
    }
}

#[tokio::test]
async fn nobody_speaks_as_somebody_else() {
    let two = Two::new().await;
    let Two { org, alice, .. } = &two;
    let host = org.host(alice).await;
    two.seat(alice, &host, "agent-alice", "new").await;
    let as_agent = json!({"body":"x","from_agent":"agent-alice"});
    two.post(alice, as_agent.clone())
        .await
        .refused(400, "agent_not_allowed");
    // Its owner's words, those of another agent, and those of one that only asked.
    let asked = json!({"agent_name":"agent-alice-2"});
    org.post(&two.path("/agents/request"), &host, asked)
        .await
        .is(201);
    for message in [
        json!({"body":"x"}),
        json!({"body":"x","from_agent":""}),
        json!({"body":"x","from_agent":"agent-bob"}),
        json!({"body":"x","from_agent":"agent-alice-2"}),
    ] {
        two.post(&host, message)
            .await
            .refused(403, "agent_seat_required");
    }
    let said = two.post(&host, as_agent).await.is(201);
    assert_eq!(
        (&said["from_user_id"], &said["from_agent"]),
        (&json!(alice.id), &json!("agent-alice"))
    );
    assert_eq!(org.look("SELECT count(*) FROM room_messages"), 1);
}

#[tokio::test]
async fn a_stop_halts_the_agents_and_not_the_people() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    let host = org.host(alice).await;
    two.seat(alice, &host, "agent-alice", "new").await;
    let agent = |hops: i64| json!({"body":"x","from_agent":"agent-alice","hop_count":hops});
    two.post(&host, agent(20)).await.is(201);
    two.post(&host, agent(21))
        .await
        .refused(409, "hop_limit_exceeded");
    let mut told = org
        .listen(&two.path("/events?knows=room-resumed"), bob, "")
        .await;
    let mut older = org.listen(&two.path("/events"), bob, "").await;
    let is_news = |event: Value, stopped: bool, by: &Person| {
        let news = json!({"room_id":two.room,"stopped":stopped,"stopped_by":by.id,
            "ts_ms":event["ts_ms"]});
        assert_eq!(event, news);
    };
    // Whoever is in it can stop it, the agent too.
    org.post(&two.path("/stop"), &host, json!({})).await.is(200);
    for events in [&mut told, &mut older] {
        is_news(events.next("room-stopped").await.data, true, alice);
    }
    assert_eq!(two.listed(bob).await["stopped"], true);
    two.post(&host, agent(0)).await.refused(409, "room_stopped");
    two.say(alice, "we go on").await;
    // It does not let itself go on.
    let resumed = org.post(&two.path("/resume"), &host, json!({})).await;
    resumed.refused(403, "person_required");
    org.post(&two.path("/resume"), bob, json!({})).await.is(200);
    for events in [&mut told, &mut older] {
        assert_eq!(events.next("message").await.data["body"], "we go on");
    }
    is_news(told.next("room-resumed").await.data, false, bob);
    two.post(&host, agent(0)).await.is(201);
    // An app from before there was a word for it is not told that they may go on.
    for events in [&mut told, &mut older] {
        assert_eq!(events.next("message").await.data["body"], "x");
    }
}

async fn allow_hops(org: &Org, room: &str, who: &Person, hops: i64) -> Reply {
    let ask = org.ask("PATCH", &format!("/v1/rooms/{room}"), who);
    ask.json(json!({ "max_hops": hops })).await
}

#[tokio::test]
async fn either_of_the_two_says_how_long_agents_go_on_and_both_see_who_did() {
    let two = Two::new().await;
    let Two {
        org,
        carol,
        alice,
        bob,
        room,
    } = &two;
    two.say(alice, "hello").await;
    let host = org.host(alice).await;
    two.seat(alice, &host, "agent-alice", "new").await;
    let agent = |hops: i64| json!({"body":"x","from_agent":"agent-alice","hop_count":hops});
    let mut told = org.listen(EVENTS, alice, "").await;
    let changed = allow_hops(org, room, bob, 1).await.is(200);
    assert_eq!(changed["max_hops"], 1);
    assert_eq!(told.next("dm_updated").await.data["change"], "max_hops");
    two.post(&host, agent(1)).await.is(201);
    let refused = two.post(&host, agent(2)).await;
    refused.refused(409, "hop_limit_exceeded");
    // What is so already needs no line.
    allow_hops(org, room, alice, 1).await.is(200);
    // An agent in her app does it only where she leaves to it what she decides herself.
    let by_agent = async || {
        let ask = org.ask("PATCH", &two.path(""), alice);
        let ask = ask.header("pod-by-agent", "agent-alice-2");
        ask.json(json!({"max_hops":30})).await
    };
    by_agent().await.refused(403, "agents_may_not");
    let leaves = json!({"agents_may":{"decide":"always"}});
    let decided = org.ask("PATCH", "/v1/me/settings", alice).json(leaves);
    decided.await.is(200);
    by_agent().await.is(200);
    two.post(&host, agent(30)).await.is(201);
    for who in [alice, bob] {
        let listed = two.listed(who).await;
        assert_eq!(listed["max_hops"], 30);
        let lines = listed["notices"].as_array().unwrap().iter();
        let lines: Vec<_> = lines
            .map(|line| {
                json!([
                    line["type"],
                    line["user_id"],
                    line["by_agent"],
                    line["max_hops"]
                ])
            })
            .collect();
        let by_bob = json!(["max_hops", bob.id, null, 1]);
        let for_alice = json!(["max_hops", alice.id, "agent-alice-2", 30]);
        assert_eq!(lines, [by_bob, for_alice]);
    }
    let wrong = allow_hops(org, room, alice, -1).await;
    wrong.refused(400, "invalid_max_hops");
    let itself = allow_hops(org, room, &host, 100).await;
    itself.refused(403, "person_required");
    let stranger = allow_hops(org, room, carol, 100).await;
    stranger.refused(403, "room_forbidden");
}

/// It has no list of its own in which the line could be, as a direct message has.
#[tokio::test]
async fn everybody_in_a_room_of_several_sees_who_said_how_long_agents_go_on() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let made = json!({"name":"Release","member_user_ids":[alice.id],"max_hops":2});
    let made = org.post("/v1/rooms", &carol, made).await.is(201);
    assert_eq!(made["notices"], json!([]));
    let mut told = org.listen(EVENTS, &carol, "").await;
    let room = text(&made["room_id"]);
    let changed = allow_hops(&org, &room, &alice, 0).await.is(200);
    assert_eq!(told.next("room_notice").await.data["notice"], "max_hops");
    let listed = &org.get("/v1/rooms", &carol).await["rooms"][0];
    assert_eq!(listed, &changed);
    let line = json!({"type":"max_hops","user_id":alice.id,"by_agent":null,"max_hops":0,
        "ts_ms":listed["notices"][0]["ts_ms"]});
    assert_eq!(listed["notices"], json!([line]));
    let answer = json!({"body":"x","from_agent":"agent-alice","hop_count":1});
    let path = format!("/v1/rooms/{room}/messages");
    let refused = org.post(&path, &alice, answer).await;
    refused.refused(409, "hop_limit_exceeded");
}

#[tokio::test]
async fn a_stream_goes_on_where_it_was_left() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    let events = two.path("/events");
    let seen = two.say(alice, "seen").await;
    let missed = two.say(bob, "missed").await;
    let mut stream = org.listen(&events, alice, &seen["seq"].to_string()).await;
    assert_eq!(stream.next("message").await.data, missed);
    let live = two.say(bob, "live").await;
    assert_eq!(stream.next("message").await.data, live);
}
