//! Who reads an organization's artifacts here, and how their files are given out.

use axum::http::{HeaderMap, HeaderValue, StatusCode, header};

use super::*;
use crate::org::artifacts::{meant::Meant, serve};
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

/// What belongs to a chat is for those who sit in it, from the moment they sat down. It is not
/// asked for before that is known.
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

    // It sits down: what comes from here on is for it, and what was there before is not.
    scene.sits(HERS).await;
    let (after, new) = publishes("After");
    for path in ways(&after, &new) {
        let (status, said) = scene
            .host
            .agent_asks(HERS, Method::GET, &path, Value::Null)
            .await;
        assert_eq!(status, 200, "{path}: {said}");
    }
    closed(&before, &file).await;
    assert_eq!(scene.finds(HERS, &room).await, ["After"]);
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
        let answer = serve::file(app, &meant, Some(file.clone()), &headers(asked))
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
        let why = serve::file(app, &other, asked, &HeaderMap::new())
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
