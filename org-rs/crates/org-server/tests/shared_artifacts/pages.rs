//! The list of artifacts in parts, and without what is large in it.
use super::*;
use futures_util::StreamExt;
use std::collections::BTreeSet;

/// As much as a Host reads of one answer. Of one that is larger it knows nothing.
const READABLE: usize = 16 * 1024 * 1024;

fn ids(rows: &[Value]) -> Vec<String> {
    rows.iter().map(|row| text(&row["id"])).collect()
}

impl Scene {
    /// A list as it is without being asked for in parts.
    async fn whole(&self, name: &str, list: &str) -> Vec<Value> {
        let whole = self.read(name, list).await.is(200);
        whole["artifacts"].as_array().unwrap().clone()
    }

    /// The same list, at most so many rows at a time.
    async fn pages(&self, name: &str, list: &str, limit: usize) -> Vec<Vec<Value>> {
        let mut pages = Vec::new();
        let mut from = String::new();
        loop {
            let path = format!("{list}&limit={limit}{from}");
            let reply = self.read(name, &path).await;
            let page = reply.is(200);
            let rows = page["artifacts"].as_array().unwrap().clone();
            let is_whole = rows.len() <= limit && reply.body.len() <= READABLE;
            assert!(is_whole, "{name} at {path}: {} bytes", reply.body.len());
            let next = page["next"].as_str();
            let more = (&page["has_more"], rows.is_empty());
            let expected = (&json!(next.is_some()), next.is_none() && rows.is_empty());
            assert_eq!(more, expected, "{name} at {path}");
            pages.push(rows);
            let Some(next) = next else { return pages };
            from = format!("&before={next}");
            assert!(pages.len() < 100, "{name} at {list}: it has no end");
        }
    }
}

/// None of those that were made in one moment is lost between two pages, and no page says that
/// there is something that its reader may not see.
#[tokio::test]
async fn the_pages_of_a_list_are_all_of_it() {
    let scene = Scene::memory().await;
    let (alice, bob) = (scene.who("alice"), scene.who("bob"));
    let dm = scene.org.post("/v1/dms", alice, json!({"user_id":bob.id}));
    let room = format!("room:{}", text(&dm.await.is(201)["room_id"]));
    for (n, scope) in [
        "private",
        "org",
        &room,
        "group:engineering",
        "private",
        "org",
        &room,
        "org",
        "private",
        &room,
        "group:engineering",
    ]
    .into_iter()
    .enumerate()
    {
        let kind = ["report", "podcast"][n % 2];
        let mut fields = json!({"scope":scope,"artifact_kind":kind,"payload":{"n":n}});
        if n == 8 {
            fields["members"] = scene.members(&[("dave", "view"), ("erin", "view")]);
        }
        scene.publish("alice", fields).await;
    }
    // Four and four of them in one moment.
    let moments = "UPDATE artifacts SET created_at =
        (SELECT max(created_at) FROM artifacts) + rowid / 4";
    scene.org.sql(moments);

    let mut seen = BTreeSet::new();
    let own = format!("{ARTIFACTS}?scope={room}");
    for name in [
        "alice",
        "alice-host",
        "bob",
        "erin",
        "carol",
        "dave",
        "machine",
    ] {
        let mut lists = vec![
            format!("{ARTIFACTS}?"),
            format!("{ARTIFACTS}?scope=org&payload=none"),
            format!("{ARTIFACTS}?q=zebra&kind=report"),
        ];
        if ["alice", "bob"].contains(&name) {
            lists.push(own.clone());
        }
        for list in lists {
            let whole = scene.whole(name, &list).await;
            seen.insert(whole.len());
            for limit in [1, 2, 3, 200] {
                let pages = scene.pages(name, &list, limit).await;
                let expected = whole.len().div_ceil(limit).max(1);
                assert_eq!(pages.len(), expected, "{name} at {list}, {limit} at a time");
                assert_eq!(pages.concat(), whole, "{name} at {list}, {limit} at a time");
            }
        }
    }
    // Nothing, one and many of them.
    assert_eq!(seen, [0, 1, 3, 4, 5, 8].into_iter().collect());

    // A place in the list of a room lets nobody in.
    let page = scene.read("bob", &format!("{own}&limit=1")).await.is(200);
    let next = format!("{own}&limit=1&before={}", text(&page["next"]));
    for list in [format!("{own}&limit=1"), next] {
        let refused = scene.read("erin", &list).await;
        refused.refused(403, "room_forbidden");
    }
}

#[tokio::test]
async fn a_list_is_as_it_was_for_whoever_asks_for_no_more() {
    let scene = Scene::memory().await;
    let chapters = json!({"chapters":[{"title":"Opening"}]});
    for payload in [chapters.clone(), Value::Null] {
        let fields = json!({"scope":"org","content":"-","payload":payload});
        scene.publish("alice", fields).await;
    }
    let whole = scene.read("erin", ARTIFACTS).await.is(200);
    assert_eq!(whole.as_object().unwrap().len(), 1, "{whole}");
    let mut rows = scene.whole("erin", ARTIFACTS).await;
    let payloads: Vec<_> = rows.iter().map(|row| row["payload"].clone()).collect();
    assert_eq!(payloads, [Value::Null, chapters]);

    // Without the payload a row says so, and is the same in all else.
    for row in &mut rows {
        let row = row.as_object_mut().unwrap();
        row.remove("payload");
        assert_eq!(row.insert("payload_left_out".into(), json!(true)), None);
    }
    let lean = format!("{ARTIFACTS}?payload=none");
    let lean = scene.read("erin", &lean).await.is(200);
    assert_eq!(lean, json!({"artifacts":rows}));

    for (asked, code) in [
        ("payload=some", "invalid_payload"),
        ("before=elsewhere", "invalid_paging"),
        ("before=WzFd", "invalid_paging"),
    ] {
        let refused = scene.read("erin", &format!("{ARTIFACTS}?{asked}")).await;
        refused.refused(400, code);
    }
}

/// A long list is sent in pieces. Where it breaks off, nobody takes what came of it for all.
#[tokio::test]
async fn a_list_that_breaks_off_is_not_taken_for_a_whole_one() {
    let scene = Scene::memory().await;
    for _ in 0..24 {
        let fields = json!({"scope":"org","payload":{"text":"x".repeat(1_000_000)}});
        scene.publish("alice", fields).await;
    }
    for path in [ARTIFACTS, "/v1/pull"] {
        let asked = scene.org.ask("GET", path, scene.who("erin"));
        let mut answer = asked.open("").await.into_data_stream();
        let mut came = answer.next().await.unwrap().unwrap().to_vec();
        // What erin may read ends while she reads it.
        scene
            .org
            .sql("UPDATE users SET active = 0 WHERE display_name = 'erin'");
        let mut broke_off = false;
        while let Some(piece) = answer.next().await {
            match piece {
                Ok(piece) => came.extend(piece),
                Err(_) => broke_off = true,
            }
        }
        assert!(broke_off, "{path}: {} bytes", came.len());
        assert!(came.len() < 8_000_000, "{path}: {} bytes", came.len());
        scene
            .org
            .sql("UPDATE users SET active = 1 WHERE display_name = 'erin'");
        scene
            .org
            .sql("UPDATE tokens SET revoked = 0; UPDATE devices SET revoked = 0");
    }
}

#[tokio::test]
async fn a_page_has_at_most_two_hundred() {
    let scene = Scene::memory().await;
    scene.publish("alice", json!({"scope":"org"})).await;
    scene.org.sql(
        "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 201)
         INSERT INTO artifacts (id, title, summary, content_type, content, sha256, scope,
                                owner_user_id, created_at)
         SELECT 'art_' || i, title, summary, content_type, content, sha256, scope, owner_user_id,
                created_at FROM artifacts, n",
    );
    let whole = scene.whole("erin", ARTIFACTS).await;
    assert_eq!(whole.len(), 202);
    let first = scene.read("erin", &format!("{ARTIFACTS}?limit=1")).await;
    let next = text(&first.is(200)["next"]);
    // As many as there can be, more than that, none, and nobody said how many.
    for (asked, expected) in [
        ("limit=200".to_string(), &whole[..200]),
        ("limit=1000".to_string(), &whole[..200]),
        ("limit=0".to_string(), &whole[..1]),
        (format!("before={next}"), &whole[1..201]),
    ] {
        let page = scene.read("erin", &format!("{ARTIFACTS}?{asked}")).await;
        let page = page.is(200);
        assert!(page["artifacts"] == json!(expected), "{asked}");
        assert_eq!(page["has_more"], true, "{asked}");
    }
}

/// Whoever listens first, and then reads page after page, has missed nothing at the end.
#[tokio::test]
async fn what_changes_between_two_pages_is_on_the_next_or_told() {
    let scene = Scene::memory().await;
    let open = json!({"scope":"org"});
    let mut made = Vec::new();
    for _ in 0..6 {
        made.push(scene.publish("alice", open.clone()).await);
    }
    let closed = scene.publish("alice", json!({})).await;
    let moment = "UPDATE artifacts SET created_at = (SELECT max(created_at) FROM artifacts)";
    scene.org.sql(moment);
    let events = scene.org.listen(EVENTS, scene.who("erin"), "").await;
    let place = events.opened().await.place;

    let page = scene.read("erin", &format!("{ARTIFACTS}?limit=2")).await;
    let page = page.is(200);
    let mut read = page["artifacts"].as_array().unwrap().clone();
    assert_eq!(ids(&read), [&*made[5], &made[4]]);
    // One that was read and one that is to come change. The one with which the page ended goes, one
    // that erin did not see is opened, and there is a new one.
    for id in [&made[5], &made[0]] {
        let change = scene.change("alice", id, json!({"title":"Later"}));
        change.await.is(200);
    }
    let ended = format!("{ARTIFACTS}/{}", made[4]);
    let deleted = scene.ask("DELETE", "alice", &ended, Value::Null).await;
    deleted.is(200);
    let opened = scene.share("alice", &closed, "org", "view", &[]).await;
    opened.is(200);
    scene.publish("alice", open).await;

    let list = format!("{ARTIFACTS}?before={}", text(&page["next"]));
    let rest = scene.pages("erin", &list, 200).await.concat();
    for id in &made[..4] {
        assert!(ids(&rest).contains(id), "{id} was lost behind the page");
    }
    read.extend(rest);
    let now = scene.whole("erin", ARTIFACTS).await;
    assert_eq!(now.len(), 7);
    let told = scene.told("erin", &place).await;
    let told: Vec<_> = told.iter().map(|(_, data)| &data["artifact_id"]).collect();
    for artifact in &now {
        let is_known = read.contains(artifact) || told.contains(&&artifact["id"]);
        assert!(is_known, "nobody said anything of {artifact}");
    }
    assert!(told.contains(&&json!(made[4])));
}

/// Whoever publishes a lot shuts nobody out: what is large ends a page before there are too many of
/// it for a Host.
#[tokio::test]
async fn a_page_is_no_larger_than_a_host_reads() {
    let scene = Scene::memory().await;
    let large = "x".repeat(1_000_000);
    for _ in 0..17 {
        let fields = json!({"scope":"org","payload":{"rows":large}});
        scene.publish("bob", fields).await;
    }
    let list = format!("{ARTIFACTS}?");
    let whole = scene.whole("alice-host", &list).await;
    let pages = scene.pages("alice-host", &list, 200).await;
    assert_eq!(ids(&pages.concat()), ids(&whole));
    let lean = format!("{ARTIFACTS}?payload=none");
    let pages = scene.pages("alice-host", &lean, 200).await;
    assert_eq!(pages.iter().map(Vec::len).collect::<Vec<_>>(), [17]);

    // What every row says is as large as somebody makes it.
    for _ in 0..17 {
        let fields = json!({"scope":"org","content":"-","summary":large});
        scene.publish("bob", fields).await;
    }
    let whole = scene.whole("alice-host", &lean).await;
    let pages = scene.pages("alice-host", &lean, 200).await;
    assert_eq!(ids(&pages.concat()), ids(&whole));
}

#[tokio::test]
async fn a_page_of_versions_is_no_larger_than_a_host_reads() {
    let scene = Scene::memory().await;
    let id = scene.publish("alice", json!({"scope":"org"})).await;
    let large = "x".repeat(1_000_000);
    for version in 2..=18 {
        let summary = format!("{version} {large}");
        let changed = scene.change("alice", &id, json!({"summary":summary})).await;
        changed.is(200);
    }
    let mut read: Vec<u64> = Vec::new();
    let mut from = String::new();
    loop {
        let path = format!("{ARTIFACTS}/{id}/revisions?limit=100{from}");
        let reply = scene.read("alice-host", &path).await;
        assert!(reply.body.len() <= READABLE, "{} bytes", reply.body.len());
        let page = reply.is(200);
        let rows = page["revisions"].as_array().unwrap().iter();
        read.extend(rows.map(|row| row["revision"].as_u64().unwrap()));
        if page["has_more"] == false {
            break;
        }
        assert!(read.len() < 18, "it has no end");
        from = format!("&before={}", read.last().expect("a version"));
    }
    assert_eq!(read, (1..=18).rev().collect::<Vec<_>>());
}
