use super::*;

/// The Host of alice asks for its agent, and may say what that one wants to read.
pub(super) async fn ask(two: &Two, host: &Person, wish: Value) -> Reply {
    let mut agent = json!({"agent_name":"agent-alice"});
    merge(&mut agent, wish);
    two.org
        .post(&two.path("/agents/request"), host, agent)
        .await
}

pub(super) async fn answer(two: &Two, who: &Person, seat: &Value, answer: Value) -> Reply {
    let path = two.path(&format!("/agents/{}/answer", text(&seat["seat_id"])));
    two.org.post(&path, who, answer).await
}

pub(super) async fn remove(two: &Two, who: &Person, seat: &Value) -> Reply {
    let path = two.path(&format!("/agents/{}", text(&seat["seat_id"])));
    two.org.ask("DELETE", &path, who).send("").await
}

pub(super) async fn agents(two: &Two, who: &Person) -> Vec<Value> {
    let agents = two.org.get(&two.path("/agents"), who).await;
    let agents = agents["agents"].as_array().unwrap().iter();
    agents
        .map(|seat| json!([seat["agent_name"], seat["state"]]))
        .collect()
}

#[tokio::test]
async fn an_agent_asks_and_its_owner_answers_in_an_app() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    let host = org.host(alice).await;
    two.say(bob, "before").await;
    let mut hers = org.listen(EVENTS, alice, "").await;
    let mut his = org.listen(EVENTS, bob, "").await;
    let asked = ask(&two, &host, json!({})).await.is(201);
    assert_eq!(
        (&asked["state"], &asked["owner_display_name"]),
        (&json!("requested"), &json!("alice"))
    );
    // Asking once more is the same question.
    let again = ask(&two, &host, json!({})).await.is(201);
    assert_eq!(again, asked);
    assert_eq!(hers.next("dm_updated").await.data["change"], "agents");
    let history = org.read(&two.path("/history"), &host).await;
    history.refused(403, "room_forbidden");
    // The question is alice's. bob does not see it, and cannot answer it either way.
    assert_eq!(
        agents(&two, alice).await,
        [json!(["agent-alice", "requested"])]
    );
    assert_eq!(agents(&two, bob).await, Vec::<Value>::new());
    let yes = json!({"answer":"yes","history":"new"});
    answer(&two, bob, &asked, yes.clone())
        .await
        .refused(404, "seat_not_found");
    remove(&two, bob, &asked)
        .await
        .refused(404, "seat_not_found");
    answer(&two, &host, &asked, yes.clone())
        .await
        .refused(403, "room_forbidden");
    answer(&two, alice, &asked, json!({"answer":"maybe"}))
        .await
        .refused(400, "invalid_answer");

    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let meanwhile = two.say(bob, "while it asked").await;
    let sits = answer(&two, alice, &asked, yes.clone()).await.is(200);
    assert_eq!(
        (&sits["state"], &sits["from_seq"]),
        (&json!("active"), &json!(2))
    );
    // It reads from when it was let in, and not from when it asked.
    assert!(sits["from_ms"].as_i64().unwrap() >= meanwhile["ts_ms"].as_i64().unwrap());
    answer(&two, alice, &asked, yes)
        .await
        .refused(409, "seat_answered");
    assert_eq!(his.next("room_notice").await.data["notice"], "message");
    assert_eq!(his.next("dm_updated").await.data["change"], "agents");
    assert_eq!(agents(&two, bob).await, [json!(["agent-alice", "active"])]);
    // Once it sits there, there is nothing to ask for.
    assert_eq!(ask(&two, &host, json!({})).await.is(200), sits);

    let new = two.say(bob, "after").await;
    assert_eq!(two.history(&host, "").await, ["after"]);
    let mut events = org.listen(&two.path("/events"), &host, "0").await;
    assert_eq!(events.next("message").await.data, new);
}

#[tokio::test]
async fn a_no_is_told_to_nobody_else_and_the_agent_may_ask_again() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    let host = org.host(alice).await;
    let mut his = org.listen(EVENTS, bob, "").await;
    let asked = ask(&two, &host, json!({})).await.is(201);
    let declined = answer(&two, alice, &asked, json!({"answer":"no"}))
        .await
        .is(200);
    assert_eq!(declined["state"], "declined");
    assert_eq!(agents(&two, alice).await, Vec::<Value>::new());
    let said = two.say(alice, "hello").await;
    assert_eq!(his.next("room_notice").await.data["seq"], said["seq"]);
    let again = ask(&two, &host, json!({})).await.is(201);
    assert_ne!(again["seat_id"], asked["seat_id"]);
    // alice lets it in without looking for the question first. That is an answer to it.
    let sits = two.seat(alice, &host, "agent-alice", "new").await;
    assert_eq!(sits["seat_id"], again["seat_id"]);
    let path = two.path("/agents");
    let seat = json!({"host_id":host.device,"agent_name":"agent-alice","history":"all"});
    let same = org.post(&path, alice, seat).await.is(200);
    assert_eq!(same["history"], "new", "inviting it again opens no more");
}

#[tokio::test]
async fn an_agent_reads_the_whole_chat_unless_less_is_asked_for_or_allowed() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    two.say(bob, "old").await;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let named = |history: Option<&str>| match history {
        Some(history) => json!({ "history": history }),
        None => json!({}),
    };
    // What the agent asks for, what alice says to that, and what it is then. She may answer the
    // question, or let the agent in without looking for one.
    for (asks, says, then) in [
        (None, None, "all"),
        (Some("new"), None, "new"),
        (None, Some("new"), "new"),
        (Some("new"), Some("all"), "all"),
    ] {
        for invites in [false, true] {
            let host = org.host(alice).await;
            let asked = ask(&two, &host, named(asks)).await.is(201);
            // So that her app can have it chosen already.
            assert_eq!(asked["history"], asks.unwrap_or("all"));
            let mut yes = named(says);
            let sits = if invites {
                merge(
                    &mut yes,
                    json!({"host_id":host.device,"agent_name":"agent-alice"}),
                );
                org.post(&two.path("/agents"), alice, yes).await.is(201)
            } else {
                merge(&mut yes, json!({"answer":"yes"}));
                answer(&two, alice, &asked, yes).await.is(200)
            };
            let case = format!("asks {asks:?}, says {says:?}, invites {invites}");
            assert_eq!(sits["seat_id"], asked["seat_id"], "{case}");
            assert_eq!(sits["history"], then, "{case}");
            let reads: &[&str] = if then == "all" { &["old"] } else { &[] };
            assert_eq!(two.history(&host, "").await, reads, "{case}");
        }
    }
    // One that nobody asked for.
    let host = org.host(alice).await;
    let seat = json!({"host_id":host.device,"agent_name":"agent-alice"});
    let sits = org.post(&two.path("/agents"), alice, seat).await.is(201);
    assert_eq!(sits["history"], "all");
    assert_eq!(two.history(&host, "").await, ["old"]);
}

#[tokio::test]
async fn an_agent_may_think_again_about_what_it_wants_to_read_until_it_is_answered() {
    let two = Two::new().await;
    let Two { org, alice, .. } = &two;
    let host = org.host(alice).await;
    let mut hers = org.listen(EVENTS, alice, "").await;
    let asked = ask(&two, &host, json!({})).await.is(201);
    assert_eq!(hers.next("dm_updated").await.data["change"], "agents");
    let less = ask(&two, &host, json!({"history":"new"})).await.is(201);
    assert_eq!(
        (&less["seat_id"], &less["history"]),
        (&asked["seat_id"], &json!("new"))
    );
    // Her app shows the question with it, so it hears of that too.
    assert_eq!(hers.next("dm_updated").await.data["change"], "agents");
    // To ask again without a word about it takes nothing back.
    assert_eq!(ask(&two, &host, json!({})).await.is(201), less);
    let sits = answer(&two, alice, &less, json!({"answer":"yes"})).await;
    let sits = sits.is(200);
    assert_eq!(sits["history"], "new");
    // Once it sits there, that is for alice to say and no longer for the agent.
    let more = json!({"history":"all"});
    assert_eq!(ask(&two, &host, more).await.is(200), sits);
    ask(&two, &host, json!({"history":"some"}))
        .await
        .refused(400, "invalid_history");
}

#[tokio::test]
async fn only_an_agent_of_ones_own_live_host_is_let_in() {
    let two = Two::new().await;
    let Two {
        org,
        carol,
        alice,
        bob,
        ..
    } = &two;
    let host = org.host(alice).await;
    let theirs = org.host(bob).await;
    let runner = org.runner(carol, "runner", &[]).await;
    let invite = |host: &str, more: Value| {
        let mut seat = json!({"host_id":host,"agent_name":"agent-alice"});
        merge(&mut seat, more);
        let (org, path, alice) = (org.clone(), two.path("/agents"), alice.clone());
        async move { org.post(&path, &alice, seat).await }
    };
    for host in ["hst_unknown", &theirs.device, &runner.device] {
        invite(host, json!({})).await.refused(404, "host_not_found");
    }
    for (more, code) in [
        (json!({"agent_name":" "}), "invalid_agent_name"),
        (json!({"agent_name":"x".repeat(81)}), "invalid_agent_name"),
        (json!({"history":"some"}), "invalid_history"),
    ] {
        invite(&host.device, more).await.refused(400, code);
    }
    // One that belongs to a group is run by others too, and one that was taken away by nobody.
    let shared = org.host(alice).await;
    org.sql(&format!(
        "INSERT INTO managed_hosts (id, org_id, group_slug, host_name, host_url, created_at_ms,
                                    updated_at_ms)
         VALUES ('{}', 'x', 'team', 'shared', 'http://127.0.0.1:0', 0, 0)",
        shared.device
    ));
    let refused = invite(&shared.device, json!({})).await;
    refused.refused(404, "host_not_found");
    invite(&host.device, json!({})).await.is(201);
    assert_eq!(agents(&two, bob).await.len(), 1);
    org.sql(&format!(
        "UPDATE tokens SET revoked = 1 WHERE host_id = '{}'",
        host.device
    ));
    invite(&host.device, json!({"agent_name":"agent-alice-2"}))
        .await
        .refused(404, "host_not_found");
    // What cannot read any more is not shown as if it did.
    assert_eq!(agents(&two, bob).await, Vec::<Value>::new());
}

/// With the token of a Host somebody reads what its agents were let into.
#[tokio::test]
async fn only_an_approved_app_is_given_the_token_of_a_managed_host() {
    let two = Two::new().await;
    let Two {
        org, carol, alice, ..
    } = &two;
    let managed = two.managed(alice).await;
    two.seat(alice, &managed, "agent-alice", "all").await;
    let waiting = org.again(carol, "alice", "alice tablet", "app").await;
    let old = org.again(carol, "alice", "alice laptop", "").await;
    let asked = json!({"host_id":managed.device,"rotate":true});
    for (who, code) in [
        (&waiting, "device_not_approved"),
        (&old, "app_update_required"),
        (&managed, "person_required"),
    ] {
        let refused = org.post(CREDENTIAL, who, asked.clone()).await;
        refused.refused(403, code);
    }
    // Nor is an agent that uses her app, unless she wants it.
    let agent = org.ask("POST", CREDENTIAL, alice);
    let agent = agent.header("pod-by-agent", "agent-alice");
    let agent = agent.header("pod-turn", "other").json(asked).await;
    agent.refused(403, "agents_may_not");
    // The one that it has is still good.
    org.get(&two.path("/history"), &managed).await;
}

#[tokio::test]
async fn an_agent_sees_what_came_after_it_unless_it_is_shown_all() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    let (new, all) = (org.host(alice).await, org.host(alice).await);
    let old = two.say(bob, "old").await;
    let scope = format!("room:{}", two.room);
    let publish = |title: &str| json!({"title":title,"content":title,"scope":scope});
    let artifact = org.post("/v1/artifacts", bob, publish("old")).await.is(201);
    let artifact = format!("/v1/artifacts/{}", text(&artifact["id"]));
    let upload = format!("/v1/media?room_id={}", two.room);
    let file = org.ask("POST", &upload, bob).send("old").await.is(201);
    let file = format!("/v1/media/{}", text(&file["media_id"]));
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    two.seat(alice, &new, "agent-alice", "new").await;
    two.seat(alice, &all, "agent-alice", "all").await;
    let fresh = org
        .post("/v1/artifacts", bob, publish("fresh"))
        .await
        .is(201);
    two.say(bob, "fresh").await;

    assert_eq!(two.history(&all, "").await, ["old", "fresh"]);
    for query in ["", "?tail=1", "?after_seq=0", "?before_seq=100"] {
        assert_eq!(two.history(&new, query).await, ["fresh"], "{query}");
    }
    for (path, code) in [(&artifact, "room_forbidden"), (&file, "media_forbidden")] {
        assert_eq!(org.read(path, &all).await.status, 200);
        org.read(path, &new).await.refused(403, code);
    }
    let list = |who: &Person| {
        let (org, path, who) = (
            org.clone(),
            format!("/v1/artifacts?scope={scope}"),
            who.clone(),
        );
        async move {
            let found = org.get(&path, &who).await;
            let found = found["artifacts"].as_array().unwrap().iter();
            found
                .map(|artifact| text(&artifact["title"]))
                .collect::<Vec<_>>()
        }
    };
    assert_eq!(list(&all).await, ["fresh", "old"]);
    assert_eq!(list(&new).await, ["fresh"]);
    // What it missed before it came is not told to it later either.
    let mut events = org.listen(EVENTS, &new, "0").await;
    let first = events.next("dm_updated").await;
    assert_eq!(first.data["change"], "agents");
    let mut seen = Vec::new();
    while seen.last() != Some(&fresh["id"]) {
        let event = events.event().await.unwrap();
        assert_ne!(event.data["seq"], old["seq"]);
        seen.push(event.data["artifact_id"].clone());
    }
    let listed = two.listed(&new).await;
    assert_eq!(listed["last_message"]["preview"], "fresh");
    for field in ["last_read_seq", "unread", "settings"] {
        assert_eq!(
            listed[field],
            Value::Null,
            "{field} is not for a Host to know"
        );
    }
}

#[tokio::test]
async fn a_host_with_two_agents_sees_what_the_first_of_them_sees() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    let host = org.host(alice).await;
    two.say(bob, "one").await;
    let first = two.seat(alice, &host, "agent-alice", "new").await;
    two.say(bob, "two").await;
    let second = two.seat(alice, &host, "agent-alice-2", "new").await;
    two.say(bob, "three").await;
    assert_eq!(two.history(&host, "").await, ["two", "three"]);
    // A stream that is open does not go on with more than is open to it now.
    let mut events = org.listen(&two.path("/events"), &host, "0").await;
    assert_eq!(events.next("message").await.data["body"], "two");
    remove(&two, bob, &first).await.is(200);
    assert_eq!(two.history(&host, "").await, ["three"]);
    assert_eq!(events.next("message").await.data["body"], "three");
    let gone = json!({"body":"x","from_agent":"agent-alice"});
    two.post(&host, gone)
        .await
        .refused(403, "agent_seat_required");
    remove(&two, alice, &second).await.is(200);
    events.ended().await;
    org.read(&two.path("/history"), &host)
        .await
        .refused(403, "room_forbidden");
}

#[tokio::test]
async fn either_of_the_two_or_the_host_itself_sends_an_agent_away() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    let host = org.host(alice).await;
    let other = org.host(alice).await;
    two.seat(alice, &other, "agent-alice", "all").await;
    for who in [alice, bob, &host] {
        let seat = two.seat(alice, &host, "agent-alice", "all").await;
        // Another Host of the same owner has no say in it.
        remove(&two, &other, &seat)
            .await
            .refused(404, "seat_not_found");
        let gone = remove(&two, who, &seat).await.is(200);
        assert_eq!(
            (&gone["state"], &gone["removed_by"]),
            (&json!("removed"), &json!(who.id))
        );
        // After that nothing changes. Its Host learns that it is over, and not which of the two
        // ended it, or when.
        let mut over = gone.clone();
        merge(&mut over, json!({"removed_at":null,"removed_by":null}));
        for (who, told) in [(alice, &gone), (bob, &gone), (&host, &over)] {
            assert_eq!(remove(&two, who, &seat).await.is(200), *told);
        }
        org.read(&two.path("/history"), &host)
            .await
            .refused(403, "room_forbidden");
    }
    assert_eq!(agents(&two, bob).await.len(), 1);
}

/// Whoever reads the conversation later sees who was in it, from when until when.
#[tokio::test]
async fn an_agent_that_has_left_is_a_line_in_the_conversation() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    two.say(bob, "the first line").await;
    let host = org.host(alice).await;
    let invited = two.seat(alice, &host, "agent-alice", "all").await;
    let asks = async |name: &str| {
        let wish = json!({"agent_name":name,"history":"new"});
        ask(&two, &host, wish).await.is(201)
    };
    let (asked, never) = (asks("agent-two").await, asks("agent-three").await);
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let yes = json!({"answer":"yes"});
    let answered = answer(&two, alice, &asked, yes).await.is(200);
    assert!(answered["joined_at"].as_i64() > asked["created_at"].as_i64());
    assert_eq!(asked["joined_at"], Value::Null);

    // It was in the conversation at no time, and only alice knows that it asked.
    remove(&two, &host, &never).await.is(200);
    let mut lines = Vec::new();
    for (who, seat) in [(bob, &invited), (alice, &answered)] {
        let gone = remove(&two, who, seat).await.is(200);
        let line = json!({"type":"agent_left","user_id":alice.id,"seat_id":seat["seat_id"],
            "agent_name":seat["agent_name"],"history":seat["history"],
            "joined_at_ms":seat["joined_at"],"ts_ms":gone["removed_at"]});
        lines.push(line);
        for who in [alice, bob] {
            assert_eq!(two.listed(who).await["notices"], json!(lines));
        }
    }
    // Whoever leaves the organization takes their agents along.
    two.seat(alice, &host, "agent-alice", "all").await;
    org.sql(&format!(
        "UPDATE users SET active = 0 WHERE id = '{}'",
        alice.id
    ));
    let listed = two.listed(bob).await;
    let names = listed["notices"].as_array().unwrap().iter();
    let names: Vec<_> = names.map(|line| text(&line["agent_name"])).collect();
    assert_eq!(names, ["agent-alice", "agent-two", "agent-alice"]);
}

/// Otherwise the owner would go on being asked by an agent that does not want to come any more.
#[tokio::test]
async fn a_host_takes_back_what_its_agent_asked_for() {
    let two = Two::new().await;
    let Two { org, alice, .. } = &two;
    let (host, other) = (org.host(alice).await, org.host(alice).await);
    let asked = ask(&two, &host, json!({})).await.is(201);
    // Another Host of hers has no say in it, and nothing in the room either.
    let refused = remove(&two, &other, &asked).await;
    refused.refused(403, "room_forbidden");
    let mut hers = org.listen(EVENTS, alice, "").await;
    let gone = remove(&two, &host, &asked).await.is(200);
    assert_eq!(
        (&gone["state"], &gone["removed_by"]),
        (&json!("removed"), &json!(alice.id))
    );
    assert_eq!(hers.next("dm_updated").await.data["change"], "agents");
    assert_eq!(agents(&two, alice).await, Vec::<Value>::new());
    let late = answer(&two, alice, &asked, json!({"answer":"yes"})).await;
    late.refused(409, "seat_answered");
    let history = org.read(&two.path("/history"), &host).await;
    history.refused(403, "room_forbidden");
    // It may ask again.
    ask(&two, &host, json!({})).await.is(201);
}

pub(super) async fn state(two: &Two, who: &Person, seat: &Value) -> Reply {
    let path = two.path(&format!("/agents/{}", text(&seat["seat_id"])));
    two.org.read(&path, who).await
}

/// Nothing lets it into the conversation, so otherwise it would go on waiting.
#[tokio::test]
async fn a_host_hears_what_became_of_its_request_and_nobody_else_does() {
    let two = Two::new().await;
    let Two {
        org,
        carol,
        alice,
        bob,
        ..
    } = &two;
    two.say(bob, "hello").await;
    let (host, other) = (org.host(alice).await, org.host(alice).await);
    let his = org.host(bob).await;
    let runner = org.runner(carol, "runner", &[]).await;
    let mut heard = org.listen(EVENTS, &host, "").await;
    let mut streams = Vec::new();
    for who in [&other, bob, &his, carol] {
        streams.push(org.listen(EVENTS, who, "").await);
    }
    let mut hers = org.listen(EVENTS, alice, "").await;
    for (word, state_is) in [("no", "declined"), ("gone", "removed")] {
        let asked = ask(&two, &host, json!({})).await.is(201);
        match word {
            "no" => answer(&two, alice, &asked, json!({"answer":"no"})).await,
            _ => remove(&two, alice, &asked).await,
        }
        .is(200);
        let told = heard.next("dm_updated").await.data;
        let org_id = &told["org_id"];
        let only = json!({"org_id":org_id,"room_id":two.room,"change":"agents"});
        assert_eq!(told, only);
        let stands = json!({"seat_id":asked["seat_id"],"room_id":two.room,
            "agent_name":"agent-alice","state":state_is});
        assert_eq!(state(&two, &host, &asked).await.is(200), stands);
        let history = org.read(&two.path("/history"), &host).await;
        history.refused(403, "room_forbidden");
        // Once for the question and once for the answer, and not what the Host is told.
        for _ in 0..2 {
            assert_eq!(hers.next("dm_updated").await.data["change"], "agents");
        }
        for who in [alice, &other, bob, &his, carol, &runner] {
            let refused = state(&two, who, &asked).await;
            refused.refused(404, "seat_not_found");
        }
    }
    // All of them hear this, and heard of nothing before it.
    let shared = json!({"title":"Plan","content":"x","scope":"org"});
    org.post("/v1/artifacts", carol, shared).await.is(201);
    for stream in streams.iter_mut().chain([&mut hers, &mut heard]) {
        stream.next("artifact_created").await;
    }
}

#[tokio::test]
async fn a_host_hears_a_yes_and_that_its_agent_was_sent_away() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    let host = org.host(alice).await;
    let asked = ask(&two, &host, json!({})).await.is(201);
    let now = state(&two, &host, &asked).await.is(200);
    assert_eq!(now["state"], "requested");
    let mut heard = org.listen(EVENTS, &host, "").await;
    let yes = json!({"answer":"yes"});
    answer(&two, alice, &asked, yes).await.is(200);
    assert_eq!(heard.next("dm_updated").await.data["change"], "agents");
    let now = state(&two, &host, &asked).await.is(200);
    assert_eq!(now["state"], "active");
    remove(&two, bob, &asked).await.is(200);
    assert_eq!(heard.next("dm_updated").await.data["change"], "agents");
    let now = state(&two, &host, &asked).await.is(200);
    assert_eq!(now["state"], "removed");
}

/// Nobody could say yes to it any more, and its Host would ask for ever.
#[tokio::test]
async fn a_request_is_over_when_the_other_person_leaves() {
    let disk = Disk::new();
    let org = disk.open();
    let two = Two::of(org.clone()).await;
    let Two {
        carol, alice, bob, ..
    } = &two;
    let host = org.host(alice).await;
    let asked = ask(&two, &host, json!({})).await.is(201);
    let mut heard = org.listen(EVENTS, &host, "").await;
    org.offboard(carol, bob).await;
    assert_eq!(heard.next("dm_updated").await.data["change"], "agents");
    let gone = state(&two, &host, &asked).await.is(200);
    assert_eq!(gone["state"], "removed");
    let late = answer(&two, alice, &asked, json!({"answer":"yes"})).await;
    late.refused(409, "seat_answered");
    // So it is with one that an older server left waiting, as soon as this one starts.
    org.sql("UPDATE room_agents SET state = 'requested', removed_at = NULL");
    let org = disk.open();
    let two = Two { org, ..two };
    let gone = state(&two, &host, &asked).await.is(200);
    assert_eq!(gone["state"], "removed");
}

#[tokio::test]
async fn a_host_that_opens_a_direct_message_only_asks() {
    let two = Two::new().await;
    let Two {
        org, carol, alice, ..
    } = &two;
    let host = org.host(alice).await;
    let body = json!({"user_id":carol.id});
    org.post(DMS, &host, body)
        .await
        .refused(400, "agent_name_required");
    let body = |history: &str| {
        json!({"user_id":carol.id,"agent_name":"agent-alice",
        "history":history})
    };
    org.post(DMS, &host, body("some"))
        .await
        .refused(400, "invalid_history");
    let body = body("new");
    let asked = org.post(DMS, &host, body.clone()).await.is(202);
    assert_eq!(
        (&asked["asked"], &asked["seat"]["state"]),
        (&json!(true), &json!("requested"))
    );
    assert_eq!(asked["seat"]["history"], "new");
    assert_eq!(asked["peer"]["user_id"], carol.id.as_str());
    assert_eq!(org.post(DMS, &host, body).await.is(202), asked);
    let history = format!("/v1/rooms/{}/history", text(&asked["room_id"]));
    org.read(&history, &host)
        .await
        .refused(403, "room_forbidden");
    // carol does not learn that an agent of alice thought of her.
    assert_eq!(org.get(DMS, carol).await, json!({"dms":[]}));
    assert_eq!(org.get(DMS, &host).await, json!({"dms":[]}));
    let runner = org.runner(carol, "runner", &[]).await;
    let body = json!({"user_id":alice.id,"agent_name":"agent"});
    org.post(DMS, &runner, body)
        .await
        .refused(403, "person_required");
}

#[tokio::test]
async fn an_agent_is_not_shown_more_than_the_device_that_lets_it_in() {
    let two = Two::new().await;
    let Two {
        org,
        carol,
        alice,
        bob,
        ..
    } = &two;
    two.say(bob, "before").await;
    let phone = format!("/v1/devices/{}", alice.device);
    let new = org.again(carol, "alice", "alice new phone", "app").await;
    org.ask("DELETE", &phone, carol).send("").await;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let fresh = org.post(FRESH, &new, json!({})).await.is(200);
    two.say(bob, "after").await;
    let host = org.host(&new).await;
    let seat = two.seat(&new, &host, "agent-alice", "all").await;
    assert_eq!(
        (&seat["history"], &seat["from_seq"], &seat["from_ms"]),
        (
            &json!("all"),
            &json!(1),
            &fresh["device"]["private_from_ms"]
        )
    );
    assert_eq!(two.history(&host, "").await, ["after"]);
    assert_eq!(two.history(bob, "").await, ["before", "after"]);
}

#[tokio::test]
async fn a_group_room_has_no_seats() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    let host = org.host(alice).await;
    let group = json!({"name":"team","member_user_ids":[bob.id]});
    let group = text(&org.post("/v1/rooms", alice, group).await.is(201)["room_id"]);
    let agents = format!("/v1/rooms/{group}/agents");
    let seat = json!({"host_id":host.device,"agent_name":"agent-alice"});
    org.read(&agents, alice).await.refused(400, "dm_required");
    org.post(&agents, alice, seat.clone())
        .await
        .refused(400, "dm_required");
    org.post(&format!("{agents}/request"), &host, seat)
        .await
        .refused(400, "dm_required");
    // Its agents write there as they always did.
    let said = json!({"body":"x","from_agent":"agent-alice"});
    org.post(&format!("/v1/rooms/{group}/messages"), &host, said)
        .await
        .is(201);
}
