use super::*;

fn address(file: &str) -> String {
    format!("/v1/media/{file}")
}

/// A payload with a file at each of five depths. One is in a field that nobody has heard of, one
/// in the name of a field, and one in the middle of a text.
fn deep(files: &[String]) -> Value {
    json!({
        "url": address(&files[0]),
        "chapters": [
            {"title": "Opening", "url": address(&files[1])},
            {"title": "Plans", "sections": [{"thumbnail_url": address(&files[2])}]},
        ],
        "wall_of_the_future": {"rows": [{"cells": [{"holds": {address(&files[3]): true}}]}]},
        "notes": {"text": [format!("Look ![here]({}) first.", address(&files[4]))]},
    })
}

#[tokio::test]
async fn a_file_anywhere_in_a_payload_goes_with_its_artifact() {
    let scene = Scene::memory().await;
    let mut files = Vec::new();
    for at in 0..7 {
        files.push(scene.upload("alice", format!("file {at}")).await);
    }
    let fields = json!({"artifact_kind":"podcast","media_id":files[5],"payload":deep(&files),
        "content":format!("With ![a picture]({})", address(&files[6])),
        "members":scene.members(&[("bob", "view"), ("dave", "view")])});
    let id = scene.publish("alice", fields).await;
    for file in &files {
        for name in ["alice", "alice-host", "bob", "bob-host", "dave"] {
            assert!(scene.opens(name, file).await, "{name}");
        }
        for name in ["erin", "carol", "machine"] {
            assert!(!scene.opens(name, file).await, "{name}");
        }
    }
    // An earlier version keeps its files, and they are for whoever reads the artifact.
    scene
        .change(
            "alice",
            &id,
            json!({"media_id":null,"payload":null,"content":"Text."}),
        )
        .await
        .is(200);
    for file in &files {
        assert!(scene.opens("bob", file).await);
    }
    scene
        .share("alice", &id, "private", "view", &[("erin", "view")])
        .await
        .is(200);
    for file in &files {
        assert!(scene.opens("erin", file).await);
        for name in ["bob", "bob-host", "dave", "carol"] {
            assert!(!scene.opens(name, file).await, "{name}");
        }
    }
}

#[tokio::test]
async fn nobody_opens_a_file_by_naming_it() {
    let scene = Scene::memory().await;
    let secret = scene.upload("alice", "a secret").await;
    let fields = json!({"payload":{"url":address(&secret)}});
    scene.publish("alice", fields).await;
    let own: Vec<String> = vec![scene.upload("erin", "her own").await; 5];
    let mine = json!({"title":"Mine","content":"-","scope":"org","payload":deep(&own)});
    let mine = scene
        .org
        .post(ARTIFACTS, scene.who("erin"), mine)
        .await
        .is(201);
    let path = format!("{ARTIFACTS}/{}", text(&mine["id"]));
    for depth in 0..5 {
        let mut files = own.clone();
        files[depth] = secret.clone();
        let new = json!({"title":"New","content":"-","scope":"org","payload":deep(&files)});
        let refused = scene.org.post(ARTIFACTS, scene.who("erin"), new).await;
        refused.refused(400, "media_not_readable");
        let change = json!({"payload":deep(&files),"expected_revision":1});
        let refused = scene.ask("PUT", "erin", &path, change).await;
        refused.refused(400, "media_not_readable");
    }
    // As a word it is only a word, and it opens nothing.
    let word = json!({"content":format!("I heard of {secret}"),"payload":{"said":secret}});
    scene.change("erin", &text(&mine["id"]), word).await.is(200);
    for name in ["erin", "bob", "carol"] {
        assert!(!scene.opens(name, &secret).await, "{name}");
    }
    // What another server or an example says is not about a file of this one.
    let texts = json!({"content":"-","payload":{"said":[
        "https://org-beta.example.test/v1/media/med_unknown", "GET /v1/media/med_example"]}});
    scene
        .change("erin", &text(&mine["id"]), texts)
        .await
        .is(200);
}

#[tokio::test]
async fn a_file_that_two_artifacts_show_outlives_the_first() {
    let disk = Disk::new();
    let scene = Scene::of(disk.open()).await;
    let file = scene.upload("alice", "a picture").await;
    let shows = |to: Value| json!({"payload":{"url":address(&file)},"members":to});
    let first = shows(scene.members(&[("bob", "view")]));
    let first = scene.publish("alice", first).await;
    let second = shows(scene.members(&[("erin", "view")]));
    let second = scene.publish("alice", second).await;
    assert_eq!(disk.files("media").len(), 1);

    scene
        .ask(
            "DELETE",
            "alice",
            &format!("{ARTIFACTS}/{first}"),
            Value::Null,
        )
        .await
        .is(200);
    for (name, opens) in [
        ("erin", true),
        ("alice", true),
        ("bob", false),
        ("frank", false),
    ] {
        assert_eq!(scene.opens(name, &file).await, opens, "{name}");
    }
    assert_eq!(disk.files("media").len(), 1);
    scene
        .ask(
            "DELETE",
            "alice",
            &format!("{ARTIFACTS}/{second}"),
            Value::Null,
        )
        .await
        .is(200);
    for name in ["alice", "erin", "bob"] {
        assert!(!scene.opens(name, &file).await, "{name}");
    }
    assert_eq!(disk.files("media"), Vec::<std::path::PathBuf>::new());
}

/// A file that no artifact shows yet is open to every member who has its ID. One that an artifact
/// has shown is not that again when the artifact is gone.
#[tokio::test]
async fn a_file_does_not_come_open_with_the_end_of_its_artifact() {
    let scene = Scene::memory().await;
    let file = scene.upload("alice", "a picture").await;
    assert!(scene.opens("frank", &file).await);
    // The same bytes from somebody else, who keeps them for that.
    assert_eq!(scene.upload("erin", "a picture").await, file);
    let id = scene.publish("alice", json!({"media_id":file})).await;
    assert!(!scene.opens("frank", &file).await);
    scene
        .ask("DELETE", "alice", &format!("{ARTIFACTS}/{id}"), Value::Null)
        .await
        .is(200);
    for (name, opens) in [
        ("erin", true),
        ("frank", false),
        ("bob", false),
        ("carol", false),
    ] {
        assert_eq!(scene.opens(name, &file).await, opens, "{name}");
    }
}

#[tokio::test]
async fn a_player_fetches_the_part_it_asks_for() {
    let scene = Scene::memory().await;
    // Longer than what the server reads of a file at a time.
    let bytes: Vec<u8> = (0..600_000_u32).map(|at| (at % 251) as u8).collect();
    let file = scene.upload("alice", bytes.clone()).await;
    let path = address(&file);
    let last = bytes.len() - 1;
    let whole = scene.read("alice", &path).await;
    let tag = whole.header("etag").to_string();
    for (range, from, to) in [
        ("bytes=0-1", 0, 1),
        ("bytes=0-", 0, last),
        ("bytes=300000-300009", 300_000, 300_009),
        ("bytes=262143-262144", 262_143, 262_144),
        ("bytes=599999-", last, last),
        ("bytes=599990-9999999", 599_990, last),
        ("bytes=-5", last - 4, last),
        ("bytes=-9999999", 0, last),
        ("Bytes= 7-9", 7, 9),
    ] {
        let ask = scene.org.ask("GET", &path, scene.who("alice"));
        let part = ask.header("range", range).send("").await;
        assert_eq!(part.status, 206, "{range}");
        let said = format!("bytes {from}-{to}/{}", bytes.len());
        assert_eq!(part.header("content-range"), said);
        assert_eq!(part.header("content-length"), (to - from + 1).to_string());
        assert_eq!(part.header("etag"), tag);
        assert_eq!(part.header("content-type"), "image/png");
        assert_eq!(part.header("cache-control"), whole.header("cache-control"));
        assert!(part.body == bytes[from..=to], "{range}");
    }
    for range in ["bytes=600000-", "bytes=600000-600001", "bytes=-0"] {
        let ask = scene.org.ask("GET", &path, scene.who("alice"));
        let none = ask.header("range", range).send("").await;
        none.refused(416, "range_not_satisfiable");
        assert_eq!(none.header("content-range"), "bytes */600000");
        assert_eq!(none.header("accept-ranges"), "bytes");
    }
    // What the server does not take for one range is answered with all of it.
    let other = "\"another\"";
    for headers in [
        &[][..],
        &[("range", "bytes=0-1,5-6")],
        &[("range", "bytes=5-1")],
        &[("range", "bytes=a-b")],
        &[("range", "bytes=-")],
        &[("range", "lines=0-1")],
        &[("range", "bytes=0-1"), ("if-range", other)],
        // It does not promise that every byte is the same.
        &[("range", "bytes=0-1"), ("if-range", &format!("W/{tag}"))],
        &[
            ("range", "bytes=0-1"),
            ("if-range", "Fri, 01 Jan 2100 00:00:00 GMT"),
        ],
    ] {
        let mut ask = scene.org.ask("GET", &path, scene.who("alice"));
        for (name, value) in headers {
            ask = ask.header(name, value);
        }
        let all = ask.send("").await;
        assert_eq!(all.status, 200, "{headers:?}");
        assert_eq!(all.header("accept-ranges"), "bytes");
        assert_eq!(all.header("content-range"), "");
        assert!(all.body == bytes, "{headers:?}");
    }
    let ask = scene.org.ask("GET", &path, scene.who("alice"));
    let ask = ask
        .header("range", "bytes=0-1")
        .header("if-none-match", &tag);
    assert_eq!(ask.send("").await.status, 304);
    // Only GET fetches a part.
    let ask = scene.org.ask("HEAD", &path, scene.who("alice"));
    let head = ask.header("range", "bytes=0-1").send("").await;
    assert_eq!((head.status, head.body.len()), (200, 0));
    assert_eq!(head.header("content-length"), "600000");
    assert_eq!(head.header("accept-ranges"), "bytes");
}

/// Alice's private artifact with a file in it, and one that she shares with erin, who may change it,
/// and bob, who may read it.
async fn both(scene: &Scene, fields: Value) -> (String, String) {
    let secret = scene.upload("alice", "a secret").await;
    let private = json!({ "payload": { "url": address(&secret) } });
    scene.publish("alice", private).await;
    let mut shared = json!({ "members": scene.members(&[("erin", "edit"), ("bob", "view")]) });
    merge(&mut shared, fields);
    let shared = scene.publish("alice", shared).await;
    is_closed(scene, &secret, "before").await;
    (secret, shared)
}

async fn is_closed(scene: &Scene, secret: &str, when: &str) {
    assert!(scene.opens("alice", secret).await);
    let mut open = Vec::new();
    for name in ["erin", "erin-host", "bob", "bob-host", "frank"] {
        if scene.opens(name, secret).await {
            open.push(name);
        }
    }
    assert!(open.is_empty(), "{when} it is open to {open:?}");
}

/// A text. Alice changes one line of it, and her Host sends all of it, as it does on main.
#[tokio::test]
async fn an_address_in_the_text_opens_nothing_when_somebody_else_changes_a_word() {
    let scene = Scene::memory().await;
    let (secret, shared) = both(&scene, json!({ "content": "One.\n\nTwo." })).await;
    let hers = format!("One.\n\nTwo.\n\n![x]({})", address(&secret));
    let changed = json!({ "content": hers });
    scene.change("erin", &shared, changed).await.is(200);
    is_closed(&scene, &secret, "after erin's change").await;
    let changed = json!({ "content": hers.replace("One", "Uno") });
    scene.change("alice", &shared, changed).await.is(200);
    is_closed(&scene, &secret, "after alice's change").await;
    // Where she wants them to have it, she takes it out and puts it in again.
    for content in ["Uno.\n\nTwo.", &hers] {
        let changed = json!({ "content": content });
        scene.change("alice", &shared, changed).await.is(200);
    }
    for name in ["erin", "bob"] {
        assert!(scene.opens(name, &secret).await, "{name}");
    }
}

/// The same text, brought back from before by alice.
#[tokio::test]
async fn an_address_in_the_text_opens_nothing_when_that_version_is_brought_back() {
    let scene = Scene::memory().await;
    let (secret, shared) = both(&scene, json!({ "content": "One." })).await;
    let hers = format!("One.\n\n![x]({})", address(&secret));
    let changed = json!({ "content": hers });
    scene.change("erin", &shared, changed).await.is(200);
    let changed = json!({ "content": "Three." });
    scene.change("erin", &shared, changed).await.is(200);
    scene.restore("alice", &shared, 2, 3).await.is(200);
    is_closed(&scene, &secret, "after alice brought it back").await;
}

/// Two changes at once: erin's has the address in it, and alice's was made before she saw that. And
/// what alice puts into it herself is open to whoever reads it, as before, also where the two meet.
#[tokio::test]
async fn what_somebody_puts_there_themselves_is_open_to_its_readers() {
    let scene = Scene::memory().await;
    let text = "One.\n\nTwo.\n\nThree.";
    let (secret, shared) = both(&scene, json!({ "content": text })).await;
    let hers = format!("{text}\n\n![x]({})", address(&secret));
    scene
        .change("erin", &shared, json!({ "content": hers }))
        .await
        .is(200);
    let picture = scene.upload("alice", "a picture").await;
    let other = text.replace("One.", &format!("![y]({})", address(&picture)));
    let path = format!("{ARTIFACTS}/{shared}");
    let late = json!({ "content": other, "expected_revision": 1, "on_conflict": "merge" });
    let made = scene.ask("PUT", "alice", &path, late).await.is(200);
    assert_eq!(made["merged_from"], json!([1, 2]), "{made}");
    for name in ["erin", "bob"] {
        assert!(scene.opens(name, &picture).await, "{name}");
    }
    is_closed(&scene, &secret, "after the two met").await;
    // One more that she puts into what stands there now, in the text and in the fields.
    let (one, two) = (
        scene.upload("alice", "one").await,
        scene.upload("alice", "two").await,
    );
    let content = format!(
        "{}\n\n![z]({})",
        made["content"].as_str().unwrap(),
        address(&one)
    );
    let fields = json!({ "content": content, "payload": { "url": address(&two) } });
    scene.change("alice", &shared, fields).await.is(200);
    for file in [&one, &two, &picture] {
        assert!(scene.opens("bob", file).await);
    }
    is_closed(&scene, &secret, "after she put two more there").await;
}
