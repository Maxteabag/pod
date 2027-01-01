use super::*;
use std::collections::BTreeMap;

/// What somebody is to the artifact, from the least on.
const LEVELS: [&str; 4] = ["none", "view", "edit", "owner"];

/// What every caller gets from every route at their level. `now` is the artifact as its owner sees
/// it, and `file` one that it shows.
async fn is_so(scene: &Scene, id: &str, file: &str, levels: &BTreeMap<String, &str>) {
    let path = format!("{ARTIFACTS}/{id}");
    for (name, level) in levels {
        let at = LEVELS.iter().position(|known| known == level).unwrap();
        let reads = at > 0;
        for read in ["", "/revisions", "/revisions/1", "/sharing"] {
            let reply = scene.read(name, &format!("{path}{read}")).await;
            if reads {
                reply.is(200);
            } else {
                reply.refused(403, "forbidden");
            }
        }
        for list in [
            ARTIFACTS.to_string(),
            format!("{ARTIFACTS}?q=zebra"),
            format!("{ARTIFACTS}?kind=report"),
        ] {
            let found = scene.read(name, &list).await.is(200);
            let found = found["artifacts"].as_array().unwrap();
            let found = found.iter().find(|artifact| artifact["id"] == id);
            assert_eq!(found.is_some(), reads, "{name} at {list}");
            if let Some(found) = found {
                assert_eq!(found["sharing"]["my_role"], *level, "{name}");
                assert_eq!(found["sharing"]["can_manage"], at == 3, "{name}");
            }
        }
        assert_eq!(scene.opens(name, file).await, reads, "{name}");

        let title = json!({"title": format!("{TITLE} by {name}")});
        let changed = scene.change(name, id, title).await;
        let now = scene.read("alice", &path).await.is(200);
        let seen = now["revision"].as_u64().unwrap();
        let restored = scene.restore(name, id, 1, seen).await;
        if at >= 2 {
            assert_eq!(changed.is(200)["updated_by"], scene.who(name).id);
            assert_eq!(restored.is(200)["restored_from"], 1);
        } else {
            changed.refused(403, "forbidden");
            restored.refused(403, "forbidden");
        }

        // As it is already, so that nothing changes where this is allowed.
        let sharing = format!("{path}/sharing");
        let now = scene.read("alice", &sharing).await.is(200);
        let wish = json!({"scope": now["scope"], "scope_role": now["scope_role"],
            "members": now["members"], "expected_sharing_revision": now["sharing_revision"]});
        let shared = scene.ask("PUT", name, &sharing, wish).await;
        match at {
            0 => shared.refused(403, "forbidden"),
            3 => assert_eq!(shared.is(200), now, "{name}"),
            _ => shared.refused(403, "not_artifact_owner"),
        }
        if at < 3 {
            let code = if reads {
                "not_artifact_owner"
            } else {
                "forbidden"
            };
            let deleted = scene.ask("DELETE", name, &path, Value::Null).await;
            deleted.refused(403, code);
        }
    }
}

/// Its scope, what everybody in that may do, who is let in by name, and who by all of it can then
/// view it and who can edit it.
type Step = (
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
    [&'static str; 2],
);

#[tokio::test]
async fn each_one_can_do_what_the_sharing_says_and_hears_when_that_changes() {
    let scene = Scene::memory().await;
    let mut streams = BTreeMap::new();
    for name in scene.names() {
        let events = scene.org.listen(EVENTS, scene.who(&name), "").await;
        streams.insert(name, events);
    }
    let file = scene.upload("alice", "a cover").await;
    let fields = json!({"artifact_kind":"report","content":"of stripes",
        "payload":{"cover":format!("/v1/media/{file}")}});
    let id = scene.publish("alice", fields).await;

    let everybody = "bob erin frank carol machine";
    // A Host can do what its owner can.
    let steps: [Step; 7] = [
        ("private", "view", &[], ["", ""]),
        (
            "private",
            "view",
            &[("bob", "view"), ("erin", "edit"), ("dave", "view")],
            ["bob dave", "erin"],
        ),
        (
            "org",
            "view",
            &[("erin", "edit")],
            ["bob frank carol machine", "erin"],
        ),
        ("org", "edit", &[("dave", "view")], ["dave", everybody]),
        ("group:engineering", "view", &[], ["bob carol machine", ""]),
        (
            "group:engineering",
            "edit",
            &[("frank", "view"), ("bob", "view")],
            ["frank", "bob carol machine"],
        ),
        ("private", "edit", &[], ["", ""]),
    ];
    let mut before: BTreeMap<String, &str> = BTreeMap::new();
    for (step, (scope, role, members, [view, edit])) in steps.into_iter().enumerate() {
        let shared = scene
            .share("alice", &id, scope, role, members)
            .await
            .is(200);
        let level = |name: &String| -> &str {
            let person = name.trim_end_matches("-host");
            match person {
                "alice" => "owner",
                _ if view.split(' ').any(|one| one == person) => "view",
                _ if edit.split(' ').any(|one| one == person) => "edit",
                _ => "none",
            }
        };
        let levels: BTreeMap<_, _> = scene
            .names()
            .iter()
            .map(|n| (n.clone(), level(n)))
            .collect();

        let mark = scene.mark().await;
        for (name, events) in &mut streams {
            let told = until(events, &mark).await.into_iter();
            let told: Vec<_> = told
                .filter(|(event, _)| event == "artifact_access_changed")
                .collect();
            let known = before.get(name).copied().unwrap_or("none");
            if levels[name] == "owner" || levels[name] == known {
                assert_eq!(told, [], "{name} at step {step}");
                continue;
            }
            let [(_, data)] = &told[..] else {
                panic!("{name} at step {step}: {told:?}");
            };
            let ts = &data["ts_ms"];
            let expected = json!({"org_id": scene.org.state.org_id, "artifact_id": id, "ts_ms": ts,
                "access": levels[name], "sharing_revision": shared["sharing_revision"]});
            assert_eq!(*data, expected, "{name} at step {step}");
        }
        is_so(&scene, &id, &file, &levels).await;
        before = levels;
    }
}

/// `Ok` where the server takes it, and then says again who that is.
async fn wish(scene: &Scene, name: &str, id: &str, wish: Value) -> Reply {
    let path = format!("{ARTIFACTS}/{id}/sharing");
    let now = scene.read("alice", &path).await.is(200);
    let mut body = json!({"scope":"private","scope_role":"view","members":[],
        "expected_sharing_revision":now["sharing_revision"]});
    merge(&mut body, wish);
    scene.ask("PUT", name, &path, body).await
}

#[tokio::test]
async fn what_cannot_be_shared_so_is_refused_and_changes_nothing() {
    let scene = Scene::memory().await;
    let carol = scene.who("carol").clone();
    let gone = scene.org.join(&carol, "gone", json!({})).await;
    scene.org.offboard(&carol, &gone).await;
    let group = json!({"slug":"design","name":"Design"});
    scene.org.post("/v1/groups", &carol, group).await.is(201);
    let id = scene.publish("alice", json!({"content":"stripes"})).await;
    let members = |id: &str, role: &str| json!({"members":[{"user_id":id,"role":role}]});
    let erin = scene.who("erin").id.clone();
    let machine = scene.who("machine").id.clone();
    let refusals = [
        (members("usr_unknown", "view"), 400, "unknown_member"),
        (members(&gone.id, "view"), 400, "unknown_member"),
        (members(&machine, "view"), 400, "unknown_member"),
        (
            members(&scene.who("dave").id, "edit"),
            400,
            "guest_view_only",
        ),
        (members(&erin, "owner"), 400, "invalid_role"),
        (json!({"scope_role":"none"}), 400, "invalid_role"),
        (json!({"scope":"everybody"}), 400, "invalid_scope"),
        (json!({"scope":"room:room_example"}), 400, "invalid_scope"),
        (json!({"scope":"group:"}), 400, "invalid_scope"),
        // She is not in it, and an administrator may name one that is not there.
        (json!({"scope":"group:design"}), 403, "forbidden"),
        (json!({"scope":"group:nowhere"}), 403, "forbidden"),
    ];
    for (body, status, code) in refusals {
        // As a part of something that would be taken, so that nothing of it is.
        let reply = wish(&scene, "alice", &id, body.clone()).await;
        assert_eq!(reply.json()["error"], code, "{body}");
        reply.refused(status, code);
        // The same when it is made.
        let mut made = json!({"title":TITLE,"content":"stripes","scope":"private"});
        merge(&mut made, body.clone());
        if body["scope"] == "room:room_example" {
            continue;
        }
        let made = scene.org.post(ARTIFACTS, scene.who("alice"), made).await;
        made.refused(status, code);
    }
    let sharing = format!("{ARTIFACTS}/{id}/sharing");
    let sharing = scene.read("alice", &sharing).await.is(200);
    assert_eq!(sharing["sharing_revision"], 1);
    assert_eq!(sharing["mode"], "private");
    let listed = scene.read("alice", ARTIFACTS).await.is(200);
    assert_eq!(listed["artifacts"].as_array().unwrap().len(), 1);

    // Somebody named twice is what was said last, and the owner is not among the members.
    let alice = scene.who("alice").id.clone();
    let twice = json!({"members":[{"user_id":erin,"role":"edit"}, {"user_id":alice,"role":"view"},
        {"user_id":erin,"role":"view"}]});
    let shared = wish(&scene, "alice", &id, twice).await.is(200);
    let only = json!([{"user_id":erin,"display_name":"erin","role":"view"}]);
    assert_eq!(shared["members"], only);
    assert_eq!(shared["my_role"], "owner");
}

#[tokio::test]
async fn whoever_shares_at_the_same_time_as_somebody_else_hears_of_it() {
    let scene = Scene::memory().await;
    let id = scene.publish("alice", json!({"content":"stripes"})).await;
    let path = format!("{ARTIFACTS}/{id}/sharing");
    let to = |name: &str| {
        json!({"scope":"private","scope_role":"view","members":scene.members(&[(name, "view")]),
            "expected_sharing_revision":1})
    };
    let (one, other) = tokio::join!(
        scene.ask("PUT", "alice", &path, to("erin")),
        scene.ask("PUT", "alice-host", &path, to("frank")),
    );
    let (won, lost) = if one.status == 200 {
        (one, other)
    } else {
        (other, one)
    };
    let won = won.is(200);
    lost.refused(409, "sharing_conflict");
    assert_eq!(lost.json()["members"], won["members"]);
    assert_eq!(won["sharing_revision"], 2);
}

/// Somebody can read an artifact by a group of theirs. That is over with the group.
#[tokio::test]
async fn whoever_comes_into_a_group_or_leaves_it_hears_what_that_means() {
    let scene = Scene::memory().await;
    let carol = scene.who("carol").clone();
    let fields = json!({"scope":"group:engineering","scope_role":"view"});
    let plan = scene.publish("alice", fields).await;
    let fields = json!({"scope":"group:engineering","scope_role":"view",
        "members":scene.members(&[("erin", "edit")])});
    scene.publish("alice", fields).await;
    let fields = json!({"scope":"group:engineering","members":scene.members(&[("erin", "view")])});
    let text_of_all = scene.publish("alice", fields).await;
    let mut erin = scene.org.listen(EVENTS, scene.who("erin"), "").await;
    let mut frank = scene.org.listen(EVENTS, scene.who("frank"), "").await;

    let change = |told: Vec<(String, Value)>| -> BTreeMap<String, String> {
        let told = told.into_iter();
        let told = told.filter(|(event, _)| event == "artifact_access_changed");
        told.map(|(_, data)| (text(&data["artifact_id"]), text(&data["access"])))
            .collect()
    };
    let expected = |changes: &[(&String, &str)]| -> BTreeMap<String, String> {
        let changes = changes.iter();
        changes
            .map(|(id, access)| (id.to_string(), access.to_string()))
            .collect()
    };
    let user = json!({"user_id":scene.who("erin").id});
    let members = "/v1/groups/engineering/members";
    let added = scene.org.post(members, &carol, user).await;
    assert!(added.status < 300, "{}", added.json());
    let mark = scene.mark().await;
    let told = change(until(&mut erin, &mark).await);
    // The one she could change already is as it was.
    assert_eq!(told, expected(&[(&plan, "view"), (&text_of_all, "edit")]));
    assert_eq!(change(until(&mut frank, &mark).await), expected(&[]));

    // As a directory does it, for which there is no route here.
    let gone = format!(
        "DELETE FROM group_members WHERE user_id = '{}'",
        scene.who("erin").id
    );
    scene.org.sql(&gone);
    let mark = scene.mark().await;
    let told = change(until(&mut erin, &mark).await);
    assert_eq!(told, expected(&[(&plan, "none"), (&text_of_all, "view")]));
    assert_eq!(change(until(&mut frank, &mark).await), expected(&[]));
    scene
        .read("erin", &format!("{ARTIFACTS}/{plan}"))
        .await
        .refused(403, "forbidden");
}
