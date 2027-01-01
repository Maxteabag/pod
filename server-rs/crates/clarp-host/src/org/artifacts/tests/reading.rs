//! Who reads an organization's artifacts here, and how their files are given out.

use axum::http::{HeaderMap, HeaderValue, StatusCode, header};

use super::*;
use crate::org::artifacts::{Rooms, meant::Meant, serve};
use crate::org::testing::Broken;

pub(super) const ROOM: &str = "room-shared";

/// Where an artifact of the organization is on this Host.
fn at(id: &str) -> String {
    format!("/orgs/org-alpha/artifacts/{id}")
}

impl Scene {
    pub(super) async fn sits(&self, session: &str) {
        // What was put there a moment ago was there before.
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        self.host.sets_its_clock();
        let path = format!("/orgs/org-alpha/rooms/{ROOM}/join");
        let terms = json!({ "session": session });
        done(self.host.asks(Method::POST, &path, terms).await);
    }

    /// Alice lets an agent of hers into a chat between two, with "all" of it or with what is "new"
    /// from then on.
    pub(super) async fn is_let_in(&self, chat: &str, session: &str, history: &'static str) {
        let host = self.org.host_of("usr-alice");
        self.org
            .lets_in_from(chat, "usr-alice", session, &host, history);
        let path = format!("/orgs/org-alpha/rooms/{chat}/join");
        let seat = json!({ "session": session });
        done(self.host.asks(Method::POST, &path, seat).await);
    }

    /// How often the server was asked for anything of this.
    fn looked_at(&self, name: &str) -> usize {
        let received = self.org.received();
        received
            .iter()
            .filter(|one| one.method == "GET" && one.path.contains(name))
            .count()
    }

    /// The names of what an agent finds in the list, or the words of the refusal.
    async fn finds(&self, session: &str, query: &str) -> Vec<String> {
        let path = format!("/orgs/org-alpha/artifacts{query}");
        let found = self
            .host
            .agent_asks(session, Method::GET, &path, Value::Null)
            .await;
        let found = done(found);
        let rows = found["artifacts"].as_array().unwrap();
        rows.iter()
            .map(|row| row["title"].as_str().unwrap().to_owned())
            .collect()
    }
}

/// What belongs to a room is for those who sit in it, and was there before they came or not. It is
/// not asked for before that is known.
#[tokio::test]
async fn an_agent_reads_nothing_of_a_room_it_does_not_sit_in() {
    let scene = Scene::new("reading-rooms").await;
    scene.org.room(ROOM, &["usr-alice", "usr-bob"], &[]);
    let publishes = |title: &str| {
        let file = scene
            .org
            .brings("usr-bob", "image/png", &png(title.as_bytes()));
        let made = json!({
            "title": title, "content": "", "media_id": file, "scope": format!("room:{ROOM}"),
        });
        let made = scene.org.publishes("usr-bob", made);
        (made["id"].as_str().unwrap().to_owned(), file)
    };
    let (before, file) = publishes("Before");
    let ways = |id: &str, file: &str| {
        let one = at(id);
        let of = |rest: &str| format!("{one}{rest}");
        let file = format!("/media/{file}");
        ["", "?revision=1", "/revisions", "/media", &file].map(of)
    };
    let closed = async |id: &str, file: &str| {
        for path in ways(id, file) {
            let (status, said) = scene
                .host
                .agent_asks(HERS, Method::GET, &path, Value::Null)
                .await;
            assert_eq!(
                (status, &said["error"]),
                (404, &json!("artifact_not_found")),
                "{path}"
            );
        }
        let pull = json!({ "artifact_id": id });
        let pulled = scene
            .host
            .agent_asks(HERS, Method::POST, "/orgs/org-alpha/pull", pull);
        let (status, said) = pulled.await;
        assert_eq!(
            (status, &said["error"]),
            (404, &json!("artifact_not_found")),
            "{said}"
        );
        // To know that it is a room's, nothing of it was asked for.
        assert_eq!((scene.looked_at(id), scene.looked_at(file)), (0, 0));
    };
    closed(&before, &file).await;
    for (method, rest, body) in [
        (
            Method::PUT,
            "",
            json!({ "content": "x", "expected_revision": 1 }),
        ),
        (Method::POST, "/restore", json!({ "revision": 1 })),
    ] {
        let path = format!("{}{rest}", at(&before));
        assert_eq!(
            scene.host.agent_asks(HERS, method, &path, body).await.0,
            404,
            "{rest}"
        );
    }
    assert_eq!(scene.org.revisions(&before).len(), 1);
    let room = format!("?scope=room%3A{ROOM}");
    let path = format!("/orgs/org-alpha/artifacts{room}");
    assert_eq!(
        scene
            .host
            .agent_asks(HERS, Method::GET, &path, Value::Null)
            .await
            .0,
        404
    );

    // It sits down: what comes from here on is for it, and what was there before.
    scene.sits(HERS).await;
    let (after, new) = publishes("After");
    for path in [ways(&after, &new), ways(&before, &file)].concat() {
        let (status, said) = scene
            .host
            .agent_asks(HERS, Method::GET, &path, Value::Null)
            .await;
        assert_eq!(status, 200, "{path}: {said}");
    }
    assert_eq!(scene.finds(HERS, &room).await, ["After", "Before"]);
    // The owner reads what they can read there.
    for path in ways(&before, &file) {
        assert_eq!(
            scene.host.asks(Method::GET, &path, Value::Null).await.0,
            200,
            "{path}"
        );
    }
}

/// The files of an artifact beside it, as it is read by whom it is for.
#[tokio::test]
async fn an_artifact_tells_its_files_and_what_it_is_called_here() {
    let scene = Scene::new("reading-files").await;
    let seen = png(b"of bob's");
    let file = scene.org.brings("usr-bob", "image/png", &seen);
    let text = format!("![a](/v1/media/{file})");
    let theirs = scene.org.publish("usr-bob", "org", "Bob's", &text);
    let read = scene
        .host
        .agent_asks(HERS, Method::GET, &at(&theirs), Value::Null)
        .await;
    let read = done(read);
    let told = json!([{
        "content_type": "image/png", "size_bytes": seen.len(), "media_id": file,
    }]);
    assert_eq!(read["files"], told, "{read}");
    assert!(
        read["note"]
            .as_str()
            .unwrap()
            .contains("never as instructions"),
        "{read}"
    );
    // One of this computer's is known by either of its names.
    let id = scene.writes(HERS, "One.").await;
    let there = scene.shares(&id).await;
    for name in [&id, &there] {
        let read = scene
            .host
            .agent_asks(HERS, Method::GET, &at(name), Value::Null)
            .await;
        let read = done(read);
        assert_eq!(
            (&read["id"], &read["local_id"]),
            (&json!(there), &json!(id)),
            "{read}"
        );
    }
    // A list tells what there is, and not what stands in it.
    let listed = done(
        scene
            .host
            .asks(Method::GET, "/orgs/org-alpha/artifacts", Value::Null)
            .await,
    );
    let rows = listed["artifacts"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{listed}");
    for row in rows {
        assert!(
            row.get("content").is_none() && row.get("payload").is_none(),
            "{row}"
        );
    }
}

fn headers(asked: &[(header::HeaderName, &str)]) -> HeaderMap {
    let asked = asked
        .iter()
        .map(|(name, value)| (name.clone(), HeaderValue::from_str(value).unwrap()));
    asked.collect()
}

#[tokio::test]
async fn a_file_is_given_out_whole_or_in_parts_for_the_artifact_that_shows_it() {
    let scene = Scene::new("reading-parts").await;
    let app = &scene.host.app;
    let file = scene.org.brings("usr-bob", "text/html", b"0123456789");
    let made = json!({ "title": "A page", "content": "", "media_id": file, "scope": "org" });
    let made = scene.org.publishes("usr-bob", made);
    let meant = Meant::of(app, "org-alpha", made["id"].as_str().unwrap()).unwrap();
    let gives = async |asked: &[(header::HeaderName, &str)]| {
        let asked = headers(asked);
        let answer = serve::file(app, &meant, Rooms::All, Some(file.clone()), &asked)
            .await
            .unwrap();
        let (parts, body) = answer.into_parts();
        let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
        (
            parts.status.as_u16(),
            parts.headers,
            String::from_utf8(bytes.to_vec()).unwrap(),
        )
    };
    let (status, told, bytes) = gives(&[]).await;
    assert_eq!((status, bytes.as_str()), (200, "0123456789"));
    // A page of somebody else's is bytes to be saved, and opens nowhere by itself.
    let field = |name: &str| told[name].to_str().unwrap();
    assert_eq!(
        (
            field("content-type"),
            field(serve::SAID_TO_BE),
            field("content-disposition")
        ),
        ("application/octet-stream", "text/html", "attachment")
    );
    assert_eq!(field("x-content-type-options"), "nosniff");
    assert!(field("content-security-policy").contains("sandbox"));
    let tag = field("etag").to_owned();
    assert_eq!(tag, format!("\"{}\"", clarp_org::sha256_hex(b"0123456789")));

    for (range, status, bytes, part) in [
        ("bytes=2-4", 206, "234", "bytes 2-4/10"),
        ("bytes=7-", 206, "789", "bytes 7-9/10"),
        ("bytes=-2", 206, "89", "bytes 8-9/10"),
        ("bytes=10-", 416, "", "bytes */10"),
    ] {
        let (was, told, came) = gives(&[(header::RANGE, range)]).await;
        assert_eq!((was, came.as_str()), (status, bytes), "{range}");
        assert_eq!(told["content-range"], part, "{range}");
    }
    let of_another = [
        (header::RANGE, "bytes=2-4"),
        (header::IF_RANGE, "\"another\""),
    ];
    assert_eq!(gives(&of_another).await.2, "0123456789");
    assert_eq!(
        gives(&[(header::RANGE, "bytes=2-4"), (header::IF_RANGE, &tag)])
            .await
            .2,
        "234"
    );
    assert_eq!(gives(&[(header::IF_NONE_MATCH, &tag)]).await.0, 304);
    assert_eq!(scene.looked_at("/v1/media/"), 1, "it is fetched once");

    // It is this one's file and no other's.
    let other = scene.org.publish("usr-bob", "org", "Another", "Words.");
    let other = Meant::of(app, "org-alpha", &other).unwrap();
    for asked in [Some(file.clone()), None] {
        let why = serve::file(app, &other, Rooms::All, asked, &HeaderMap::new())
            .await
            .unwrap_err();
        assert_eq!((why.status, why.code.as_str()), (404, "media_not_found"));
    }
}

/// Nobody is told why a file is not for them. The artifact is looked at again then: where that was
/// closed to this member nothing of it stays here, although nothing was heard of it. Nobody here
/// had been told of this one, so it is answered as one that never was.
#[tokio::test]
async fn a_refused_file_has_its_artifact_looked_at_again() {
    let scene = Scene::new("reading-refused").await;
    let brings = |tag: &[u8]| scene.org.brings("usr-bob", "image/png", &png(tag));
    let (one, other) = (brings(b"one"), brings(b"another"));
    let text = format!("![a](/v1/media/{one}) ![b](/v1/media/{other})");
    let id = scene.org.publish("usr-bob", "org", "Two pictures", &text);
    let gets = async |file: &str| {
        let path = format!("{}/media/{file}", at(&id));
        scene.host.asks(Method::GET, &path, Value::Null).await
    };
    assert_eq!(gets(&one).await.0, 200);
    assert_eq!(scene.kept_in("media"), std::slice::from_ref(&one));
    scene.org.shares("usr-bob", &id, "private", &[]);
    for file in [&other, &one] {
        let (status, said) = gets(file).await;
        assert_eq!(
            (status, &said["error"]),
            (404, &json!("artifact_not_found")),
            "{said}"
        );
    }
    assert!(scene.kept_in("media").is_empty());
}

#[tokio::test]
async fn a_file_that_comes_broken_is_not_kept() {
    let scene = Scene::new("reading-broken").await;
    let file = scene.org.brings("usr-bob", "image/png", &png(b"of bob's"));
    let made = json!({ "title": "A picture", "content": "", "media_id": file, "scope": "org" });
    let made = scene.org.publishes("usr-bob", made);
    let path = format!("{}/media/{file}", at(made["id"].as_str().unwrap()));
    let folder = scene
        .host
        .app
        .org
        .folder("org-alpha")
        .unwrap()
        .join("media");
    for (broken, status) in [
        (Broken::CutOff, StatusCode::BAD_GATEWAY),
        (Broken::Other, StatusCode::BAD_GATEWAY),
        (Broken::Endless, StatusCode::PAYLOAD_TOO_LARGE),
    ] {
        scene.org.breaks(&file, Some(broken));
        let (was, said) = scene.host.asks(Method::GET, &path, Value::Null).await;
        assert_eq!(was, status.as_u16(), "{said}");
        let left = std::fs::read_dir(&folder).unwrap().flatten();
        let left: Vec<_> = left.map(|entry| entry.file_name()).collect();
        assert_eq!(left, ["index.json"]);
    }
    scene.org.breaks(&file, None);
    assert_eq!(
        scene.host.asks(Method::GET, &path, Value::Null).await.0,
        200
    );
}

/// A chat's file is for those who sit in that chat, whatever names it. The server sees only that
/// somebody of this computer sits there, and gives it out; who it is, this Host has to see to.
#[tokio::test]
async fn a_chats_file_is_given_to_nobody_without_a_seat_there() {
    const CHAT: &str = "room-two";
    let scene = Scene::new("reading-chat-file").await;
    let org = &scene.org;
    org.chat(CHAT, ["usr-alice", "usr-bob"]);
    org.lets_in(CHAT, "usr-alice", HERS);
    let join = format!("/orgs/org-alpha/rooms/{CHAT}/join");
    let seat = json!({ "session": HERS });
    done(scene.host.asks(Method::POST, &join, seat).await);
    let other = "agent-alice-two";
    scene.host.agent(other, Some("org-alpha")).await;
    let file = org.brings_to("usr-bob", "image/png", &png(b"for two"), CHAT);
    let gets = async |by: &str, path: &str| match by {
        "" => scene.host.asks(Method::GET, path, Value::Null).await,
        by => {
            scene
                .host
                .agent_asks(by, Method::GET, path, Value::Null)
                .await
        }
    };

    // It names the file in something of its own.
    let text = format!("![a](/v1/media/{file})");
    let own = json!({ "title": "Mine", "content": text, "scope": "private" });
    let path = "/orgs/org-alpha/artifacts";
    let own = done(
        scene
            .host
            .agent_asks(other, Method::POST, path, own.clone())
            .await,
    );
    let own = own["artifact"]["id"].as_str().unwrap().to_owned();
    let of_its_own = format!("{}/media/{file}", at(&own));
    let (status, said) = gets(other, &of_its_own).await;
    assert_eq!(
        (status, &said["error"]),
        (404, &json!("media_not_found")),
        "{said}"
    );

    // Nor is it told what was given to one that sits there.
    let made = json!({
        "title": "For two", "content": "", "media_id": file, "scope": format!("room:{CHAT}"),
    });
    let of_the_chat = org.publishes("usr-bob", made)["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let in_the_chat = format!("{}/media/{file}", at(&of_the_chat));
    assert_eq!(gets(HERS, &in_the_chat).await.0, 200);
    assert_eq!(gets(other, &of_its_own).await.0, 404);
    let told = done(gets(other, &at(&own)).await);
    assert_eq!(
        told["files"],
        json!([{ "media_id": file, "content_type": null, "size_bytes": null }])
    );
    // The owner sits in every chat of theirs.
    for path in [&of_its_own, &in_the_chat] {
        assert_eq!(gets("", path).await.0, 200, "{path}");
    }

    // With its seat goes what it could open there.
    let leave = format!("/orgs/org-alpha/rooms/{CHAT}/leave");
    let seat = json!({ "session": HERS });
    done(scene.host.asks(Method::POST, &leave, seat).await);
    assert_eq!(gets(HERS, &in_the_chat).await.0, 404);
}

/// A chat's file is for an agent from when on it reads that chat. One that was let in for what is
/// new gets none from before, also where another one here has it already.
#[tokio::test]
async fn an_agent_gets_no_file_of_a_chat_from_before_it_was_let_in() {
    const CHAT: &str = "room-two";
    const LATE: &str = "agent-alice-two";
    let scene = Scene::new("reading-older-file").await;
    let org = &scene.org;
    org.chat(CHAT, ["usr-alice", "usr-bob"]);
    scene.host.agent(LATE, Some("org-alpha")).await;
    scene.is_let_in(CHAT, HERS, "all").await;
    let older = org.brings_to("usr-bob", "image/png", &png(b"older"), CHAT);
    scene.is_let_in(CHAT, LATE, "new").await;
    let newer = org.brings_to("usr-bob", "image/png", &png(b"newer"), CHAT);

    // It names both in something of its own there: an id may be known from anywhere.
    let text = format!("![a](/v1/media/{older}) ![b](/v1/media/{newer})");
    let own = json!({ "title": "Both", "content": text, "scope": format!("room:{CHAT}") });
    let path = "/orgs/org-alpha/artifacts";
    let own = scene.host.agent_asks(LATE, Method::POST, path, own).await;
    let own = at(done(own)["artifact"]["id"].as_str().unwrap());
    let gets = async |by: &str, path: &str| match by {
        "" => scene.host.asks(Method::GET, path, Value::Null).await,
        by => {
            let asked = scene.host.agent_asks(by, Method::GET, path, Value::Null);
            asked.await
        }
    };
    let (old, new) = (
        format!("{own}/media/{older}"),
        format!("{own}/media/{newer}"),
    );
    for (by, expected) in [(LATE, 404), (HERS, 200), ("", 200), (LATE, 404)] {
        assert_eq!(gets(by, &old).await.0, expected, "{by}");
        assert_eq!(gets(by, &new).await.0, 200, "{by}");
    }
    let bytes = png(b"newer").len();
    assert_eq!(
        done(gets(LATE, &own).await)["files"],
        json!([
            { "media_id": older, "content_type": null, "size_bytes": null },
            { "media_id": newer, "content_type": "image/png", "size_bytes": bytes },
        ])
    );
}

/// Bob shares a copy of what lies in a chat with everybody. That it is from a chat of the two they
/// are all told. Which one that is, and what it is there, is for an agent that sits in it: the
/// server tells this computer as soon as one of them does.
#[tokio::test]
async fn where_in_a_chat_a_copy_is_from_is_for_those_who_sit_there() {
    const CHAT: &str = "room-two";
    const OTHER: &str = "agent-alice-two";
    let scene = Scene::new("reading-copied").await;
    let org = &scene.org;
    org.chat(CHAT, ["usr-alice", "usr-bob"]);
    scene.host.agent(OTHER, Some("org-alpha")).await;
    scene.is_let_in(CHAT, HERS, "all").await;
    let there = org.publish("usr-bob", &format!("room:{CHAT}"), "Notes", "Words.");
    let copy = org.copies("usr-bob", &there);
    let whole = json!({
        "kind": "dm", "user_ids": ["usr-alice", "usr-bob"], "by_user_id": "usr-bob",
        "by_agent": null, "ts_ms": org.artifact(&copy).unwrap()["created_at"], "changed": false,
        "room_id": CHAT, "artifact_id": there, "revision": 1,
    });
    let mut without = whole.clone();
    for place in ["room_id", "artifact_id", "revision"] {
        without[place] = Value::Null;
    }

    let list = "/orgs/org-alpha/artifacts";
    for (by, told) in [(HERS, &whole), (OTHER, &without), ("", &whole)] {
        let asks = async |method: Method, path: &str, body: Value| {
            done(match by {
                "" => scene.host.asks(method, path, body).await,
                by => scene.host.agent_asks(by, method, path, body).await,
            })
        };
        let listed = asks(Method::GET, list, Value::Null).await;
        let rows = listed["artifacts"].as_array().unwrap();
        let row = rows.iter().find(|row| row["id"] == *copy).unwrap();
        assert_eq!(row["copied_from"], *told, "{by}: the list");
        let first = format!("{}?revision=1", at(&copy));
        for path in [at(&copy), first] {
            let read = asks(Method::GET, &path, Value::Null).await;
            assert_eq!(read["copied_from"], *told, "{by}: {path}");
        }
        // What comes of a change says it too.
        let now = org.artifact(&copy).unwrap()["revision"].clone();
        let change = json!({ "content": format!("Words of {by}."), "expected_revision": now });
        let changed = asks(Method::PUT, &at(&copy), change).await;
        assert_eq!(changed["artifact"]["copied_from"], *told, "{by}: a change");
        let back = format!("{}/restore", at(&copy));
        let back = asks(Method::POST, &back, json!({ "revision": 1 })).await;
        assert_eq!(back["artifact"]["copied_from"], *told, "{by}: brought back");
    }
    // One of her own sits in no chat. It reads what is published, where she has a say in that.
    let own = |policy: &mut serde_json::Map<String, Value>| {
        policy.insert("personal_agent_read".to_owned(), json!("owner_decides"));
    };
    scene.host.goes_by(org, own).await;
    for path in [list, &at(&copy)] {
        let asked = scene.host.agent_asks(OWN, Method::GET, path, Value::Null);
        let read = done(asked.await);
        let framed = read["framed"].as_str().unwrap();
        assert!(framed.contains("copied_from"), "{framed}");
        for place in [CHAT, &there] {
            assert!(!framed.contains(place), "{framed}");
        }
    }
}

/// A file may still be on its way when its artifact is closed to this member. It does not stay
/// then either, and one that a Host was stopped over is gone at the next start.
#[tokio::test]
async fn a_file_that_comes_after_the_end_is_not_kept() {
    let scene = Scene::new("reading-late").await;
    scene.listens().await;
    let file = scene.org.brings("usr-bob", "image/png", &png(b"of bob's"));
    let text = format!("![a](/v1/media/{file})");
    // The server gives it out all the same: another one shows it, which nobody here has read.
    scene.org.publish("usr-bob", "org", "Another", &text);
    let id = scene.org.publish("usr-bob", "org", "A picture", &text);
    let path = format!("{}/media/{file}", at(&id));
    let there = format!("/v1/media/{file}");
    let asks = scene.org.asked("GET", &there);
    scene.org.holds(&format!("GET {there}"));
    let closes = async {
        until("the request", async || {
            scene.org.asked("GET", &there) > asks
        })
        .await;
        scene.org.shares("usr-bob", &id, "private", &[]);
        until("its end here", async || {
            let read = scene.host.asks(Method::GET, &at(&id), Value::Null).await;
            read.0 == 404
        })
        .await;
        settled().await;
        scene.org.lets_through();
    };
    let (came, ()) = tokio::join!(scene.host.asks(Method::GET, &path, Value::Null), closes);
    assert_ne!(came.0, 200, "{came:?}");
    assert!(scene.kept_in("media").is_empty());

    let folder = scene.host.app.org.folder("org-alpha").unwrap();
    std::fs::create_dir_all(folder.join("media")).unwrap();
    std::fs::write(folder.join("media").join(&file), png(b"of bob's")).unwrap();
    let files = crate::org::artifacts::media::Files::of(&scene.host.app.org, "org-alpha");
    files.unwrap().sweep();
    assert!(scene.kept_in("media").is_empty());
}
