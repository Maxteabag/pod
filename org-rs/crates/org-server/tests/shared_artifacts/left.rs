use super::*;

/// Whoever leaves the organization has no part in anything any more, and none again on their return.
#[tokio::test]
async fn whoever_leaves_loses_what_was_shared_with_them() {
    let scene = Scene::memory().await;
    let to = |role: &str| json!({"content":"stripes","members":scene.members(&[("bob", role)])});
    let one = scene.publish("alice", to("view")).await;
    let other = scene.publish("alice", to("edit")).await;
    let kept = json!({"content":"stripes","members":scene.members(&[("erin", "view")])});
    let kept = scene.publish("alice", kept).await;
    let (carol, bob) = (scene.who("carol").clone(), scene.who("bob").clone());
    scene.org.offboard(&carol, &bob).await;
    for (id, revision) in [(&one, 2), (&other, 2), (&kept, 1)] {
        let sharing = scene
            .read("alice", &format!("{ARTIFACTS}/{id}/sharing"))
            .await
            .is(200);
        assert_eq!(sharing["sharing_revision"], revision);
        assert_eq!(sharing["shared_count"], i32::from(id == &kept));
    }
    let back = json!({"active":true});
    let user = format!("/v1/users/{}", bob.id);
    scene
        .org
        .ask("PATCH", &user, &carol)
        .json(back)
        .await
        .is(200);
    let bob = scene.org.again(&carol, "bob", "bob phone", "app").await;
    let mut events = scene.org.listen(EVENTS, &bob, "0").await;
    let mut told = until(&mut events, &scene.mark().await).await;
    told.retain(|(event, _)| event == "artifact_access_changed");
    for id in [&one, &other] {
        scene
            .org
            .read(&format!("{ARTIFACTS}/{id}"), &bob)
            .await
            .refused(403, "forbidden");
        let mut data = told.iter().map(|(_, data)| data);
        let last = data.rfind(|data| data["artifact_id"] == **id);
        assert_eq!(last.expect("that it is over")["access"], "none");
    }
}

#[tokio::test]
async fn an_administrator_can_only_narrow_what_somebody_left_behind() {
    let scene = Scene::memory().await;
    let carol = scene.who("carol").clone();
    let group = json!({"slug":"design","name":"Design"});
    scene.org.post("/v1/groups", &carol, group).await.is(201);
    let role = json!({"role":"org_admin"});
    let frank = format!("/v1/users/{}", scene.who("frank").id);
    scene
        .org
        .ask("PATCH", &frank, &carol)
        .json(role)
        .await
        .is(200);
    let some = scene.members(&[("bob", "view"), ("erin", "edit"), ("dave", "view")]);
    let fields =
        json!({"content":"stripes","scope":"group:engineering","scope_role":"view","members":some});
    let id = scene.publish("alice", fields).await;
    let own = scene.publish("alice", json!({"content":"stripes"})).await;
    let path = format!("{ARTIFACTS}/{id}/sharing");
    let ask = |name: &'static str, scope: &str, role: &str, members: &[(&str, &str)]| {
        let now = scene.org.look(&format!(
            "SELECT sharing_revision FROM artifacts WHERE id = '{id}'"
        ));
        let wish = json!({"scope":scope,"scope_role":role,"members":scene.members(members),
            "expected_sharing_revision":now});
        (name, wish)
    };
    let as_it_is = [("bob", "view"), ("erin", "edit"), ("dave", "view")];

    // While she is here it is hers alone.
    let (name, wish) = ask("carol", "private", "view", &[]);
    scene
        .ask("PUT", name, &path, wish)
        .await
        .refused(403, "not_artifact_owner");
    assert_eq!(
        scene.read("carol", &path).await.is(200)["can_manage"],
        false
    );
    let alice = scene.who("alice").clone();
    scene.org.offboard(&carol, &alice).await;

    let seen = scene.read("carol", &path).await.is(200);
    assert_eq!(seen["can_manage"], true);
    assert_eq!(seen["members"].as_array().unwrap().len(), 3);
    // Not a member, nor an agent of the administrator's, nor of what the administrator cannot read.
    for name in ["bob", "erin", "carol-host"] {
        assert_eq!(scene.read(name, &path).await.is(200)["can_manage"], false);
        let (name, wish) = ask(name, "private", "view", &[]);
        scene
            .ask("PUT", name, &path, wish)
            .await
            .refused(403, "not_artifact_owner");
    }
    let private = format!("{ARTIFACTS}/{own}/sharing");
    scene
        .read("carol", &private)
        .await
        .refused(403, "forbidden");

    for (scope, role, members) in [
        ("org", "view", &as_it_is[..]),
        ("group:design", "view", &as_it_is),
        ("group:engineering", "edit", &as_it_is),
        ("group:engineering", "view", &[("frank", "edit")]),
        ("group:engineering", "view", &[("bob", "edit")]),
        // As an administrator they read it by the group, and no longer without it.
        ("private", "view", &[("frank", "view"), ("carol", "edit")]),
    ] {
        let (name, wish) = ask("carol", scope, role, members);
        let refused = scene.ask("PUT", name, &path, wish).await;
        refused.refused(403, "not_artifact_owner");
    }
    assert_eq!(scene.read("carol", &path).await.is(200), seen);

    let (name, wish) = ask("frank", "group:engineering", "view", &[("erin", "view")]);
    let less = scene.ask("PUT", name, &path, wish).await.is(200);
    assert_eq!(
        less["members"],
        json!([{"user_id":scene.who("erin").id,"display_name":"erin","role":"view"}])
    );
    let (name, wish) = ask("carol", "private", "view", &[("erin", "view")]);
    let gone = scene.ask("PUT", name, &path, wish).await.is(200);
    assert_eq!(
        (&gone["my_role"], &gone["can_manage"]),
        (&Value::Null, &json!(false))
    );
    scene.read("carol", &path).await.refused(403, "forbidden");
    scene.read("erin", &path).await.is(200);
}
