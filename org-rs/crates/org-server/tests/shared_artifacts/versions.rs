use super::*;

#[tokio::test]
async fn an_earlier_version_comes_back_whole_as_a_new_one() {
    let scene = Scene::memory().await;
    let mut files = Vec::new();
    for at in 0..6 {
        files.push(scene.upload("alice", format!("part {at}")).await);
    }
    let version = |own: &[String], label: &str| {
        json!({"title":format!("{TITLE} {label}"),"summary":label,"media_id":own[0],
            "version_label":label,"artifact_kind":"podcast","content_type":"audio/mpeg",
            "payload":{"chapters":[{"url":format!("/v1/media/{}", own[1])}],"extra":{"label":label}}})
    };
    let mut fields = version(&files[..2], "v1");
    merge(
        &mut fields,
        json!({"members":scene.members(&[("bob", "edit"), ("erin", "view")])}),
    );
    let id = scene.publish("alice", fields).await;
    let path = format!("{ARTIFACTS}/{id}");
    scene
        .change("alice", &id, version(&files[2..4], "v2"))
        .await
        .is(200);
    let text_only = json!({"media_id":null,"payload":null,"version_label":null,"content":"words",
        "content_type":"text/plain","artifact_kind":"document"});
    scene.change("alice", &id, text_only).await.is(200);
    scene
        .change("alice", &id, version(&files[4..], "v4"))
        .await
        .is(200);
    let history = |reader: &'static str| scene.read(reader, &path);
    let first = scene
        .read("erin", &format!("{path}/revisions/1"))
        .await
        .is(200);
    let before = scene.org.rows();

    let restored = scene.restore("bob", &id, 1, 4).await;
    assert_eq!(restored.header("etag"), "\"5\"");
    let restored = restored.is(200);
    assert_eq!(restored, history("bob").await.is(200));
    let said = [
        "title",
        "summary",
        "version_label",
        "artifact_kind",
        "content_type",
        "content",
        "media_id",
        "size_bytes",
        "sha256",
        "payload",
    ];
    for field in said {
        assert_eq!(restored[field], first[field], "{field}");
    }
    assert_eq!(restored["revision"], 5);
    assert_eq!(restored["restored_from"], 1);
    assert_eq!(restored["updated_by"], scene.who("bob").id);
    // All that was there still is, and each file of the old version opens for who may only look.
    let is_history = |row: &&String| row.starts_with("artifact_revisions:");
    let after = scene.org.rows();
    assert_eq!(
        before
            .iter()
            .filter(is_history)
            .filter(|row| !after.contains(*row))
            .count(),
        0
    );
    assert_eq!(
        after.iter().filter(is_history).count(),
        before.iter().filter(is_history).count() + 1
    );
    for file in &files {
        assert!(scene.opens("erin", file).await);
    }
    scene
        .restore("erin", &id, 2, 5)
        .await
        .refused(403, "forbidden");
    // A version of another kind, too.
    let words = scene.restore("alice-host", &id, 3, 5).await.is(200);
    assert_eq!(
        (&words["content"], &words["media_id"]),
        (&json!("words"), &Value::Null)
    );
    assert_eq!(words["artifact_kind"], "document");
}

#[tokio::test]
async fn of_two_who_restore_at_once_one_is_told_to_look_again() {
    let scene = Scene::memory().await;
    let fields = json!({"content":"one","members":scene.members(&[("bob", "edit")])});
    let id = scene.publish("alice", fields).await;
    scene
        .change("alice", &id, json!({"content":"two"}))
        .await
        .is(200);
    scene
        .change("alice", &id, json!({"content":"three"}))
        .await
        .is(200);
    let (one, other) = tokio::join!(
        scene.restore("alice", &id, 1, 3),
        scene.restore("bob", &id, 2, 3)
    );
    let (won, lost) = if one.status == 200 {
        (one, other)
    } else {
        (other, one)
    };
    assert_eq!(won.is(200)["revision"], 4);
    lost.refused(409, "revision_conflict");
    assert_eq!(lost.json()["current_revision"], 4);
    let rows = "SELECT count(*) FROM artifact_revisions";
    assert_eq!(scene.org.look(rows), 4);
}

#[tokio::test]
async fn what_is_put_together_is_one_version_by_whoever_came_last() {
    let scene = Scene::memory().await;
    let fields = json!({"content":"a\nb\nc\n","members":scene.members(&[("bob", "edit")]),
        "artifact_kind":"document","payload":{"tags":["x"]}});
    let id = scene.publish("alice", fields).await;
    let path = format!("{ARTIFACTS}/{id}");
    scene
        .change(
            "bob",
            &id,
            json!({"content":"a\nb\nC\n","payload":{"tags":["x"],"by":"bob"}}),
        )
        .await
        .is(200);
    let put = |name: &'static str, seen: u64, fields: Value| {
        let mut body = json!({"on_conflict":"merge","expected_revision":seen});
        merge(&mut body, fields);
        scene.ask("PUT", name, &path, body)
    };
    let merged = put("alice", 1, json!({"content":"A\nb\nc\n","title":"Stripes"}))
        .await
        .is(200);
    assert_eq!(merged["merged_from"], json!([1, 2]));
    assert_eq!(merged["content"], "A\nb\nC\n");
    assert_eq!(merged["payload"], json!({"tags":["x"],"by":"bob"}));
    assert_eq!(
        (&merged["title"], &merged["updated_by"]),
        (&json!("Stripes"), &json!(scene.who("alice").id))
    );
    // What each of them wrote is still there, as they wrote it.
    let second = scene
        .read("bob", &format!("{path}/revisions/2"))
        .await
        .is(200);
    assert_eq!(second["content"], "a\nb\nC\n");

    // Whoever brings nothing new gets what there is, and no version is made of it.
    let same = put("bob", 1, json!({"content":"A\nb\nc\n"})).await.is(200);
    assert_eq!(
        (&same["revision"], &same["merged_from"]),
        (&json!(3), &json!([1, 3]))
    );
    let rows = "SELECT count(*) FROM artifact_revisions";
    assert_eq!(scene.org.look(rows), 3);

    // Nothing is stored of what cannot be put together, and there is nothing to put it together
    // with where nobody ever saw such a version.
    let refused = put("bob", 1, json!({"content":"A!\nb\nc\n","title":"Hooves"})).await;
    refused.refused(409, "revision_conflict");
    assert_eq!(refused.json()["conflicts"], json!(["title", "content"]));
    let refused = put("bob", 9, json!({"content":"d\n"})).await;
    refused.refused(409, "revision_conflict");
    assert_eq!(refused.json().get("conflicts"), None);
    assert_eq!(scene.org.look(rows), 3);
    let odd = json!({"content":"d\n","expected_revision":3,"on_conflict":"mine"});
    scene
        .ask("PUT", "bob", &path, odd)
        .await
        .refused(400, "invalid_on_conflict");
}

#[tokio::test]
async fn what_an_artifact_is_said_to_be_has_its_limits() {
    let scene = Scene::memory().await;
    let id = scene.publish("alice", json!({"content":"stripes"})).await;
    let path = format!("{ARTIFACTS}/{id}");
    let long = |chars: usize| "å".repeat(chars);
    let half = 512 * 1024;
    for (fields, status, code) in [
        (json!({"artifact_kind":""}), 400, "invalid_artifact_kind"),
        (
            json!({"artifact_kind":long(65)}),
            400,
            "invalid_artifact_kind",
        ),
        (
            json!({"artifact_kind":"call_transcript"}),
            400,
            "invalid_artifact_kind",
        ),
        (
            json!({"version_label":long(41)}),
            400,
            "invalid_version_label",
        ),
        (
            json!({"version_label":"v\u{202e}1"}),
            400,
            "invalid_version_label",
        ),
        (
            json!({"updated_by_agent":long(81)}),
            400,
            "invalid_agent_name",
        ),
        (
            json!({"updated_by_agent":"agent\nalice"}),
            400,
            "invalid_agent_name",
        ),
        (json!({"payload":["not", "fields"]}), 400, "invalid_payload"),
        (json!({"payload":"text"}), 400, "invalid_payload"),
        // These are in every list, and an "å" has two bytes.
        (
            json!({"payload":{"rows":long(half)}}),
            413,
            "payload_too_large",
        ),
        (
            json!({"title":long(half / 2),"summary":long(half / 2 + 1)}),
            413,
            "payload_too_large",
        ),
        (
            json!({"content_type":format!("text/{}", long(half))}),
            413,
            "payload_too_large",
        ),
    ] {
        let mut new = json!({"title":"New","content":"-","scope":"private"});
        merge(&mut new, fields.clone());
        scene
            .ask("POST", "alice-host", ARTIFACTS, new)
            .await
            .refused(status, code);
        let mut change = json!({"content":"other","expected_revision":1});
        merge(&mut change, fields);
        scene
            .ask("PUT", "alice-host", &path, change)
            .await
            .refused(status, code);
    }
    // Every character counts as one, and an empty label is none.
    let most = json!({"content":"other","artifact_kind":long(64),"version_label":long(40),
        "updated_by_agent":long(80)});
    let most = scene.change("alice-host", &id, most).await.is(200);
    assert_eq!(most["version_label"], long(40));
    let none = json!({"version_label":" ","payload":{}});
    let none = scene.change("alice", &id, none).await.is(200);
    assert_eq!(
        (&none["version_label"], &none["payload"]),
        (&Value::Null, &json!({}))
    );
    // An agent of hers wrote the last one, and this one she wrote herself.
    assert_eq!(none["updated_by_agent"], Value::Null);
    let most = json!({"title":long(half / 2),"summary":long(half / 2 - 20),
        "payload":{"rows":long(half - 10)}});
    scene.change("alice", &id, most).await.is(200);
    // What is not JSON is told in the same form as everything else.
    let ask = scene.org.ask("POST", ARTIFACTS, scene.who("alice"));
    let odd = ask
        .header("content-type", "application/json")
        .send("{\"title\":")
        .await;
    odd.refused(400, "invalid_json");
    let odd = json!({"title":"New","scope":"private","content":7});
    scene
        .ask("POST", "alice", ARTIFACTS, odd)
        .await
        .refused(422, "invalid_json");
}

/// What the owner of an artifact sends to somebody in a direct message, the other can open.
#[tokio::test]
async fn an_artifact_goes_along_with_the_message_of_its_owner() {
    let scene = Scene::memory().await;
    let opened = json!({"user_id":scene.who("bob").id});
    let dm = scene
        .org
        .post("/v1/dms", scene.who("alice"), opened)
        .await
        .json();
    let messages = format!("/v1/rooms/{}/messages", text(&dm["room_id"]));
    let send = |name: &'static str, id: &str, more: Value| {
        let mut body = json!({"body":"Look","artifacts":[id]});
        merge(&mut body, more);
        scene.ask("POST", name, &messages, body)
    };
    let sharing = |id: &str| format!("{ARTIFACTS}/{id}/sharing");
    let mine = scene.publish("alice", json!({"content":"stripes"})).await;
    send("alice", &mine, json!({"client_message_id":"one"}))
        .await
        .is(201);
    let read = scene.read("bob", &sharing(&mine)).await.is(200);
    assert_eq!(
        (&read["my_role"], &read["sharing_revision"]),
        (&json!("view"), &json!(2))
    );
    // Taken back, it does not come again with the same message, but with a new one.
    scene
        .share("alice", &mine, "private", "view", &[])
        .await
        .is(200);
    send("alice", &mine, json!({"client_message_id":"one"}))
        .await
        .is(200);
    scene
        .read("bob", &sharing(&mine))
        .await
        .refused(403, "forbidden");
    send("alice", &mine, json!({})).await.is(201);
    scene.read("bob", &sharing(&mine)).await.is(200);

    // Whoever can do more keeps it, and whoever can read it already is given nothing.
    let to_edit = json!({"content":"stripes","members":scene.members(&[("bob", "edit")])});
    let to_edit = scene.publish("alice", to_edit).await;
    let of_all = scene
        .publish("alice", json!({"content":"stripes","scope":"org"}))
        .await;
    for id in [&to_edit, &of_all] {
        send("alice", id, json!({})).await.is(201);
        let read = scene.read("bob", &sharing(id)).await.is(200);
        assert_eq!(
            (&read["my_role"], &read["sharing_revision"]),
            (&json!("edit"), &json!(1))
        );
    }
    // What somebody else made is not hers to give, and an agent gives nothing.
    let erins = json!({"content":"stripes","members":scene.members(&[("alice", "edit")])});
    let erins = scene.publish("erin", erins).await;
    send("alice", &erins, json!({})).await.is(201);
    scene
        .read("bob", &sharing(&erins))
        .await
        .refused(403, "forbidden");
    let host = scene.who("alice-host");
    let seat = format!("/v1/rooms/{}/agents", text(&dm["room_id"]));
    let seated = json!({"host_id":host.device,"agent_name":"agent-alice"});
    scene
        .org
        .post(&seat, scene.who("alice"), seated)
        .await
        .is(201);
    let own = scene.publish("alice", json!({"content":"stripes"})).await;
    send("alice-host", &own, json!({"from_agent":"agent-alice"}))
        .await
        .is(201);
    scene
        .read("bob", &sharing(&own))
        .await
        .refused(403, "forbidden");
}

/// What was made in a direct message goes for good when whoever made it says so, with its files.
#[tokio::test]
async fn what_one_of_two_made_between_them_only_they_can_delete() {
    let disk = Disk::new();
    let scene = Scene::of(disk.open()).await;
    let opened = json!({"user_id":scene.who("bob").id});
    let dm = scene
        .org
        .post("/v1/dms", scene.who("alice"), opened)
        .await
        .json();
    let room = text(&dm["room_id"]);
    let upload = format!("/v1/media?room_id={room}");
    let mut files = Vec::new();
    for at in 0..3 {
        files.push(
            scene
                .upload_to("alice", &upload, format!("stripes {at}"))
                .await,
        );
    }
    let shows = |own: &[String]| {
        json!({"scope":format!("room:{room}"),"content":"stripes","media_id":own[0],
            "payload":{"url":format!("/v1/media/{}", own[1])}})
    };
    let one = scene.publish("alice", shows(&files[..2])).await;
    let other = scene.publish("alice", shows(&files[1..])).await;
    let path = |id: &str| format!("{ARTIFACTS}/{id}");
    let changed = scene
        .change("bob", &one, json!({"content":"stripes and a herd"}))
        .await
        .is(200);
    assert_eq!(changed["sharing"]["my_role"], "edit");
    scene.restore("bob", &one, 1, 2).await.is(200);
    for name in ["bob", "carol", "alice-host"] {
        let refused = scene.ask("DELETE", name, &path(&one), Value::Null).await;
        let expected = if name == "bob" {
            "not_artifact_owner"
        } else {
            "room_forbidden"
        };
        refused.refused(403, expected);
    }
    scene
        .ask("DELETE", "alice", &path(&one), Value::Null)
        .await
        .is(200);
    scene
        .read("bob", &path(&one))
        .await
        .refused(404, "artifact_not_found");
    for (file, there) in files.iter().zip([false, true, true]) {
        let status = scene.read("bob", &format!("/v1/media/{file}")).await.status;
        assert_eq!(status, if there { 200 } else { 404 });
    }
    assert_eq!(disk.files("media").len(), 2);
    let told = scene.told("bob", "0").await.into_iter();
    let gone: Vec<_> = told
        .filter(|(event, _)| event == "artifact_deleted")
        .collect();
    assert_eq!(gone.len(), 1);
    assert_eq!(gone[0].1["room_id"], json!(room));
    let told = scene.told("carol", "0").await;
    assert!(!told
        .iter()
        .any(|(_, data)| data["artifact_id"] == one || data["artifact_id"] == other));
}

/// Each of the two is small enough, and nobody could read or send again what would come of both.
#[tokio::test]
async fn what_is_too_large_together_is_not_put_together() {
    let scene = Scene::memory().await;
    let long = |bytes: usize| "x".repeat(bytes);
    let (text, field) = (long(2_200_000), long(600_000));
    for (bobs, alices, conflict) in [
        (
            json!({"content":format!("a\n{text}\n")}),
            json!({"content":format!("{text}\na\n")}),
            "content",
        ),
        (
            json!({"payload":{"n":1,"bob":field}}),
            json!({"payload":{"n":1,"alice":field}}),
            "payload",
        ),
    ] {
        let fields = json!({"content":"a\n","payload":{"n":1},
            "members":scene.members(&[("bob", "edit")])});
        let id = scene.publish("alice", fields).await;
        scene.change("bob", &id, bobs).await.is(200);
        let mut body = json!({"on_conflict":"merge","expected_revision":1});
        merge(&mut body, alices);
        let path = format!("{ARTIFACTS}/{id}");
        let refused = scene.ask("PUT", "alice", &path, body).await;
        refused.refused(409, "revision_conflict");
        assert_eq!(refused.json()["conflicts"], json!([conflict]));
    }
}
