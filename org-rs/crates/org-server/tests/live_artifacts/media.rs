use super::*;
use std::time::{Duration, SystemTime};

fn stored(id: &str) -> String {
    format!("{MEDIA}/{id}")
}

impl Org {
    pub(super) async fn fetch(&self, id: &str, who: &Person) -> Reply {
        let head = request("GET", &stored(id), who);
        self.ask(head.body(Body::empty()).unwrap()).await
    }
}

/// A body in pieces, whose length nobody declared.
fn pieces(count: usize, rest: usize) -> Body {
    const PIECE: &[u8] = &[7; 1024 * 1024];
    let whole = std::iter::repeat_n(Bytes::from_static(PIECE), count);
    let all = whole.chain((rest > 0).then(|| Bytes::from_static(&PIECE[..rest])));
    Body::from_stream(stream::iter(all.map(Ok::<_, Infallible>)))
}

#[tokio::test]
async fn bytes_come_back_as_they_went_in() {
    let org = Org::memory();
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    let bytes: Vec<u8> = (0..200_000u32).map(|n| (n * 31 % 256) as u8).collect();
    let sha256 = sha256_hex(&bytes);
    let up = org.upload(&alice, "image/png", bytes.clone()).await;
    let answer = up.json();
    assert_eq!(up.status, 201, "{answer}");
    let id = answer["media_id"].as_str().unwrap();
    assert_eq!(
        answer,
        json!({"media_id":id,"sha256":sha256,"size_bytes":200_000,"content_type":"image/png"})
    );

    let down = org.fetch(id, &bob).await;
    assert_eq!(down.status, 200);
    assert_eq!(down.body, bytes);
    let etag = format!("\"{sha256}\"");
    for (name, value) in [
        ("content-type", "image/png"),
        ("content-length", "200000"),
        ("etag", &etag),
        ("cache-control", "private, immutable"),
        ("x-content-type-options", "nosniff"),
    ] {
        assert_eq!(down.header(name), value, "{name}");
    }

    for known in [etag.clone(), format!("\"other\", W/{etag}")] {
        let head = request("GET", &stored(id), &bob).header("if-none-match", known);
        let same = org.ask(head.body(Body::empty()).unwrap()).await;
        assert_eq!((same.status, same.header("etag")), (304, etag.as_str()));
        assert!(same.body.is_empty());
    }
    let head = request("GET", &stored(id), &bob).header("if-none-match", "\"other\"");
    let new = org.ask(head.body(Body::empty()).unwrap()).await;
    assert_eq!((new.status, new.body.len()), (200, bytes.len()));
}

#[tokio::test]
async fn the_same_bytes_are_kept_once() {
    let disk = Disk::new();
    let org = disk.open();
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    let first = org.upload(&alice, "image/png", "picture").await;
    let again = org.upload(&bob, "image/png", "picture").await;
    // Whoever sends what is there already is not told so.
    assert_eq!((first.status, again.status), (201, 201));
    assert_eq!(first.json(), again.json());
    // What the bytes are taken for goes with the name, so that one cannot decide it for another.
    let other = org.upload(&bob, "text/plain", "picture").await.json();
    assert_eq!(other["sha256"], first.json()["sha256"]);
    assert_ne!(other["media_id"], first.json()["media_id"]);
    assert_eq!(other["content_type"], "text/plain");
    assert_eq!(disk.files().len(), 1);
    org.uploaded(&alice, "another picture").await;
    assert_eq!(disk.files().len(), 2);

    // Another server on the same data, and the same one after a restart.
    drop(org);
    let org = disk.open();
    let id = other["media_id"].as_str().unwrap();
    assert_eq!(org.fetch(id, &alice).await.body, "picture");
}

#[cfg(unix)]
#[tokio::test]
async fn files_are_open_to_the_server_alone() {
    use std::os::unix::fs::PermissionsExt;
    let disk = Disk::new();
    let org = disk.open();
    org.uploaded(&org.member("alice"), "picture").await;
    let file = &disk.files()[0];
    let mode = |path: &std::path::Path| path.metadata().unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(file), 0o600);
    assert_eq!(mode(file.parent().unwrap()), 0o700);
    assert_eq!(mode(&disk.0.join("media")), 0o700);
}

/// Sends a file that says how long it is, and of which nobody may read a byte.
async fn announced(org: &Org, who: &Person, length: u64) -> Reply {
    let head = request("POST", MEDIA, who).header("content-length", length);
    let unread = stream::once(async { panic!("it was read") });
    let unread = Body::from_stream(unread.map(|()| Ok::<Bytes, Infallible>(Bytes::new())));
    org.ask(head.body(unread).unwrap()).await
}

#[tokio::test]
async fn a_file_is_as_large_as_the_operator_allows() {
    const MOST: u64 = 3 * 1024 * 1024;
    let disk = Disk::new();
    let org = disk.open_with(|state| state.max_file_bytes = MOST);
    let alice = org.member("alice");
    let card = org.call("GET", "/v1/peers/self/card", &alice, json!({}), 200);
    assert_eq!(card.await["limits"]["media_bytes"], MOST);
    let reply = announced(&org, &alice, MOST + 1).await;
    reply.refused(413, "media_too_large");
    assert_eq!(reply.json()["max_bytes"], MOST);
    let reply = org.upload(&alice, "video/mp4", pieces(3, 1)).await;
    reply.refused(413, "media_too_large");
    assert_eq!((disk.files().len(), org.count("media_blobs")), (0, 0));

    let whole = org.upload(&alice, "video/mp4", pieces(3, 0)).await;
    assert_eq!(whole.status, 201);
    assert_eq!(whole.json()["size_bytes"], MOST);
    let id = whole.json()["media_id"].as_str().unwrap().to_string();
    assert_eq!(org.fetch(&id, &alice).await.body.len() as u64, MOST);
}

/// Otherwise the database could not be written any more, and nobody could say anything.
#[tokio::test]
async fn a_file_for_which_the_disk_has_no_room_is_refused() {
    let disk = Disk::new();
    let org = disk.open_with(|state| state.max_file_bytes = u64::MAX);
    let alice = org.member("alice");
    let reply = announced(&org, &alice, 1 << 60).await;
    reply.refused(507, "disk_low");
    assert_eq!(disk.files().len(), 0);
    org.uploaded(&alice, "a small one").await;
}

#[tokio::test]
async fn what_is_not_a_file_is_refused() {
    let org = Org::memory();
    let alice = org.member("alice");
    let guest = org.person("guest", Role::ExternalGuest, &[]);
    for (who, content_type, bytes, status, code) in [
        (&alice, "image/png", "", 400, "empty_media"),
        (&alice, "png", "x", 400, "invalid_content_type"),
        (&alice, "image/", "x", 400, "invalid_content_type"),
        (&alice, "image/p ng", "x", 400, "invalid_content_type"),
        (
            &alice,
            "multipart/form-data; boundary=x",
            "x",
            415,
            "raw_bytes_required",
        ),
        (
            &alice,
            "application/x-www-form-urlencoded",
            "x",
            415,
            "raw_bytes_required",
        ),
        (&guest, "image/png", "x", 403, "guest_forbidden"),
    ] {
        let reply = org.upload(who, content_type, bytes).await;
        reply.refused(status, code);
    }
    assert_eq!(org.count("media_blobs"), 0);
    let bare = request("POST", MEDIA, &alice).body(Body::from("x"));
    let bare = org.ask(bare.unwrap()).await;
    assert_eq!(bare.json()["content_type"], "application/octet-stream");
    let typed = org.upload(&alice, "text/csv; charset=utf-8", "a,b").await;
    assert_eq!(typed.json()["content_type"], "text/csv; charset=utf-8");
}

#[tokio::test]
async fn an_upload_that_does_not_finish_leaves_nothing() {
    let disk = Disk::new();
    let org = disk.open();
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    let torn = stream::iter([
        Ok(Bytes::from_static(b"half")),
        Err(std::io::Error::other("connection lost")),
    ]);
    let reply = org
        .upload(&alice, "image/png", Body::from_stream(torn))
        .await;
    reply.refused(400, "incomplete_upload");

    // Gone away in the middle, without an answer.
    let begun = stream::iter([Ok::<_, Infallible>(Bytes::from_static(b"half"))]);
    let hanging = Body::from_stream(begun.chain(stream::pending()));
    let upload = org.upload(&alice, "image/png", hanging);
    assert!(tokio::time::timeout(Duration::from_millis(300), upload)
        .await
        .is_err());

    let late = after(org.sign_out(&bob), "whole");
    assert_eq!(org.upload(&bob, "image/png", late).await.status, 401);
    assert_eq!(disk.files(), Vec::<PathBuf>::new());
    assert_eq!(org.count("media_blobs"), 0);
}

/// A server that was killed could not clear up after itself.
#[tokio::test]
async fn abandoned_uploads_are_cleared_at_the_start() {
    let disk = Disk::new();
    let org = disk.open();
    let alice = org.member("alice");
    let id = org.uploaded(&alice, "picture").await;
    let kept = disk.files();
    let part = |n: u128| {
        disk.0
            .join(format!("media/{}.part", uuid::Uuid::from_u128(n).simple()))
    };
    for n in [1, 2] {
        std::fs::write(part(n), "half").unwrap();
    }
    let long_ago = SystemTime::now() - Duration::from_secs(2 * 3600);
    let old = std::fs::File::options().write(true).open(part(1)).unwrap();
    old.set_modified(long_ago).unwrap();
    let file = std::fs::File::options().write(true).open(&kept[0]).unwrap();
    file.set_modified(long_ago).unwrap();

    // Another server may still be taking the newer one in.
    let org = disk.open();
    assert!(!part(1).exists() && part(2).exists() && kept[0].exists());
    assert_eq!(org.fetch(&id, &alice).await.body, "picture");
}

#[tokio::test]
async fn a_damaged_file_is_not_served_and_can_be_sent_again() {
    let disk = Disk::new();
    let org = disk.open();
    let alice = org.member("alice");
    let id = org.uploaded(&alice, "picture").await;
    let file = disk.files().remove(0);
    std::fs::write(&file, "pict").unwrap();
    assert_eq!(org.fetch(&id, &alice).await.status, 500);
    std::fs::remove_file(&file).unwrap();
    assert_eq!(org.fetch(&id, &alice).await.status, 500);
    assert_eq!(org.uploaded(&alice, "picture").await, id);
    assert_eq!(org.fetch(&id, &alice).await.body, "picture");
}

/// A file is read by those who may read an artifact that shows it, and by whoever sent it.
#[tokio::test]
async fn a_file_follows_the_artifacts_that_show_it() {
    let org = Org::memory();
    let alice = org.person("alice", Role::Member, &["team"]);
    let bob = org.person("bob", Role::Member, &["team"]);
    let other = org.member("other");
    let guest = org.person("guest", Role::ExternalGuest, &[]);
    let readers = |id: String| {
        let (org, people) = (&org, [&alice, &bob, &other, &guest]);
        async move {
            let mut may = Vec::new();
            for who in people {
                let reply = org.fetch(&id, who).await;
                if reply.status != 200 {
                    reply.refused(404, "media_not_found");
                }
                may.push(reply.status == 200);
            }
            may
        }
    };
    // Shown nowhere yet: whoever in the organization was given its name.
    let loose = org.uploaded(&alice, "loose").await;
    assert_eq!(readers(loose).await, [true, true, true, false]);

    for (scope, expected) in [
        ("private", [true, false, false, false]),
        ("group:team", [true, true, false, false]),
        ("org", [true, true, true, false]),
    ] {
        let whole = org.uploaded(&alice, &format!("whole {scope}")).await;
        let within = org.uploaded(&alice, &format!("within {scope}")).await;
        let text = format!("![plan](/v1/media/{within})");
        let artifact = org
            .publish(
                &alice,
                json!({"scope":scope,"content":text,"media_id":whole}),
            )
            .await;
        assert_eq!(artifact["media_id"], whole);
        for id in [&whole, &within] {
            assert_eq!(readers(id.clone()).await, expected, "{scope}");
        }
        // An older revision still shows it, and is read by the same people.
        let bare = json!({"content":"no picture","media_id":null});
        let bare = org.change(&alice, &artifact, bare).await;
        assert_eq!(bare["media_id"], Value::Null);
        for id in [&whole, &within] {
            assert_eq!(readers(id.clone()).await, expected, "{scope}");
        }
        org.grant(&alice, &artifact, &guest).await;
        assert_eq!(org.fetch(&whole, &guest).await.status, 200);
        assert_eq!(org.fetch(&within, &guest).await.status, 200);
    }

    // Whoever sent the same bytes has them already.
    let same = org.uploaded(&alice, "same").await;
    org.publish(&alice, json!({"scope":"private","media_id":same}))
        .await;
    assert_eq!(readers(same.clone()).await, [true, false, false, false]);
    assert_eq!(org.uploaded(&other, "same").await, same);
    assert_eq!(readers(same).await, [true, false, true, false]);
    for unknown in ["med_missing", "..%2F..%2Forg.db"] {
        org.fetch(unknown, &alice)
            .await
            .refused(404, "media_not_found");
    }
}

/// Somebody sends a file, deletes the artifact that showed it before, and then publishes the new
/// one. What they deleted takes along what was sent for it, and nothing that was sent since.
#[tokio::test]
async fn a_file_that_is_sent_again_outlives_the_artifact_that_showed_it() {
    let org = Org::memory();
    let alice = org.member("alice");
    let file = org.uploaded(&alice, "a picture").await;
    let with_file = || json!({"title":"Plan","media_id":file,"scope":"org"});
    let old = org.call("POST", ARTIFACTS, &alice, with_file(), 201).await;
    assert_eq!(org.uploaded(&alice, "a picture").await, file);
    let delete = async |artifact: &Value| {
        org.call("DELETE", &path_of(artifact), &alice, Value::Null, 200)
            .await
    };
    delete(&old).await;
    assert_eq!(org.fetch(&file, &alice).await.status, 200);

    let new = org.call("POST", ARTIFACTS, &alice, with_file(), 201).await;
    delete(&new).await;
    assert_eq!(org.fetch(&file, &alice).await.status, 404);
}

/// Whoever got no answer sends the file and the artifact once more. The artifact shows the file
/// already, so nothing would come later that shows what was sent again.
#[tokio::test]
async fn a_file_that_is_sent_again_for_nothing_new_goes_with_its_artifact() {
    let disk = Disk::new();
    let org = disk.open();
    let alice = org.member("alice");
    let goes_with = async |artifact: &Value| {
        let path = path_of(artifact);
        org.call("DELETE", &path, &alice, Value::Null, 200).await;
        assert_eq!((disk.files().len(), org.count("media_uploads")), (0, 0));
    };

    let file = org.uploaded(&alice, "a picture").await;
    let plan = json!({"title":"Plan","scope":"org","media_id":file,"client_artifact_id":"plan-1"});
    let made = org.call("POST", ARTIFACTS, &alice, plan.clone(), 201).await;
    org.uploaded(&alice, "a picture").await;
    org.call("POST", ARTIFACTS, &alice, plan, 200).await;
    goes_with(&made).await;

    for (on_conflict, status) in [(json!("merge"), 200), (Value::Null, 409)] {
        let made = org.publish(&alice, json!({})).await;
        let file = org.uploaded(&alice, "a picture").await;
        let change = json!({"media_id":file,"expected_revision":1,"on_conflict":on_conflict});
        let path = path_of(&made);
        org.call("PUT", &path, &alice, change.clone(), 200).await;
        org.uploaded(&alice, "a picture").await;
        org.call("PUT", &path, &alice, change, status).await;
        goes_with(&made).await;
    }
}

/// To show a file is to open it to the readers of the artifact.
#[tokio::test]
async fn a_file_is_shown_only_by_somebody_who_may_read_it() {
    let org = Org::memory();
    let (alice, bob) = (org.member("alice"), org.member("bob"));
    let secret = org.uploaded(&alice, "secret").await;
    org.publish(&alice, json!({"scope":"private","media_id":secret}))
        .await;
    let open = org.publish(&bob, json!({})).await;

    let body = json!({"title":"mine now","scope":"org","media_id":secret});
    let reply = org.call("POST", ARTIFACTS, &bob, body, 404).await;
    assert_eq!(reply["error"], "media_not_found");
    let body = json!({"media_id":secret,"expected_revision":1});
    let reply = org.call("PUT", &path_of(&open), &bob, body, 404).await;
    assert_eq!(reply["error"], "media_not_found");
    assert_eq!(org.get(&path_of(&open), &bob).await["revision"], 1);

    // In a text it is only text.
    let text = format!("/v1/media/{secret}");
    org.publish(&bob, json!({"content":text})).await;
    org.change(&bob, &open, json!({"content":text})).await;
    assert_eq!(org.fetch(&secret, &bob).await.status, 404);

    let body = json!({"title":"none","scope":"org","media_id":"med_missing"});
    let reply = org.call("POST", ARTIFACTS, &alice, body, 404).await;
    assert_eq!(reply["error"], "media_not_found");
}

#[tokio::test]
async fn an_artifact_can_be_just_a_file() {
    let org = Org::memory();
    let alice = org.member("alice");
    let picture = org.uploaded(&alice, "picture").await;
    let body = json!({"title":"Photo","scope":"org","media_id":picture});
    let artifact = org.call("POST", ARTIFACTS, &alice, body, 201).await;
    assert_eq!(artifact["content"], "");
    assert_eq!(artifact["content_type"], "image/png");
    assert_eq!(artifact["sha256"], sha256_hex(b"picture"));

    let clip = org.upload(&alice, "video/mp4", "clip").await.json();
    let changed = org
        .change(&alice, &artifact, json!({"media_id":clip["media_id"]}))
        .await;
    assert_eq!(changed["content_type"], "video/mp4");
    assert_eq!(changed["sha256"], clip["sha256"]);
    let renamed = org.change(&alice, &changed, json!({"title":"Clip"})).await;
    assert_eq!(renamed["sha256"], clip["sha256"]);
    assert_eq!(renamed["media_id"], clip["media_id"]);
    let first = org
        .get(&format!("{}/revisions/1", path_of(&artifact)), &alice)
        .await;
    assert_eq!(first, artifact);

    // With a text of its own it is that text, and shows the file beside it.
    let text = json!({"content":"See the clip.","content_type":"text/markdown"});
    let text = org.change(&alice, &renamed, text).await;
    assert_eq!(text["sha256"], sha256_hex(b"See the clip."));
    assert_eq!(text["media_id"], clip["media_id"]);
    let kept = org
        .publish(&alice, json!({"media_id":clip["media_id"],"content":"x"}))
        .await;
    assert_eq!(kept["content_type"], "text/markdown");

    let nothing = json!({"title":"Nothing","scope":"org"});
    let reply = org.call("POST", ARTIFACTS, &alice, nothing, 400).await;
    assert_eq!(reply["error"], "missing_content");
    let emptied = json!({"media_id":null,"expected_revision":1});
    let photo = json!({"title":"Photo","scope":"org","media_id":picture});
    let photo = org.call("POST", ARTIFACTS, &alice, photo, 201).await;
    let reply = org
        .call("PUT", &path_of(&photo), &alice, emptied, 400)
        .await;
    assert_eq!(reply["error"], "missing_content");
    let blank = json!({"media_id":null,"content":""});
    let blank = org.change(&alice, &photo, blank).await;
    assert_eq!(blank["content_type"], "text/markdown");
    assert_eq!(blank["sha256"], sha256_hex(b""));
}
