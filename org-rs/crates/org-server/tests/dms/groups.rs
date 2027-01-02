//! What the list of rooms says of a room that is no direct message: what was said last in it, and how
//! much of it is new to whoever asks.
use super::*;

const ROOMS: &str = "/v1/rooms";

/// A room that alice makes, with what else there is to say of it.
pub async fn group(two: &Two, more: Value) -> Value {
    let mut made = json!({"name":"team"});
    merge(&mut made, more);
    two.org.post(ROOMS, &two.alice, made).await.is(201)
}

async fn say(org: &Org, who: &Person, room: &str, message: Value) -> Value {
    let path = format!("{ROOMS}/{room}/messages");
    org.post(&path, who, message).await.is(201)
}

async fn read(org: &Org, who: &Person, room: &str, seq: &Value) -> Reply {
    let ask = org.ask("PUT", &format!("{ROOMS}/{room}/read"), who);
    ask.json(json!({ "seq": seq })).await
}

/// The room in the list of this person, or null.
pub async fn listed(org: &Org, who: &Person, room: &str) -> Value {
    let rooms = org.get(ROOMS, who).await;
    let mut rooms = rooms["rooms"].as_array().unwrap().iter();
    let found = rooms.find(|listed| listed["room_id"] == room);
    found.cloned().unwrap_or(Value::Null)
}

/// How far they have read there, and how many messages are new to them.
async fn reading(org: &Org, who: &Person, room: &str) -> Value {
    let listed = listed(org, who, room).await;
    json!([listed["last_read_seq"], listed["unread"]])
}

/// So an app shows its list after one question, and does not ask about each room in it.
#[tokio::test]
async fn a_list_says_what_was_said_last_in_a_group_and_how_much_of_it_is_new() {
    let two = Two::new().await;
    let Two {
        org,
        carol,
        alice,
        bob,
        ..
    } = &two;
    let made = group(&two, json!({"member_user_ids":[bob.id]})).await;
    let room = text(&made["room_id"]);
    assert_eq!(made["last_message"], Value::Null);
    assert_eq!(listed(org, alice, &room).await, made);

    let notes = json!({"title":"Notes","content":"one","scope":format!("room:{room}")});
    let notes = org.post("/v1/artifacts", alice, notes).await.is(201);
    let first = json!({"body":"Here are\nthe notes","artifacts":[notes["id"]]});
    let first = say(org, alice, &room, first).await;
    let mut last = json!({"seq":first["seq"],"from_user_id":alice.id,"from_display_name":"alice",
        "from_agent":null,"written_by_agent":null,"preview":"Here are the notes",
        "files":first["files"],"ts_ms":first["ts_ms"]});
    assert_eq!(last["files"][0]["title"], "Notes");
    // Nobody's own words are new to them. An administrator sees the room, and is not in it.
    for (who, expected) in [
        (alice, json!([0, 0])),
        (bob, json!([0, 1])),
        (carol, json!([null, null])),
    ] {
        assert_eq!(listed(org, who, &room).await["last_message"], last);
        assert_eq!(reading(org, who, &room).await, expected);
    }
    // A Host is told what was said, as in the messages that it gets, and nothing of its owner.
    let host = org.host(alice).await;
    last.as_object_mut().unwrap().remove("files");
    assert_eq!(listed(org, &host, &room).await["last_message"], last);
    assert_eq!(reading(org, &host, &room).await, json!([null, null]));

    // What an agent says is new to its owner too.
    let done = json!({"body":"Done","from_agent":"agent-alice"});
    say(org, &host, &room, done).await;
    assert_eq!(reading(org, alice, &room).await, json!([0, 1]));
    assert_eq!(reading(org, bob, &room).await, json!([0, 2]));
    let changed = org.ask("PATCH", &format!("{ROOMS}/{room}"), bob);
    let changed = changed.json(json!({"max_hops":5})).await.is(200);
    assert_eq!(changed["last_message"]["from_agent"], "agent-alice");
    assert_eq!(listed(org, bob, &room).await, changed);
}

#[tokio::test]
async fn how_far_somebody_has_read_in_a_group_is_for_their_own_devices() {
    let two = Two::new().await;
    let Two {
        org,
        carol,
        alice,
        bob,
        ..
    } = &two;
    let desktop = org.second(carol, bob, "bob").await;
    let host = org.host(bob).await;
    let room = group(&two, json!({"member_user_ids":[bob.id]})).await;
    let room = text(&room["room_id"]);
    let first = say(org, alice, &room, json!({"body":"one"})).await["seq"].clone();
    let second = say(org, alice, &room, json!({"body":"two"})).await["seq"].clone();
    let mut own = org.listen(EVENTS, &desktop, "").await;
    let mut others = [
        org.listen(EVENTS, &host, "").await,
        org.listen(EVENTS, alice, "").await,
    ];

    let answer = read(org, bob, &room, &first).await.is(200);
    assert_eq!(
        answer,
        json!({"room_id":room,"last_read_seq":first,"unread":1})
    );
    let told = own.next("room_notice").await.data;
    let expected = json!([room, "read", null]);
    assert_eq!(
        json!([told["room_id"], told["notice"], told["seq"]]),
        expected
    );
    assert_eq!(reading(org, &desktop, &room).await, json!([first, 1]));
    // It does not go back, nor past what there is.
    for (seq, stands, unread) in [
        (json!(0), &first, 1),
        (json!(1000), &second, 0),
        (first.clone(), &second, 0),
    ] {
        let answer = read(org, &desktop, &room, &seq).await.is(200);
        let answer = json!([answer["last_read_seq"], answer["unread"]]);
        assert_eq!(answer, json!([stands, unread]));
    }
    // An administrator who only looks on has no mark there.
    let answer = read(org, carol, &room, &second).await.is(200);
    assert_eq!(
        answer,
        json!({"room_id":room,"last_read_seq":null,"unread":null})
    );
    assert_eq!(reading(org, carol, &room).await, json!([null, null]));
    let refused = read(org, &host, &room, &second).await;
    refused.refused(403, "person_required");

    // They hear the next message, and nothing of what bob has read.
    let said = say(org, alice, &room, json!({"body":"three"})).await;
    for events in &mut others {
        let told = events.next("room_notice").await.data;
        assert_eq!(told["seq"], said["seq"]);
    }
}

/// They can read all that was said there. But nobody waits for them to.
#[tokio::test]
async fn whoever_comes_into_a_group_has_nothing_unread_from_before() {
    let two = Two::new().await;
    let Two {
        org, carol, alice, ..
    } = &two;
    let in_team = json!({"groups":["team"]});
    let dave = org.join(carol, "dave", in_team.clone()).await;
    let room = json!({"name":"team","group_slug":"team"});
    let room = text(&org.post(ROOMS, &dave, room).await.is(201)["room_id"]);
    say(org, carol, &room, json!({"body":"one"})).await;
    let second = say(org, carol, &room, json!({"body":"two"})).await["seq"].clone();

    let erin = org.join(carol, "erin", in_team).await;
    let guest = json!({"role":"external_guest","room_ids":[room]});
    let guest = org.join(carol, "frank", guest).await;
    let both = json!({"groups":["team"],"room_ids":[room]});
    let both = org.join(carol, "grace", both).await;
    let scim = org.post("/v1/auth/scim/token", carol, json!({})).await;
    let directory = Person {
        token: text(&scim.is(201)["token"]),
        ..Person::nobody()
    };
    let lists = async |op: &str| {
        let members = json!([{"value":alice.id},{"value":dave.id}]);
        let change = json!({"Operations":[{"op":op,"path":"members","value":members}]});
        let ask = org.ask("PATCH", "/scim/v2/Groups/team", &directory);
        ask.json(change).await.is(200);
    };
    // dave is in it already, and keeps what is new to him.
    lists("add").await;
    for who in [&erin, &guest, &both, alice] {
        assert_eq!(reading(org, who, &room).await, json!([second, 0]));
    }
    assert_eq!(reading(org, &dave, &room).await, json!([0, 2]));

    say(org, carol, &room, json!({"body":"three"})).await;
    for who in [&erin, &guest, &both, alice] {
        assert_eq!(reading(org, who, &room).await, json!([second, 1]));
    }
    // Nor has somebody who was away.
    lists("remove").await;
    assert_eq!(listed(org, alice, &room).await, Value::Null);
    let fourth = say(org, carol, &room, json!({"body":"four"})).await["seq"].clone();
    lists("add").await;
    assert_eq!(reading(org, alice, &room).await, json!([fourth, 0]));
}

/// A list is as quick for somebody who never opens a room in which a lot is said.
#[tokio::test]
async fn unread_messages_are_counted_to_a_thousand() {
    let two = Two::new().await;
    let Two { org, bob, .. } = &two;
    let room = group(&two, json!({"member_user_ids":[bob.id]})).await;
    let room = text(&room["room_id"]);
    org.sql(&format!(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 1005)
         INSERT INTO room_messages (id, room_id, from_user_id, from_display_name, trust_tier, body,
                                    ts_ms, org_signature)
         SELECT 'msg_' || i, '{room}', 'x', 'x', 'internal', 'one of many', i, 'x' FROM n"
    ));
    assert_eq!(reading(org, bob, &room).await, json!([0, 1000]));
    let last = listed(org, bob, &room).await["last_message"]["seq"].as_i64();
    let read = read(org, bob, &room, &json!(last.unwrap() - 999)).await;
    assert_eq!(read.is(200)["unread"], 999);
}

/// One room in which somebody names everything there is does not make the list long to put together.
#[tokio::test]
async fn one_answer_names_a_thousand_files_and_no_more() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    let room = group(&two, json!({"member_user_ids":[bob.id]})).await;
    let room = text(&room["room_id"]);
    let notes = json!({"title":"Notes","content":"one","scope":"org"});
    let notes = org.post("/v1/artifacts", alice, notes).await.is(201);
    let notes = |times: usize| json!({"body":"notes","artifacts":vec![notes["id"].clone(); times]});
    say(org, alice, &two.room, notes(1000)).await;
    say(org, alice, &room, notes(1)).await;
    // The direct message is the older room, so it comes first.
    let named = async || {
        let rooms = org.get(ROOMS, bob).await;
        let named = |room: &Value| room["last_message"]["files"].as_array().map_or(0, Vec::len);
        let rooms = rooms["rooms"].as_array().unwrap().iter();
        rooms.map(named).collect::<Vec<_>>()
    };
    assert_eq!(named().await, [1, 0]);
    say(org, alice, &two.room, notes(999)).await;
    assert_eq!(named().await, [1, 1]);
    // So it is with the messages of one room, of which the latest comes first.
    let history = org.get(&two.path("/history"), bob).await;
    let named = history["messages"].as_array().unwrap().iter();
    let named = named.map(|message| message.get("files").is_some());
    assert_eq!(named.collect::<Vec<_>>(), [true, true]);
    say(org, alice, &two.room, notes(1)).await;
    let history = org.get(&two.path("/history"), bob).await;
    let named = history["messages"].as_array().unwrap().iter();
    let named = named.map(|message| message.get("files").is_some());
    assert_eq!(named.collect::<Vec<_>>(), [false, true, true]);
}
