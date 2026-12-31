//! What becomes of artifacts in the chats of an organization: the ones a message names, the ones
//! that are made for a chat, and the files they show.

use super::*;

/// A chat between Alice and Bob, and a room of more.
const CHAT: &str = "room-two";
const TEAM: &str = "room-team";

/// Alice's Host, with her agent in both.
async fn in_chats(name: &str) -> Scene {
    let scene = Scene::new(name).await;
    let org = &scene.org;
    org.person("carol", "member");
    org.in_group("usr-bob", "ops");
    org.chat(CHAT, ["usr-alice", "usr-bob"]);
    org.room(TEAM, &["usr-alice", "usr-bob", "usr-carol"], &[]);
    org.lets_in(CHAT, "usr-alice", HERS);
    for room in [CHAT, TEAM] {
        let path = format!("/orgs/org-alpha/rooms/{room}/join");
        done(
            scene
                .host
                .asks(Method::POST, &path, json!({ "session": HERS }))
                .await,
        );
    }
    scene
}

impl Scene {
    /// This one says something in a room that names an artifact.
    async fn says_with(&self, by: &str, room: &str, id: &str) -> Printed {
        let words = [
            "org",
            "room",
            "send",
            "--org",
            "org-alpha",
            "--room",
            room,
            "--text",
            "Look.",
        ];
        self.host
            .admin(by, &[&words[..], &["--artifact", id]].concat())
            .await
    }

    /// An artifact of Alice's there that is for these alone. Answers its id here and there.
    async fn is_for(&self, readers: &[&str]) -> (String, String) {
        let id = self.writes(HERS, "The plan.").await;
        let words = ["share", &id, "--org", "org-alpha"];
        let shared = self.artifact("", &[&words[..], readers].concat()).await;
        assert_eq!(shared.exit, 0, "{shared:?}");
        let there = shared.out["org_sync"]["org_artifact_id"]
            .as_str()
            .unwrap()
            .to_owned();
        (id, there)
    }

    fn said_there(&self, room: &str) -> usize {
        self.org
            .asked("POST", &format!("/v1/rooms/{room}/messages"))
    }

    /// What this person may do with it by its members alone.
    fn role_of(&self, person: &str, id: &str) -> Value {
        let sharing = self.org.shared(id);
        let mut members = sharing["members"].as_array().unwrap().iter();
        members
            .find(|member| member["user_id"] == person)
            .map_or(Value::Null, |one| one["role"].clone())
    }
}

/// Between two people a message opens the artifact it names to the other one. That is the owner's
/// to do. An agent names what the other one reads already, or asks its owner first.
#[tokio::test]
async fn an_agent_opens_nothing_to_anybody_by_naming_it() {
    let scene = in_chats("named-private").await;
    let (id, there) = scene.is_for(&["--scope", "private"]).await;
    for named in [&id, &there] {
        let refused = scene.says_with(HERS, CHAT, named).await;
        assert_eq!(refused.exit, 1, "{refused:?}");
        for word in [
            "usr-bob cannot read",
            "--with usr-bob:view",
            "Nothing was sent",
        ] {
            assert!(refused.err.contains(word), "{refused:?}");
        }
    }
    let path = format!("/orgs/org-alpha/rooms/{CHAT}/send");
    let asked = json!({ "text": "Look.", "artifacts": [id] });
    let refused = scene
        .host
        .agent_asks(HERS, Method::POST, &path, asked)
        .await;
    assert_eq!(
        (refused.0, &refused.1["error"]),
        (409, &json!("artifact_not_shared"))
    );
    assert_eq!(
        (scene.said_there(CHAT), scene.role_of("usr-bob", &there)),
        (0, Value::Null)
    );

    // A room of more people opens nothing, so there it may be named.
    let said = scene.says_with(HERS, TEAM, &id).await;
    assert_eq!(
        (said.exit, &said.out["message"]["artifacts"]),
        (0, &json!([there])),
        "{said:?}"
    );
    assert_eq!(scene.role_of("usr-bob", &there), Value::Null);

    // The owner opens it by saying so, themselves or as their agent.
    let said = scene.says_with("", CHAT, &id).await;
    assert_eq!(
        (said.exit, scene.role_of("usr-bob", &there)),
        (1, Value::Null),
        "a Host speaks as an agent: {said:?}"
    );
    let words = [
        "org",
        "room",
        "send",
        "--org",
        "org-alpha",
        "--room",
        CHAT,
        "--session",
        HERS,
    ];
    let more = ["--text", "Look.", "--artifact", &id];
    let said = scene.host.admin("", &[&words[..], &more].concat()).await;
    assert_eq!(
        (said.exit, scene.role_of("usr-bob", &there)),
        (0, json!("view")),
        "{said:?}"
    );
    let said = scene.says_with(HERS, CHAT, &id).await;
    assert_eq!(
        (said.exit, &said.out["message"]["artifacts"]),
        (0, &json!([there])),
        "{said:?}"
    );
}

#[tokio::test]
async fn what_the_other_one_reads_already_is_named_by_whom_ever() {
    let scene = in_chats("named-open").await;
    for readers in [
        &["--scope", "org"][..],
        &["--scope", "group:ops"],
        &["--with", "usr-bob:edit"],
        &["--room", CHAT],
    ] {
        let (_, there) = scene.is_for(readers).await;
        let said = scene.says_with(HERS, CHAT, &there).await;
        assert_eq!(
            (said.exit, &said.out["message"]["artifacts"]),
            (0, &json!([there])),
            "{said:?}"
        );
    }
    // Bob is not in every group, and what Carol reads he does not.
    for readers in [
        &["--scope", "group:sales"][..],
        &["--with", "usr-carol:view"],
    ] {
        let (_, there) = scene.is_for(readers).await;
        let refused = scene.says_with(HERS, CHAT, &there).await;
        assert!(
            refused.exit == 1 && refused.err.contains("usr-bob cannot read"),
            "{refused:?}"
        );
        assert_eq!(scene.role_of("usr-bob", &there), Value::Null);
    }
    // What is somebody else's is theirs to open, and no message of Alice's does it.
    let carols = scene
        .org
        .publish("usr-carol", "private", "The budget", "One.");
    scene
        .org
        .shares("usr-carol", &carols, "private", &[("usr-alice", "edit")]);
    let said = scene.says_with(HERS, CHAT, &carols).await;
    assert_eq!(
        (said.exit, scene.role_of("usr-bob", &carols)),
        (0, Value::Null),
        "{said:?}"
    );
    // One the agent cannot read is none.
    scene.org.room("room-other", &["usr-alice", "usr-bob"], &[]);
    let other = scene
        .org
        .publish("usr-bob", "room:room-other", "Theirs", "canary");
    for named in [&other[..], "art_nowhere"] {
        let refused = scene.says_with(HERS, CHAT, named).await;
        assert!(
            refused.exit == 1 && refused.err.contains("no such artifact"),
            "{refused:?}"
        );
    }
}

/// What is made in a chat between two people is for those two, whoever makes it.
#[tokio::test]
async fn what_is_made_in_a_chat_between_two_is_that_chats() {
    let scene = in_chats("named-made").await;
    let scope_of = |id: &str| scene.org.artifact(id).unwrap()["scope"].clone();
    for by in [HERS, ""] {
        let words = [
            "create",
            "--org",
            "org-alpha",
            "--title",
            "Days",
            "--content",
            "Monday.",
        ];
        let made = scene
            .artifact(by, &[&words[..], &["--room", CHAT]].concat())
            .await;
        assert_eq!(made.exit, 0, "{made:?}");
        let id = made.out["artifact"]["id"].as_str().unwrap().to_owned();
        assert_eq!(scope_of(&id), format!("room:{CHAT}"));
        // In a room of more it is told where it was made, and is for everybody.
        let made = scene
            .artifact(by, &[&words[..], &["--room", TEAM]].concat())
            .await;
        assert_eq!(made.out["artifact"]["scope"], "org", "{made:?}");
        assert_eq!(made.out["artifact"]["source_room_id"], TEAM);
    }
    // With its files, which are nobody else's either.
    let file = scene
        .stores(HERS, "talk.mp3", "audio/mpeg", b"ID3 a talk")
        .await;
    let talk = json!({ "url": format!("/media/{file}"), "file_name": "talk.mp3", "mime_type": "audio/mpeg" });
    let id = scene.publishes(HERS, "audio", talk).await;
    let shared = scene.artifact(HERS, &["share", &id, "--room", CHAT]).await;
    assert_eq!(shared.exit, 0, "{shared:?}");
    let there = shared.out["org_sync"]["org_artifact_id"].as_str().unwrap();
    assert_eq!(scope_of(there), format!("room:{CHAT}"));
    let media = scene.org.artifact(there).unwrap()["media_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(scene.org.room_of(&media).as_deref(), Some(CHAT));
    // So does the next recording of it.
    let file = scene
        .stores(HERS, "talk.mp3", "audio/mpeg", b"ID3 a longer talk")
        .await;
    let next = json!({ "payload_patch": { "url": format!("/media/{file}") } });
    scene.changes(HERS, &id, next).await;
    scene.stands(&id, "live", 2).await;
    let next = scene.org.artifact(there).unwrap()["media_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(next, media);
    assert_eq!(scene.org.room_of(&next).as_deref(), Some(CHAT));
}
