use super::*;

async fn patch(org: &Org, who: &Person, tag: &str, body: Value) -> Reply {
    let ask = org.ask("PATCH", ME, who).header("if-match", tag);
    ask.json(body).await
}

#[tokio::test]
async fn a_member_changes_their_name_and_their_words() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let group = json!({"groups":["engineering"]});
    let alice = org.join(&carol, "alice", group).await;
    let me = org.read(ME, &alice).await;
    assert_eq!(me.header("etag"), "\"1\"");
    assert_eq!(me.json()["bio"], "");

    let both = json!({"display_name":"  alice b  ","bio":"Release planning\nand tea"});
    let changed = patch(&org, &alice, "\"1\"", both).await;
    let profile = changed.is(200);
    assert_eq!(changed.header("etag"), "\"2\"");
    assert_eq!(profile["display_name"], "alice b");
    assert_eq!(profile["bio"], "Release planning\nand tea");
    assert_eq!(profile["profile_revision"], 2);
    assert_eq!(org.get(ME, &alice).await, profile);

    // The others see the same person, and not the address.
    let seen = org.get(&alice.path(), &carol).await;
    for (field, value) in seen.as_object().unwrap() {
        assert_eq!(*value, profile[field], "{field}");
    }
    assert_eq!(seen["groups"], json!(["engineering"]));
    assert!(seen.get("email").is_none(), "{seen}");

    // What is not named stays, and words can be taken away again.
    let changed = patch(&org, &alice, "\"2\"", json!({"bio":""}))
        .await
        .is(200);
    assert_eq!(changed["display_name"], "alice b");
    assert_eq!(changed["bio"], "");
}

#[tokio::test]
async fn a_change_is_made_from_the_profile_as_it_is() {
    let org = Org::memory();
    let alice = org.found("alice").await;
    let words = |text: &str| json!({"bio":text});
    let without = org.ask("PATCH", ME, &alice).json(words("one")).await;
    without.refused(428, "revision_required");
    for tag in ["\"one\"", "", "*"] {
        let reply = patch(&org, &alice, tag, words("one")).await;
        reply.refused(400, "invalid_revision");
    }
    patch(&org, &alice, "\"1\"", words("one")).await.is(200);
    let late = patch(&org, &alice, "\"1\"", words("two")).await;
    late.refused(412, "stale_revision");
    assert_eq!(late.header("etag"), "\"2\"");
    assert_eq!(late.json()["profile_revision"], 2);
    assert_eq!(org.get(ME, &alice).await["bio"], "one");
}

#[tokio::test]
async fn a_name_that_deceives_or_says_nothing_is_refused() {
    let org = Org::memory();
    let alice = org.found("alice").await;
    let long = "å".repeat(81);
    let hidden = [
        "",
        "   ",
        &long,
        "a\nb",
        "a\u{0}",
        "a\u{202e}b",
        "\u{200b}",
        "a\u{feff}",
        "a\u{2066}",
        "a\u{061c}",
        "a\u{e0041}",
    ];
    for name in hidden {
        let reply = patch(&org, &alice, "\"1\"", json!({"display_name":name})).await;
        reply.refused(400, "invalid_display_name");
    }
    for bio in ["b".repeat(2001), "a\u{202e}b".into(), "a\u{0}".into()] {
        let reply = patch(&org, &alice, "\"1\"", json!({"bio":bio})).await;
        reply.refused(400, "invalid_bio");
    }
    let nothing = patch(&org, &alice, "\"1\"", json!({})).await;
    nothing.refused(400, "empty_patch");
    // A client that sends more than this would believe that it had changed it.
    let role = patch(&org, &alice, "\"1\"", json!({"bio":"b","role":"org_owner"})).await;
    assert_eq!(role.status, 422);
    assert_eq!(org.get(ME, &alice).await["profile_revision"], 1);

    let family = "\u{1f469}\u{200d}\u{1f467}".to_string();
    for (tag, name) in [("\"1\"", "å".repeat(80)), ("\"2\"", family)] {
        let taken = patch(
            &org,
            &alice,
            tag,
            json!({"display_name":name,"bio":"b".repeat(2000)}),
        );
        assert_eq!(taken.await.is(200)["display_name"], name);
    }
}

#[tokio::test]
async fn only_a_person_has_a_profile_to_change() {
    let org = Org::memory();
    let alice = org.found("alice").await;
    let host = org.host(&alice).await;
    let runner = org.runner(&alice, "builder", &[]).await;
    for machine in [&host, &runner] {
        let reply = patch(&org, machine, "\"1\"", json!({"bio":"beep"})).await;
        reply.refused(403, "forbidden");
        for method in ["PUT", "DELETE"] {
            let reply = org.ask(method, AVATAR, machine).send("").await;
            reply.refused(403, "forbidden");
        }
    }
    // Both may ask who they are, and neither is a device of the member. A Host learns by which ID
    // its agents are let in.
    for (machine, kind) in [(&host, "human"), (&runner, "runner")] {
        let me = org.get(ME, machine).await;
        assert_eq!(
            (&me["kind"], &me["device_id"], &me["host_id"]),
            (&json!(kind), &Value::Null, &json!(machine.device))
        );
    }
    let me = org.get(ME, &alice).await;
    assert_eq!((&me["bio"], &me["host_id"]), (&json!(""), &Value::Null));
}

#[tokio::test]
async fn a_name_that_a_member_chose_stays_when_the_directory_has_another() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let idp = Idp::of(&org, &carol).await;
    let scim = org.post("/v1/auth/scim/token", &carol, json!({})).await;
    let mut directory = Person::nobody();
    directory.token = text(&scim.is(201)["token"]);
    let alice = idp.person(&org, "alice", json!({})).await;
    let rename = |name: &str| {
        let path = format!("/scim/v2/Users/{}", alice.id);
        org.ask("PATCH", &path, &directory)
            .json(json!({"displayName":name}))
    };

    // Until then the directory decides, and only what it changes counts as a change.
    rename("alice of accounting").await.is(200);
    rename("alice of accounting").await.is(200);
    let me = org.get(ME, &alice).await;
    assert_eq!(me["display_name"], "alice of accounting");
    assert_eq!(me["profile_revision"], 2);
    idp.sign_in(&org, "alice", json!({"name":"alice"}))
        .await
        .is(200);
    assert_eq!(org.get(ME, &alice).await["profile_revision"], 3);

    org.rename(&alice, json!({"display_name":"ally"})).await;
    let answer = rename("alice of accounting").await.is(200);
    assert_eq!(answer["displayName"], "ally");
    let again = idp.sign_in(&org, "alice", json!({"name":"alice"})).await;
    assert_eq!(again.is(200)["user"]["display_name"], "ally");
    let me = org.get(ME, &alice).await;
    assert_eq!(me["display_name"], "ally");
    assert_eq!(me["profile_revision"], 4);
}

#[tokio::test]
async fn a_name_from_elsewhere_is_made_fit_to_show() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let idp = Idp::of(&org, &carol).await;
    let tricky = json!({"name":format!(" \u{202e}bob\u{200b}{}", "b".repeat(90))});
    let bob = idp.person(&org, "bob", tricky).await;
    let name = text(&org.get(ME, &bob).await["display_name"]);
    assert_eq!(name, format!("bob{}", "b".repeat(77)));
    // Without anything to show, the address stands in for the name.
    let dave = idp.person(&org, "dave", json!({"name":"\u{200b} "})).await;
    let name = text(&org.get(ME, &dave).await["display_name"]);
    assert_eq!(name, "dave@example.test");
    let erin = org.join(&carol, "erin", json!({"display_name":"\u{2067}erin"}));
    assert_eq!(org.get(ME, &erin.await).await["display_name"], "erin");
}

/// An administrator's plan is made from who may do what. Nobody else spoils it by a new picture.
#[tokio::test]
async fn a_profile_is_not_part_of_what_administrators_decide() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let plan = org.read("/v1/policies/org", &carol).await;
    org.rename(
        &alice,
        json!({"display_name":"ally","bio":"Release planning"}),
    )
    .await;
    let picture = pictures::png(8, 8);
    let ask = org.ask("PUT", AVATAR, &alice);
    ask.send(picture).await.is(200);
    let after = org.read("/v1/policies/org", &carol).await;
    assert_eq!(after.header("etag"), plan.header("etag"));
    org.join(&carol, "bob", json!({})).await;
    let after = org.read("/v1/policies/org", &carol).await;
    assert_ne!(after.header("etag"), plan.header("etag"));
}
