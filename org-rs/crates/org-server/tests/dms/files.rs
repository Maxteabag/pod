use super::*;

const PICTURE: &str = "image/png";

impl Two {
    async fn send(&self, who: &Person, room: &str, bytes: &[u8]) -> Reply {
        let path = format!("/v1/media{room}");
        let ask = self
            .org
            .ask("POST", &path, who)
            .header("content-type", PICTURE);
        ask.send(bytes.to_vec()).await
    }

    fn here(&self) -> String {
        format!("?room_id={}", self.room)
    }

    async fn publish(&self, who: &Person, more: Value) -> Reply {
        let mut artifact = json!({"title":"Picture","scope":format!("room:{}", self.room)});
        merge(&mut artifact, more);
        self.org.post("/v1/artifacts", who, artifact).await
    }
}

fn media(sent: &Value) -> String {
    format!("/v1/media/{}", text(&sent["media_id"]))
}

#[tokio::test]
async fn a_file_that_is_sent_to_a_room_is_that_rooms_whatever_else_has_its_bytes() {
    let two = Two::new().await;
    let Two {
        org,
        alice,
        bob,
        carol,
        ..
    } = &two;
    let bytes = b"the same bytes";
    let open_file = two.send(carol, "", bytes).await.is(201);
    let here = two.send(alice, &two.here(), bytes).await.is(201);
    let again = two.send(alice, &two.here(), bytes).await.is(201);
    assert_eq!(here["room_id"], two.room.as_str());
    assert!(open_file.get("room_id").is_none());
    let ids = [&open_file, &here, &again].map(|sent| text(&sent["media_id"]));
    assert!(
        ids[0] != ids[1] && ids[1] != ids[2] && ids[0] != ids[2],
        "{ids:?}"
    );
    for (who, sent, status) in [
        (alice, &here, 200),
        (bob, &here, 200),
        (carol, &here, 403),
        (carol, &open_file, 200),
        (bob, &open_file, 200),
    ] {
        let read = org.read(&media(sent), who).await;
        assert_eq!(read.status, status);
        assert_eq!(read.body == bytes[..], status == 200);
    }
    let read = org.read(&media(&here), bob).await;
    assert_eq!(read.header("content-type"), PICTURE);
    assert_eq!(read.header("cache-control"), "private, immutable");
    // The answer to one who has it already is given to those alone who may have it.
    let tag = read.header("etag").to_string();
    for (who, status) in [(bob, 304), (carol, 403)] {
        let ask = org
            .ask("GET", &media(&here), who)
            .header("if-none-match", &tag);
        assert_eq!(ask.send("").await.status, status);
    }
}

const ROOM: &str = "pod-room-id";
const SENT: &str = "pod-sent-ms";

#[tokio::test]
async fn whoever_gets_a_file_of_a_room_is_told_which_room_it_is_of() {
    let two = Two::new().await;
    let Two {
        org,
        alice,
        bob,
        carol,
        ..
    } = &two;
    let here = media(&two.send(alice, &two.here(), b"for bob").await.is(201));
    let first = org.read(&here, bob).await;
    let (tag, sent) = (first.header("etag"), first.header(SENT));
    // All of it, the first byte, one that it does not have, and what the client has already.
    for (method, name, value, status) in [
        ("GET", "range", "", 200),
        ("HEAD", "range", "", 200),
        ("GET", "range", "bytes=0-0", 206),
        ("GET", "range", "bytes=7-", 416),
        ("GET", "if-none-match", tag, 304),
    ] {
        let ask = org.ask(method, &here, bob).header(name, value);
        let answer = ask.send("").await;
        let got = (answer.status, answer.header(ROOM), answer.header(SENT));
        assert_eq!(got, (status, two.room.as_str(), sent), "{method} {value}");
    }
    // Who may not have the file does not hear whose it is, and another file is of no room.
    let refused = org.read(&here, carol).await;
    refused.refused(403, "media_forbidden");
    let open_file = media(&two.send(alice, "", b"for all").await.is(201));
    let open_file = org.read(&open_file, bob).await;
    assert_eq!(open_file.status, 200);
    for answer in [refused, open_file] {
        assert!(!answer.headers.contains_key(ROOM) && !answer.headers.contains_key(SENT));
    }
}

#[tokio::test]
async fn a_host_is_told_which_files_came_before_its_second_agent() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    let host = org.host(alice).await;
    two.seat(alice, &host, "agent-alice", "all").await;
    let old = media(&two.send(bob, &two.here(), b"old").await.is(201));
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let seat = two.seat(alice, &host, "agent-alice-two", "new").await;
    let new = media(&two.send(bob, &two.here(), b"new").await.is(201));
    // The server gives the Host both, for the sake of the first one.
    for (file, is_for_the_second) in [(old, false), (new, true)] {
        let file = org.read(&file, &host).await;
        assert_eq!(file.status, 200);
        let sent: i64 = file.header(SENT).parse().unwrap();
        assert_eq!(sent >= seat["from_ms"].as_i64().unwrap(), is_for_the_second);
    }
}

#[tokio::test]
async fn a_file_of_a_room_is_shown_nowhere_else() {
    let two = Two::new().await;
    let Two {
        org,
        alice,
        bob,
        carol,
        ..
    } = &two;
    let file = two.send(alice, &two.here(), b"for bob").await.is(201);
    let id = text(&file["media_id"]);
    let shown = two.publish(alice, json!({ "media_id": id })).await.is(201);
    assert_eq!(
        (&shown["content_type"], &shown["content"]),
        (&json!(PICTURE), &json!(""))
    );
    let other = text(&open(org, alice, carol).await.is(201)["room_id"]);
    for scope in [
        "org".to_string(),
        "private".to_string(),
        format!("room:{other}"),
    ] {
        let elsewhere = two
            .publish(alice, json!({"media_id":id,"scope":scope}))
            .await;
        elsewhere.refused(400, "dm_scope_required");
    }
    // Its ID in a text opens it to nobody, and is no reason to refuse the text.
    let named = json!({"title":"x","content":format!("see {id}"),"scope":"org"});
    let named = org.post("/v1/artifacts", alice, named).await.is(201);
    org.read(&media(&file), carol)
        .await
        .refused(403, "media_forbidden");
    let change = json!({"content":format!("still {id}"),"expected_revision":1});
    let path = format!("/v1/artifacts/{}", text(&named["id"]));
    org.ask("PUT", &path, carol).json(change).await.is(200);
    let change = json!({"media_id":id,"expected_revision":2});
    let change = org.ask("PUT", &path, alice).json(change).await;
    change.refused(400, "dm_scope_required");
    assert_eq!(org.read(&media(&file), bob).await.status, 200);
}

#[tokio::test]
async fn a_file_from_elsewhere_that_is_shown_in_a_room_stays_with_its_readers() {
    let two = Two::new().await;
    let Two {
        org,
        alice,
        bob,
        carol,
        ..
    } = &two;
    // An app that does not say what the file is for, and shows it in the room alone.
    let file = two.send(alice, "", b"sent the old way").await.is(201);
    two.publish(alice, json!({"media_id":file["media_id"]}))
        .await
        .is(201);
    for (who, status) in [(alice, 200), (bob, 200), (carol, 404)] {
        assert_eq!(org.read(&media(&file), who).await.status, status);
    }
}

#[tokio::test]
async fn a_message_carries_only_what_its_sender_may_read() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    let private = json!({"title":"x","content":"x","scope":"private"});
    let private = org.post("/v1/artifacts", bob, private).await.is(201);
    for id in [&private["id"], &json!("art_unknown")] {
        let message = two
            .post(alice, json!({"body":"look","artifacts":[id]}))
            .await;
        message.refused(400, "artifact_not_readable");
    }
    let shown = two.publish(alice, json!({"content":"x"})).await.is(201);
    let message = json!({"body":"look","artifacts":[shown["id"], private["id"]]});
    let sent = two.post(bob, message.clone()).await.is(201);
    assert_eq!(sent["artifacts"], message["artifacts"]);
}

/// What a message says of an artifact that it names.
fn file(artifact: &Value) -> Value {
    json!({"artifact_id":artifact["id"],"title":artifact["title"],
        "content_type":artifact["content_type"],"media_id":artifact["media_id"],
        "artifact_kind":artifact["artifact_kind"],"revision":artifact["revision"]})
}

/// So an app shows it as what it is at once, and does not ask for each of them first.
#[tokio::test]
async fn a_message_says_to_people_what_its_files_are() {
    let two = Two::new().await;
    let Two {
        org,
        alice,
        bob,
        carol,
        ..
    } = &two;
    let picture = two.send(alice, &two.here(), b"a boat").await.is(201);
    let boat = json!({"title":"boat.png","content_type":PICTURE,"media_id":picture["media_id"]});
    let boat = two.publish(alice, boat).await.is(201);
    let notes = json!({"title":"Notes","content":"one","artifact_kind":"minutes"});
    let notes = two.publish(alice, notes).await.is(201);
    // Carol lets alice read this one, who cannot let bob.
    let plan = json!({"title":"Plan","content":"one","scope":"private"});
    let plan = org.post("/v1/artifacts", carol, plan).await.is(201);
    let sharing = format!("/v1/artifacts/{}/sharing", text(&plan["id"]));
    let now = org.get(&sharing, carol).await;
    let alone = json!({"scope":"private","scope_role":now["scope_role"],
        "members":[{"user_id":alice.id,"role":"view"}],
        "expected_sharing_revision":now["sharing_revision"]});
    org.ask("PUT", &sharing, carol).json(alone).await.is(200);

    let mut told = org.listen(&two.path("/events"), bob, "").await;
    let named = json!([boat["id"], notes["id"], boat["id"], plan["id"]]);
    let message = json!({"body":"boat.png, Notes","artifacts":named,"client_message_id":"m-1"});
    for status in [201, 200] {
        let sent = two.post(alice, message.clone()).await.is(status);
        assert_eq!(
            sent["files"],
            json!([file(&boat), file(&notes), file(&plan)])
        );
    }
    let of_bob = json!([file(&boat), file(&notes)]);
    assert_eq!(told.next("message").await.data["files"], of_bob);
    for path in [two.path("/history"), format!("{DMS}/search?q=boat")] {
        let read = org.get(&path, bob).await;
        assert_eq!(read["messages"][0]["files"], of_bob, "{path}");
    }

    // They are told as they are now, and a message that names none reads as it always did.
    let path = |artifact: &Value| format!("/v1/artifacts/{}", text(&artifact["id"]));
    let change = json!({"title":"Minutes","expected_revision":1});
    let change = org.ask("PUT", &path(&notes), bob).json(change).await;
    let notes = change.is(200);
    let gone = org.ask("DELETE", &path(&boat), alice).send("").await;
    gone.is(200);
    assert!(two.say(alice, "hello").await.get("files").is_none());
    let read = org.get(&two.path("/history"), bob).await;
    assert_eq!(read["messages"][0]["files"], json!([file(&notes)]));
    assert!(read["messages"][1].get("files").is_none());

    // A Host goes by the signature, which is over what it gets.
    let host = org.host(bob).await;
    two.seat(bob, &host, "agent-bob", "all").await;
    let mut told = org.listen(&two.path("/events"), &host, "0").await;
    assert!(told.next("message").await.data.get("files").is_none());
    let read = org.get(&two.path("/history"), &host).await;
    assert!(read["messages"][0].get("files").is_none());
}

/// However many a message names and whatever they are called, it stays as short as others can read.
/// An app asks for the rest by itself.
#[tokio::test]
async fn a_message_says_so_much_of_its_files_and_no_more() {
    let two = Two::new().await;
    let called = async |title: String| {
        let made = two.publish(&two.alice, json!({"title":title,"content":"one"}));
        made.await.is(201)
    };
    let (longer, long) = (
        called("x".repeat(1025)).await,
        called("x".repeat(1000)).await,
    );
    let last = called("last".to_string()).await;
    for (between, files) in [
        (998, json!([file(&long), file(&last)])),
        (999, json!([file(&long)])),
    ] {
        let mut named = vec![longer["id"].clone()];
        named.extend(vec![long["id"].clone(); between]);
        named.push(last["id"].clone());
        let sent = two.post(&two.alice, json!({"body":"all","artifacts":named}));
        assert_eq!(sent.await.is(201)["files"], files);
    }
}

#[tokio::test]
async fn an_artifact_of_a_room_is_changed_there_and_moved_nowhere() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    let made = two.publish(alice, json!({"content":"one"})).await.is(201);
    // It says itself which room it is of.
    assert_eq!(made["source_room_id"], two.room.as_str());
    let path = format!("/v1/artifacts/{}", text(&made["id"]));
    let mut told = org.listen(&two.path("/events"), alice, "").await;
    let change = json!({"content":"two","title":"Another title","expected_revision":1});
    let changed = org.ask("PUT", &path, bob).json(change).await.is(200);
    assert_eq!(
        (&changed["revision"], &changed["updated_by"]),
        (&json!(2), &json!(bob.id))
    );
    let event = told.next("artifact_updated").await;
    // What it is called now is behind the same door as what is in it.
    assert_eq!(
        event.data,
        json!({"artifact_id":made["id"],"org_id":org.state.org_id,"revision":2,
            "restored_from":null,"updated_at":changed["updated_at"],"updated_by":bob.id,
            "updated_by_agent":null,"title":null,"artifact_kind":null,"version_label":null,
            "content_type":null,"media_id":null,"sha256":null,"source_room_id":two.room})
    );
    let moved = json!({"scope":"org","content":"three","expected_revision":2});
    let moved = org.ask("PUT", &path, alice).json(moved).await;
    moved.refused(400, "dm_scope_fixed");
    let other = json!({"scope":"org","content":"x","source_room_id":two.room});
    two.publish(alice, other)
        .await
        .refused(400, "dm_scope_required");
}

#[tokio::test]
async fn a_group_room_has_files_and_artifacts_of_its_own_too() {
    let two = Two::new().await;
    let Two {
        org,
        alice,
        bob,
        carol,
        ..
    } = &two;
    let dave = org.join(carol, "dave", json!({})).await;
    let group = json!({"name":"team","member_user_ids":[bob.id]});
    let group = text(&org.post("/v1/rooms", alice, group).await.is(201)["room_id"]);
    let file = two
        .send(alice, &format!("?room_id={group}"), b"for the team")
        .await;
    let file = file.is(201);
    let scope = format!("room:{group}");
    let shown = json!({"title":"x","media_id":file["media_id"],"scope":scope});
    let shown = org.post("/v1/artifacts", alice, shown).await.is(201);
    let path = format!("/v1/artifacts/{}", text(&shown["id"]));
    // An administrator gets into a group room, as always, and dave is not in it.
    for (who, status) in [(bob, 200), (carol, 200), (&dave, 403)] {
        assert_eq!(org.read(&path, who).await.status, status);
        assert_eq!(org.read(&media(&file), who).await.status, status);
        let list = org.read(&format!("/v1/artifacts?scope={scope}"), who).await;
        assert_eq!(list.status, status);
        assert_eq!(org.get("/v1/artifacts", who).await, json!({"artifacts":[]}));
    }
}

#[tokio::test]
async fn bytes_that_a_room_still_shows_stay_when_a_member_takes_their_picture_away() {
    let disk = Disk::new();
    let two = Two::of(disk.open()).await;
    let Two {
        org, alice, bob, ..
    } = &two;
    let picture = image::DynamicImage::new_rgb8(9, 9);
    let mut png = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut png, image::ImageFormat::Png).unwrap();
    org.ask("PUT", AVATAR, alice)
        .send(png.into_inner())
        .await
        .is(200);
    let bytes = org.read(&alice.avatar(), bob).await.body;
    let file = two.send(alice, &two.here(), &bytes).await.is(201);
    org.ask("DELETE", AVATAR, alice).send("").await;
    assert_eq!(org.read(&alice.avatar(), bob).await.status, 404);
    assert_eq!(org.read(&media(&file), bob).await.body, bytes);
}

/// Nothing more comes of it, but it takes room on the disk.
#[tokio::test]
async fn whoever_is_sent_away_still_gives_up_what_they_began_to_send() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    let host = org.host(alice).await;
    let seat = two.seat(alice, &host, "agent-alice", "all").await;
    let film = json!({"room_id":two.room,"content_type":"video/mp4","bytes":9,
        "client_upload_id":"film"});
    let film = org.post("/v1/media/uploads", &host, film).await.is(201);
    let film = format!("/v1/media/uploads/{}", text(&film["upload_id"]));
    let seat = two.path(&format!("/agents/{}", text(&seat["seat_id"])));
    org.ask("DELETE", &seat, bob).send("").await.is(200);

    let more = org.ask("PUT", &format!("{film}?from=0"), &host);
    more.send("film").await.refused(403, "room_forbidden");
    org.ask("DELETE", &film, &host).send("").await.is(204);
    assert_eq!(org.look("SELECT count(*) FROM file_uploads"), 0);
}
