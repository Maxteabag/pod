//! An agent goes on from another computer of its owner, and its place in a conversation goes along.
use super::seats::{agents, answer, ask, remove, state};
use super::*;

const SUBSCRIPTIONS: &str = "/v1/subscriptions";

/// Says that this agent goes on from that Host.
async fn go(two: &Two, who: &Person, seat: &Value, to: &Person) -> Reply {
    let path = two.path(&format!("/agents/{}/move", text(&seat["seat_id"])));
    let to = json!({"host_id":to.device});
    two.org.post(&path, who, to).await
}

/// The same place with these fields instead of what it had.
fn with(seat: &Value, fields: Value) -> Value {
    let mut seat = seat.clone();
    merge(&mut seat, fields);
    seat
}

/// An agent of this Host asks to be told of something.
async fn subscribe(two: &Two, host: &Person, topic: &str, to: Value) -> Value {
    let mut wish = json!({"agent_name":"agent-alice","topics":[topic]});
    merge(&mut wish, to);
    let asked = two.org.post(SUBSCRIPTIONS, host, wish).await.is(201);
    asked["subscription"]["id"].clone()
}

async fn subscribed(two: &Two, host: &Person) -> Vec<Value> {
    let list = two.org.get(SUBSCRIPTIONS, host).await;
    let list = list["subscriptions"].as_array().unwrap().iter();
    list.map(|one| one["id"].clone()).collect()
}

async fn reads_nothing(two: &Two, host: &Person) {
    let history = two.org.read(&two.path("/history"), host).await;
    history.refused(403, "room_forbidden");
}

#[tokio::test]
async fn a_place_goes_along_with_its_agent() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    let (old, new) = (org.host(alice).await, org.host(alice).await);
    two.say(bob, "before").await;
    let sits = two.seat(alice, &old, "agent-alice", "new").await;
    assert_eq!(sits["moving_since"], Value::Null);
    let said = json!({"body":"here","from_agent":"agent-alice","client_message_id":"once"});
    let message = two.post(&old, said.clone()).await.is(201);
    let here = json!({"room_id":two.room});
    let here = subscribe(&two, &old, "dm.message", here).await;
    let everywhere = subscribe(&two, &old, "artifact.created", json!({"scope":"org"})).await;
    let mut all = Vec::new();
    for who in [alice, bob, &old] {
        all.push(org.listen(EVENTS, who, "").await);
    }
    let mut stream = org.listen(&two.path("/events"), &old, "").await;

    let moved = go(&two, &old, &sits, &new).await.is(200);
    let since = &moved["moving_since"];
    assert!(since.as_i64() >= sits["joined_at"].as_i64());
    let fields = json!({"host_id":new.device,"moving_since":since});
    assert_eq!(moved, with(&sits, fields));
    for heard in &mut all {
        assert_eq!(heard.next("dm_updated").await.data["change"], "agents");
    }
    for who in [alice, bob, &new] {
        assert_eq!(two.listed(who).await["agents"], json!([moved]));
    }
    // Nothing is left of it on the other one, but what it asked for outside of this conversation.
    stream.ended().await;
    reads_nothing(&two, &old).await;
    two.post(&old, said.clone())
        .await
        .refused(403, "room_forbidden");
    for gone in [
        state(&two, &old, &sits).await,
        go(&two, &old, &sits, &new).await,
    ] {
        gone.refused(404, "seat_not_found");
    }
    assert_eq!(subscribed(&two, &old).await, [everywhere]);
    assert_eq!(subscribed(&two, &new).await, [here]);

    // The new one reads on from where the agent was let in, and says nothing twice.
    assert_eq!(two.history(&new, "").await, ["here"]);
    let again = two.post(&new, said).await;
    assert_eq!(again.json(), message);
    let there = go(&two, &new, &sits, &new).await.is(200);
    assert_eq!(there, with(&sits, json!({"host_id":new.device})));
    for heard in &mut all[..2] {
        assert_eq!(heard.next("dm_updated").await.data["change"], "agents");
    }
    // To say so once more is no news.
    assert_eq!(go(&two, &new, &sits, &new).await.is(200), there);
    two.say(alice, "after").await;
    assert_eq!(all[1].next("room_notice").await.data["notice"], "message");
    // It did not leave, and bob need not know that alice has another computer.
    assert_eq!(two.listed(bob).await["notices"], json!([]));
}

#[tokio::test]
async fn only_its_computer_or_its_owner_says_where_an_agent_goes_on() {
    let two = Two::new().await;
    let Two {
        org,
        carol,
        alice,
        bob,
        ..
    } = &two;
    let (old, new) = (org.host(alice).await, org.host(alice).await);
    let sits = two.seat(alice, &old, "agent-alice", "all").await;
    let his = org.host(bob).await;
    two.seat(bob, &his, "agent-bob", "all").await;
    let runner = org.runner(carol, "runner", &[]).await;
    let waiting = org.again(carol, "alice", "alice tablet", "app").await;
    for (who, status, code) in [
        (&new, 404, "seat_not_found"),
        (bob, 404, "seat_not_found"),
        (&his, 404, "seat_not_found"),
        (&runner, 404, "seat_not_found"),
        (carol, 403, "room_forbidden"),
        (&waiting, 403, "device_not_approved"),
    ] {
        let refused = go(&two, who, &sits, &new).await;
        refused.refused(status, code);
    }
    for to in [&his, &runner, bob] {
        let refused = go(&two, &old, &sits, to).await;
        refused.refused(404, "host_not_found");
    }
    // From each computer an agent has one place, or one question.
    let there = two.seat(alice, &new, "agent-alice", "new").await;
    let taken = go(&two, &old, &sits, &new).await;
    taken.refused(409, "seat_exists");
    remove(&two, &new, &there).await.is(200);
    let asks = ask(&two, &new, json!({})).await.is(201);
    let taken = go(&two, &old, &sits, &new).await;
    taken.refused(409, "seat_exists");
    remove(&two, &new, &asks).await.is(200);
    assert_eq!(state(&two, &old, &sits).await.is(200)["state"], "active");

    // Nobody else can say it for a computer that is gone for good.
    let path = format!("/v1/me/hosts/{}", old.device);
    let out = org.ask("DELETE", &path, alice).send("").await;
    out.is(204);
    let moved = go(&two, alice, &sits, &new).await.is(200);
    // That the agent is there is for that computer to say.
    assert_eq!(go(&two, alice, &sits, &new).await.is(200), moved);
    assert!(moved["moving_since"].is_i64());
    remove(&two, bob, &sits).await.is(200);
    for who in [alice, &new] {
        let over = go(&two, who, &sits, &new).await;
        over.refused(404, "seat_not_found");
    }
}

/// The answer may have been lost. So its old computer says it once more, also for the agent that
/// moved it, and by then the agent may have gone on from there too.
#[tokio::test]
async fn a_computer_that_has_the_place_no_longer_can_only_take_it_back() {
    let two = Two::new().await;
    let Two { org, alice, .. } = &two;
    let (old, new) = (org.host(alice).await, org.host(alice).await);
    let third = org.host(alice).await;
    for turn in ["person", "other", "owner"] {
        let sits = two.seat(alice, &old, &format!("agent-{turn}"), "all").await;
        let path = two.path(&format!("/agents/{}/move", text(&sits["seat_id"])));
        let goes = |to: &Person| {
            let to = json!({"host_id":to.device});
            two.for_alice("POST", &path, &old, turn).json(to)
        };
        goes(&new).await.is(200);
        goes(&new).await.refused(404, "seat_not_found");
        go(&two, &new, &sits, &third).await.is(200);
        goes(&new).await.refused(404, "seat_not_found");
        let back = goes(&old).await;
        match turn {
            "person" => back.refused(403, "agents_may_not"),
            _ => assert_eq!(back.is(200)["host_id"], old.device),
        }
    }
}

/// It opens nothing, so nobody else learns of it.
#[tokio::test]
async fn what_an_agent_asked_for_goes_along_and_is_answered_there() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    two.say(bob, "before").await;
    let (old, new) = (org.host(alice).await, org.host(alice).await);
    let asked = ask(&two, &old, json!({"history":"new"})).await.is(201);
    let mut his = org.listen(EVENTS, bob, "").await;
    let mut hers = org.listen(EVENTS, alice, "").await;
    let mut olds = org.listen(EVENTS, &old, "").await;
    let moved = go(&two, &old, &asked, &new).await.is(200);
    let since = &moved["moving_since"];
    let fields = json!({"host_id":new.device,"moving_since":since});
    assert_eq!(moved, with(&asked, fields));
    assert_eq!(olds.next("dm_updated").await.data["change"], "agents");
    go(&two, &new, &asked, &new).await.is(200);
    for _ in 0..2 {
        assert_eq!(hers.next("dm_updated").await.data["change"], "agents");
    }
    for host in [&old, &new] {
        reads_nothing(&two, host).await;
    }
    // Who runs the computer stands in the question, so it goes along to any of them.
    let managed = two.managed(alice).await;
    let moved = go(&two, &new, &asked, &managed).await.is(200);
    assert_eq!(
        (&moved["seat_id"], &moved["host_managed"]),
        (&asked["seat_id"], &json!(true))
    );
    // A yes to the one that stood there before is none to this one.
    let yes = |host: &Person| json!({"answer":"yes","host_id":host.device});
    let late = answer(&two, alice, &asked, yes(&new)).await;
    late.refused(409, "seat_moved");
    answer(&two, alice, &asked, yes(&managed)).await.is(200);
    two.say(alice, "hello").await;
    assert_eq!(two.history(&managed, "").await, ["hello"]);
    for host in [&old, &new] {
        reads_nothing(&two, host).await;
    }
    assert_eq!(his.next("dm_updated").await.data["change"], "agents");
    assert_eq!(his.next("room_notice").await.data["notice"], "message");
}

/// Its administrators can read what it reads there. A Host cannot say that its owner wants that, and
/// so the move goes through and the owner is asked.
#[tokio::test]
async fn an_agent_asks_once_more_from_a_computer_of_the_organization() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    two.say(bob, "before").await;
    let (own, managed) = (org.host(alice).await, two.managed(alice).await);
    let sits = two.seat(alice, &own, "agent-alice", "all").await;
    let mut his = org.listen(EVENTS, bob, "").await;
    let asked = go(&two, &own, &sits, &managed).await.is(202);
    assert_ne!(asked["seat_id"], sits["seat_id"]);
    let fields = json!({"host_id":managed.device,"host_managed":true,"history":"all",
        "state":"requested","joined_at":null});
    assert_eq!(asked, with(&asked, fields));
    assert!(asked["moving_since"].is_i64());
    let told = state(&two, &own, &sits).await.is(200);
    assert_eq!(told["state"], "removed");
    // It is out of the conversation, as bob sees, and only alice sees the question.
    assert_eq!(his.next("dm_updated").await.data["change"], "agents");
    let line = &two.listed(bob).await["notices"][0];
    assert_eq!(
        (&line["type"], &line["seat_id"]),
        (&json!("agent_left"), &sits["seat_id"])
    );
    assert_eq!(agents(&two, bob).await, Vec::<Value>::new());
    let question = json!(["agent-alice", "requested"]);
    assert_eq!(agents(&two, alice).await, [question]);
    // That it is there opens nothing.
    let there = go(&two, &managed, &asked, &managed).await.is(200);
    assert_eq!(there, with(&asked, json!({"moving_since":null})));
    for host in [&own, &managed] {
        reads_nothing(&two, host).await;
    }
    let yes = json!({"answer":"yes"});
    let sits = answer(&two, alice, &asked, yes).await.is(200);
    assert_eq!(two.history(&managed, "").await, ["before"]);
    assert_eq!(his.next("dm_updated").await.data["change"], "agents");
    assert_eq!(two.listed(bob).await["agents"], json!([sits]));
    // Away from there nobody has to be asked.
    let back = go(&two, &managed, &sits, &own).await.is(200);
    assert_eq!(back["host_managed"], false);

    // Nobody can answer where the other person has left, so there it stays where it is.
    org.offboard(&two.carol, bob).await;
    let closed = go(&two, &own, &sits, &managed).await;
    closed.refused(409, "peer_inactive");
    assert_eq!(state(&two, &own, &sits).await.is(200)["state"], "active");
}

/// The answer that named it may have been lost, and then that computer only knows the place that has
/// ended. Were it to ask by name instead, its owner would be asked once more right after a no.
#[tokio::test]
async fn what_became_of_the_question_is_found_by_the_place_that_has_ended() {
    let two = Two::new().await;
    let Two { org, alice, .. } = &two;
    let (own, managed) = (org.host(alice).await, two.managed(alice).await);
    for (says, became, at_last) in [("yes", "active", "removed"), ("no", "declined", "declined")] {
        let sits = two.seat(alice, &own, says, "all").await;
        let asked = go(&two, &own, &sits, &managed).await.is(202);
        let there = go(&two, &managed, &sits, &managed).await.is(200);
        assert_eq!(there, with(&asked, json!({"moving_since":null})));
        let says = json!({"answer":says});
        let said = answer(&two, alice, &asked, says).await.is(200);
        assert_eq!(said["state"], became);
        assert_eq!(go(&two, &managed, &sits, &managed).await.is(200), said);
        // For everybody else that place is over.
        for who in [&own, alice] {
            let over = go(&two, who, &sits, &managed).await;
            over.refused(404, "seat_not_found");
        }
        // Once she has sent it away that computer learns that it is over, and no more.
        remove(&two, alice, &asked).await.is(200);
        let told = go(&two, &managed, &sits, &managed).await.is(200);
        assert_eq!(told, with(&said, json!({"state":at_last})));
    }
}

/// The other one sees when that begins, as they do when an agent is let in from such a computer.
#[tokio::test]
async fn both_see_when_an_agent_goes_on_from_a_computer_of_the_organization() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    two.say(bob, "before").await;
    let (own, managed) = (org.host(alice).await, two.managed(alice).await);
    let sits = two.seat(alice, &own, "agent-alice", "all").await;
    let agent_moves = |seat: &Value, turn| {
        let path = two.path(&format!("/agents/{}/move", text(&seat["seat_id"])));
        let to = json!({"host_id":managed.device});
        two.for_alice("POST", &path, &own, turn).json(to)
    };
    // alice said so to the agent in their own chat, or she says so in an app.
    let mut lines = Vec::new();
    for by_agent in [true, false] {
        let moved = match by_agent {
            true => agent_moves(&sits, "owner").await,
            false => go(&two, alice, &sits, &managed).await,
        }
        .is(200);
        let back = go(&two, &managed, &sits, &own).await.is(200);
        for (place, is_managed) in [(&moved, true), (&back, false)] {
            let fields = json!({"seat_id":sits["seat_id"],"host_managed":is_managed});
            assert_eq!(*place, with(place, fields));
            lines.push(json!({"type":"agent_moved","user_id":alice.id,
                "seat_id":sits["seat_id"],"agent_name":"agent-alice","host_managed":is_managed,
                "ts_ms":place["moving_since"]}));
        }
    }
    for who in [alice, bob] {
        assert_eq!(two.listed(who).await["notices"], json!(lines));
    }
    // Otherwise it asks: where somebody else wanted it, and on a Host that does not work for her in
    // person.
    let host = format!("/v1/me/hosts/{}", own.device);
    for (name, turn, in_person) in [
        ("agent-two", "person", true),
        ("agent-three", "owner", false),
    ] {
        let word = json!({"for_owner":in_person});
        org.ask("PATCH", &host, alice).json(word).await.is(200);
        let sits = two.seat(alice, &own, name, "all").await;
        let asked = agent_moves(&sits, turn).await.is(202);
        assert_eq!(asked["state"], "requested", "{name}");
    }
}

/// Both of them may have asked, where the agents of alice read all of her conversations.
#[tokio::test]
async fn an_agent_is_told_once_of_what_both_computers_asked_for() {
    let two = Two::new().await;
    let Two { org, alice, .. } = &two;
    let (old, new) = (org.host(alice).await, org.host(alice).await);
    let sits = two.seat(alice, &old, "agent-alice", "all").await;
    let all = json!({"agents_read_chats":"all"});
    let ask = org.ask("PATCH", "/v1/me/settings", alice);
    ask.json(all).await.is(200);
    let here = json!({"room_id":two.room});
    let first = subscribe(&two, &old, "dm.message", here.clone()).await;
    subscribe(&two, &new, "dm.message", here).await;
    go(&two, &old, &sits, &new).await.is(200);
    assert_eq!(subscribed(&two, &new).await, [first]);
    assert_eq!(subscribed(&two, &old).await, Vec::<Value>::new());
}
