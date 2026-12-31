use super::*;

/// Words of the artifact, none of which are anywhere else.
const WORDS: [&str; 5] = ["zebra", "stripes", "savanna", "gallop", "herd"];

struct Shown {
    id: String,
    files: Vec<String>,
    room: String,
}

/// Something of alice's that bob and erin worked on with her, and that came from a room where all
/// three of them are: two versions, each with files of its own.
async fn shown(scene: &Scene, scope: &str) -> Shown {
    let members: Vec<_> = ["bob", "erin"]
        .iter()
        .map(|n| scene.who(n).id.clone())
        .collect();
    let room = json!({"name":"Safari","member_user_ids":members});
    let room = scene.org.post("/v1/rooms", scene.who("alice"), room).await;
    let room = text(&room.is(201)["room_id"]);
    let mut files = Vec::new();
    for at in 0..4 {
        files.push(scene.upload("alice", format!("stripes {at}")).await);
    }
    let version = |own: &[String], words: &str| {
        json!({"media_id":own[0],"payload":{"cover":format!("/v1/media/{}", own[1]),
            "transcript":format!("{words} at a gallop")},"summary":"Of the savanna",
            "content":format!("{words}, stripes and a herd"),"version_label":words})
    };
    let mut fields = version(&files[..2], "first");
    let members = scene.members(&[("bob", "edit"), ("dave", "view")]);
    merge(
        &mut fields,
        json!({"scope":scope,"source_room_id":room,"members":members}),
    );
    let id = scene.publish("alice", fields).await;
    let second = version(&files[2..], "second");
    scene.change("bob", &id, second).await.is(200);
    Shown { id, files, room }
}

/// No route says a word of it to this caller, and no stream does, from wherever they go on.
async fn nothing_is_left(scene: &Scene, name: &str, shown: &Shown, status: u16) {
    let Shown { id, files, room } = shown;
    let path = format!("{ARTIFACTS}/{id}");
    for at in ["", "/revisions", "/revisions/1", "/revisions/2", "/sharing"] {
        let reply = scene.read(name, &format!("{path}{at}")).await;
        assert_eq!(reply.status, status, "{name} {at}: {}", reply.json());
    }
    let restore = scene.restore(name, id, 1, 2).await;
    assert_eq!(restore.status, status, "{name}");
    let change = json!({"title":"Mine","expected_revision":2,"on_conflict":"merge"});
    let change = scene.ask("PUT", name, &path, change).await;
    assert_eq!(change.status, status, "{name}");
    let lists = ["".to_string(), "?scope=org".into(), "?scope=private".into()];
    for list in lists
        .into_iter()
        .chain(WORDS.map(|word| format!("?q={word}")))
    {
        let found = scene
            .read(name, &format!("{ARTIFACTS}{list}"))
            .await
            .is(200);
        assert!(
            !found.to_string().contains(id.as_str()),
            "{name} {list}: {found}"
        );
    }
    for file in files {
        assert!(!scene.opens(name, file).await, "{name}");
    }
    for (event, data) in scene.told(name, "0").await {
        let said = data.to_string();
        assert!(
            !WORDS.iter().any(|word| said.contains(word)),
            "{name}: {said}"
        );
        if said.contains(id.as_str()) {
            let known = ["artifact_access_changed", "artifact_deleted"];
            assert!(known.contains(&&*event), "{name}: {event} {said}");
        }
    }
    // Whoever is in the room it came from hears no more there.
    let stream = format!("/v1/rooms/{room}/events");
    if scene
        .read(name, &format!("/v1/rooms/{room}/history"))
        .await
        .status
        == 200
    {
        let mut events = scene.org.listen(&stream, scene.who(name), "0").await;
        let last = json!({"body":"That was all."});
        let said = format!("/v1/rooms/{room}/messages");
        scene
            .org
            .post(&said, scene.who("alice"), last)
            .await
            .is(201);
        loop {
            let frame = events.event().await.expect("the last message");
            assert!(
                !frame.data.to_string().contains(id.as_str()),
                "{name}: {frame:?}"
            );
            if frame.data["body"] == "That was all." {
                break;
            }
        }
    }
}

#[tokio::test]
async fn nothing_is_left_to_whom_it_was_taken_from() {
    let scene = Scene::memory().await;
    let shown = shown(&scene, "org").await;
    for name in ["bob", "bob-host", "erin", "dave", "machine"] {
        let read = scene.read(name, &format!("{ARTIFACTS}/{}", shown.id)).await;
        assert!(read.is(200).to_string().contains("herd"), "{name}");
        assert!(scene.opens(name, &shown.files[1]).await, "{name}");
    }
    scene
        .share("alice", &shown.id, "private", "view", &[])
        .await
        .is(200);
    for name in scene.names() {
        if !name.starts_with("alice") {
            nothing_is_left(&scene, &name, &shown, 403).await;
        }
    }
    // Its owner has it as it was.
    let own = scene
        .read("alice", &format!("{ARTIFACTS}/{}/revisions/1", shown.id))
        .await;
    assert_eq!(own.is(200)["version_label"], "first");
}

#[tokio::test]
async fn nothing_is_left_of_what_its_owner_deletes() {
    let disk = Disk::new();
    let scene = Scene::of(disk.open()).await;
    let shown = shown(&scene, "org").await;
    let path = format!("{ARTIFACTS}/{}", shown.id);
    assert_eq!(disk.files("media").len(), 4);
    let gone = scene.ask("DELETE", "alice-host", &path, Value::Null).await;
    assert_eq!(gone.is(200), json!({"ok":true,"artifact_id":shown.id}));
    for name in scene.names() {
        nothing_is_left(&scene, &name, &shown, 404).await;
        let again = scene.ask("DELETE", &name, &path, Value::Null).await;
        if name.starts_with("alice") {
            again.is(200);
        } else {
            again.refused(404, "artifact_not_found");
        }
        let told = scene.told(&name, "0").await.into_iter();
        let deleted: Vec<_> = told
            .filter(|(event, _)| event == "artifact_deleted")
            .collect();
        let [(_, data)] = &deleted[..] else {
            panic!("{name}: {deleted:?}");
        };
        assert_eq!(data["artifact_id"], shown.id);
        assert_eq!(data["deleted_by"], scene.who("alice").id);
        assert_eq!(data["room_id"], Value::Null);
    }
    assert_eq!(disk.files("media"), Vec::<std::path::PathBuf>::new());
    for row in scene.org.rows() {
        assert!(!WORDS.iter().any(|word| row.contains(word)), "{row}");
        assert!(
            !shown.files.iter().any(|file| row.contains(file)) || row.starts_with("audit_log"),
            "{row}"
        );
    }
}

/// Nobody hears of an artifact that they could never read, not even that it is gone.
#[tokio::test]
async fn the_end_of_an_artifact_is_told_to_those_who_could_read_it() {
    let scene = Scene::memory().await;
    let fields = json!({"content":"stripes","members":scene.members(&[("bob", "view")])});
    let id = scene.publish("alice", fields).await;
    scene
        .ask("DELETE", "alice", &format!("{ARTIFACTS}/{id}"), Value::Null)
        .await
        .is(200);
    for name in scene.names() {
        let told = scene.told(&name, "0").await;
        let heard = told.iter().filter(|(_, data)| data["artifact_id"] == id);
        let could = ["alice", "alice-host", "bob", "bob-host"].contains(&&*name);
        assert_eq!(heard.count(), usize::from(could), "{name}");
    }
}

#[tokio::test]
async fn a_front_desk_no_longer_answers_with_what_was_taken_from_its_group() {
    for ends in [false, true] {
        let scene = Scene::memory().await;
        let fields = json!({"scope":"group:engineering","content":"Look at the stripes."});
        let id = scene.publish("alice", fields).await;
        let desk = json!({"desk_id":"help","group_slug":"engineering","artifact_ids":[id],
            "owner_user_id":scene.who("carol").id});
        let user = json!({"user_id":scene.who("carol").id});
        let carol = scene.who("carol");
        scene
            .org
            .post("/v1/groups/engineering/members", carol, user)
            .await
            .is(200);
        scene.org.post("/v1/front-desk", carol, desk).await.is(201);
        let published = "SELECT count(*) FROM desk_publications";
        // One reader more is nothing to the desk.
        let more = scene.share(
            "alice",
            &id,
            "group:engineering",
            "edit",
            &[("erin", "view")],
        );
        more.await.is(200);
        assert_eq!(scene.org.look(published), 1);
        if ends {
            let path = format!("{ARTIFACTS}/{id}");
            scene
                .ask("DELETE", "alice", &path, Value::Null)
                .await
                .is(200);
        } else {
            scene
                .share("alice", &id, "private", "view", &[])
                .await
                .is(200);
        }
        assert_eq!(scene.org.look(published), 0);
    }
}
