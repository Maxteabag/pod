//! A copy of something from the chat, for others to read.
use super::*;

const PNG: &str = "image/png";

impl Two {
    /// A file of the room, by its ID.
    async fn file(&self, who: &Person, bytes: &[u8]) -> String {
        let path = format!("/v1/media?room_id={}", self.room);
        let ask = self.org.ask("POST", &path, who);
        let sent = ask.header("content-type", PNG).send(bytes.to_vec()).await;
        text(&sent.is(201)["media_id"])
    }

    async fn shows(&self, who: &Person, more: Value) -> Value {
        let mut made = json!({"title":"Plan","scope":format!("room:{}", self.room)});
        merge(&mut made, more);
        self.org.post("/v1/artifacts", who, made).await.is(201)
    }

    async fn copies(&self, who: &Person, of: &Value, more: Value) -> Reply {
        let path = format!("/v1/artifacts/{}/copies", text(&of["id"]));
        self.org.post(&path, who, more).await
    }

    /// What the chat says to this person of things that were shared out of it.
    async fn told(&self, who: &Person) -> Vec<Value> {
        let notices = self.listed(who).await["notices"].take();
        let notices = notices.as_array().unwrap().iter();
        notices
            .filter(|notice| notice["type"] == "shared")
            .cloned()
            .collect()
    }
}

fn path(artifact: &Value) -> String {
    format!("/v1/artifacts/{}", text(&artifact["id"]))
}

#[tokio::test]
async fn a_copy_is_an_artifact_like_any_other_and_says_where_it_is_from() {
    let two = Two::new().await;
    let Two {
        org,
        carol,
        alice,
        bob,
        ..
    } = &two;
    two.say(bob, "look at this").await;
    let (cover, inside) = (
        two.file(bob, b"cover").await,
        two.file(bob, b"inside").await,
    );
    let open_file = org.ask("POST", "/v1/media", bob).send("for all").await;
    let open_file = text(&open_file.is(201)["media_id"]);
    let plan = two
        .shows(
            bob,
            json!({"content":"first","media_id":cover,"artifact_kind":"report"}),
        )
        .await;
    let second = json!({
        "content":format!("![](/v1/media/{inside}) and ![](/v1/media/{open_file})"),
        "payload":{"pictures":[format!("/v1/media/{inside}"), inside]},
        "summary":"All of it","version_label":"v2","expected_revision":1});
    org.ask("PUT", &path(&plan), bob).json(second).await.is(200);
    let mut events = org.listen(EVENTS, bob, "").await;

    let copy = two.copies(alice, &plan, json!({"scope":"org"})).await;
    let copy = copy.is(201);
    for (field, value) in [
        ("title", json!("Plan")),
        ("summary", json!("All of it")),
        ("artifact_kind", json!("report")),
        ("version_label", json!("v2")),
        ("scope", json!("org")),
        ("owner_user_id", json!(alice.id)),
        ("updated_by", json!(alice.id)),
        ("revision", json!(1)),
        ("source_room_id", Value::Null),
    ] {
        assert_eq!(copy[field], value, "{field}");
    }
    assert_ne!(copy["id"], plan["id"]);
    let revisions = org.get(&format!("{}/revisions", path(&copy)), carol).await;
    assert_eq!(revisions["revisions"].as_array().unwrap().len(), 1);

    // It has files of its own, and carol reads them and nothing else of the chat.
    let content = text(&copy["content"]);
    let pictures = &copy["payload"]["pictures"];
    let (new_cover, new_inside) = (text(&copy["media_id"]), text(&pictures[1]));
    assert_eq!(pictures[0], format!("/v1/media/{new_inside}"));
    assert_eq!(
        content,
        format!("![](/v1/media/{new_inside}) and ![](/v1/media/{open_file})")
    );
    for (new, old, bytes) in [
        (&new_cover, &cover, "cover"),
        (&new_inside, &inside, "inside"),
    ] {
        let read = org.read(&format!("/v1/media/{new}"), carol).await;
        assert_eq!((read.status, &read.body[..]), (200, bytes.as_bytes()));
        assert_eq!(read.header("content-type"), PNG);
        org.read(&format!("/v1/media/{old}"), carol)
            .await
            .refused(403, "media_forbidden");
    }
    org.read(&path(&plan), carol)
        .await
        .refused(403, "room_forbidden");

    let from = &copy["copied_from"];
    let same = json!({"kind":"dm","user_ids":[alice.id, bob.id],"by_user_id":alice.id,"by_agent":null,
        "ts_ms":copy["created_at"],"changed":false,
        "room_id":two.room,"artifact_id":plan["id"],"revision":2});
    assert_eq!(*from, same);
    assert_eq!(org.get(&path(&copy), bob).await["copied_from"], same);
    // Whoever may not enter the chat is not told where in it this was.
    let mut from_outside = same.clone();
    merge(
        &mut from_outside,
        json!({"room_id":null,"artifact_id":null,"revision":null}),
    );
    assert_eq!(
        org.get(&path(&copy), carol).await["copied_from"],
        from_outside
    );
    let list = org.get("/v1/artifacts", carol).await;
    assert_eq!(list["artifacts"][0]["copied_from"], from_outside);
    assert_eq!(org.get(&path(&plan), bob).await["copied_from"], Value::Null);

    // The chat says it to both.
    let line = json!({"type":"shared","user_id":alice.id,"by_agent":null,"title":"Plan",
        "scope":"org","shared_count":0,"ts_ms":copy["created_at"]});
    for who in [alice, bob] {
        assert_eq!(json!(two.told(who).await), json!([line]));
    }
    let made = events.next("artifact_created").await;
    assert_eq!(made.data["artifact_id"], copy["id"]);
    let event = events.next("dm_updated").await;
    assert_eq!(event.data["change"], "shared");
}

#[tokio::test]
async fn a_copy_and_what_it_was_made_of_go_their_own_ways() {
    let disk = Disk::new();
    let two = Two::of(disk.open()).await;
    let Two {
        org,
        carol,
        alice,
        bob,
        ..
    } = &two;
    let file = two.file(bob, b"the same bytes").await;
    let plan = two.shows(bob, json!({"media_id":file})).await;
    let scope = json!({"scope":"org"});
    let (kept, dropped) = (
        two.copies(alice, &plan, scope.clone()).await.is(201),
        two.copies(alice, &plan, scope).await.is(201),
    );
    org.ask("DELETE", &path(&dropped), alice)
        .send("")
        .await
        .is(200);
    let read = org.read(&format!("/v1/media/{file}"), alice).await;
    assert_eq!(read.status, 200);
    let change = json!({"title":"Plan for all","expected_revision":1});
    org.ask("PUT", &path(&kept), carol)
        .json(change)
        .await
        .is(200);
    assert_eq!(org.get(&path(&plan), bob).await["title"], "Plan");
    org.ask("DELETE", &path(&plan), bob).send("").await.is(200);
    let of_copy = format!("/v1/media/{}", text(&kept["media_id"]));
    assert_eq!(org.read(&of_copy, carol).await.body, "the same bytes");
    org.ask("DELETE", &path(&kept), alice)
        .send("")
        .await
        .is(200);
    let left = disk.files("media");
    assert!(left.is_empty(), "{left:?}");
}

/// Whoever did not hear that it was made asks again, also when what it was made of is gone by then.
#[tokio::test]
async fn a_copy_that_is_asked_for_twice_is_made_once() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    two.say(bob, "look at this").await;
    let plan = two.shows(bob, json!({"content":"first"})).await;
    let picture = async || {
        let sent = org.ask("POST", "/v1/media", alice).send("mine").await;
        format!("/v1/media/{}", text(&sent.is(201)["media_id"]))
    };
    let file = picture().await;
    let wish = json!({"scope":"org","client_artifact_id":"copy-1","content":file});
    let copy = two.copies(alice, &plan, wish.clone()).await.is(201);
    org.ask("DELETE", &path(&plan), bob).send("").await.is(200);
    assert_eq!(picture().await, file);
    let again = two.copies(alice, &plan, wish).await.is(200);
    assert_eq!(again, copy);
    assert_eq!(two.told(alice).await.len(), 1);

    // Her computer does not know the names that she gives in her app.
    let host = org.host(alice).await;
    let other = json!({"title":"Plan","content":"x","scope":"org","client_artifact_id":"copy-1"});
    let other = org.post("/v1/artifacts", &host, other).await.is(201);
    assert_ne!(other["id"], copy["id"]);

    // What she sent again with it was for this copy, and goes with it.
    org.ask("DELETE", &path(&copy), alice)
        .send("")
        .await
        .is(200);
    org.read(&file, alice).await.refused(404, "media_not_found");
}

#[tokio::test]
async fn a_copy_has_what_whoever_shares_it_left_of_it() {
    let two = Two::new().await;
    let Two {
        org, alice, bob, ..
    } = &two;
    two.say(bob, "look at this").await;
    let file = two.file(bob, b"inside").await;
    let made = json!({"summary":"Call 555-0100","content":format!("see /v1/media/{file}, 555-0100"),
        "payload":{"phone":"555-0100"}});
    let plan = two.shows(bob, made).await;
    // What is given as it was is no change, and neither is what the copy is called.
    for (given, changed) in [
        (json!({"title":"Our plan"}), false),
        (
            json!({"content":plan["content"],"payload":plan["payload"]}),
            false,
        ),
        (json!({"summary":"Call us"}), true),
        (json!({"payload":null}), true),
        (
            json!({"content":format!("see /v1/media/{file}"),"payload":{}}),
            true,
        ),
    ] {
        let mut ask = json!({"scope":"private","expected_revision":1});
        merge(&mut ask, given.clone());
        let copy = two.copies(alice, &plan, ask).await.is(201);
        assert_eq!(copy["copied_from"]["changed"], changed, "{given}");
        for field in ["title", "summary", "payload"] {
            let wanted = given.get(field).unwrap_or(&plan[field]);
            assert_eq!(copy[field], *wanted, "{field} of {given}");
        }
        let content = given.get("content").unwrap_or(&plan["content"]);
        let said = text(&copy["content"]);
        let of_copy = said.split(['/', ',']).nth(3).expect("a file");
        assert_ne!(of_copy, file);
        assert_eq!(said, text(content).replace(&file, of_copy));
    }

    // What they have not seen is not shared.
    let change = json!({"content":"one more word","expected_revision":1});
    org.ask("PUT", &path(&plan), bob).json(change).await.is(200);
    let before = two.told(bob).await.len();
    let stale = json!({"scope":"org","expected_revision":1});
    let stale = two.copies(alice, &plan, stale).await;
    stale.refused(409, "revision_conflict");
    assert_eq!(stale.json()["current_revision"], 2);
    assert_eq!(two.told(bob).await.len(), before);
}

#[tokio::test]
async fn one_of_the_two_makes_a_copy_and_nobody_else() {
    let two = Two::new().await;
    let Two {
        org,
        carol,
        alice,
        bob,
        ..
    } = &two;
    two.say(bob, "look at this").await;
    let plan = two.shows(bob, json!({"content":"ours"})).await;
    let scope = json!({"scope":"org"});
    let waiting = org.again(carol, "alice", "alice tablet", "app").await;
    for (who, code) in [(carol, "room_forbidden"), (&waiting, "device_not_approved")] {
        let copy = two.copies(who, &plan, scope.clone()).await;
        copy.refused(403, code);
    }
    for (scope, status, code) in [
        (format!("room:{}", two.room), 400, "invalid_scope"),
        ("group:team".to_string(), 403, "forbidden"),
    ] {
        let copy = two.copies(alice, &plan, json!({ "scope": scope })).await;
        copy.refused(status, code);
    }
    // What is not in a chat is shared itself.
    let own = json!({"title":"x","content":"x","scope":"private"});
    let own = org.post("/v1/artifacts", alice, own).await.is(201);
    two.copies(alice, &own, scope)
        .await
        .refused(400, "not_from_a_chat");
    assert_eq!(
        org.get("/v1/artifacts?scope=org", carol).await["artifacts"],
        json!([])
    );

    let named = json!({"scope":"private","members":[{"user_id":carol.id,"role":"view"}]});
    let copy = two.copies(alice, &plan, named).await.is(201);
    let sharing = &org.get(&path(&copy), carol).await["sharing"];
    assert_eq!(
        (&sharing["my_role"], &sharing["mode"]),
        (&json!("view"), &json!("members"))
    );
    org.read(&path(&copy), bob).await.refused(403, "forbidden");
    let line = &two.told(bob).await[0];
    assert_eq!(
        (&line["scope"], &line["shared_count"]),
        (&json!("private"), &json!(1))
    );
}

#[tokio::test]
async fn a_copy_of_what_was_said_in_a_call_is_a_text_like_any_other() {
    let two = Two::new().await;
    let Two { org, alice, .. } = &two;
    let said = two
        .shows(alice, json!({"content":"**alice:** hello"}))
        .await;
    org.sql("UPDATE artifacts SET artifact_kind = 'call_transcript'");
    let copy = two.copies(alice, &said, json!({"scope":"private"})).await;
    let copy = copy.is(201);
    assert_eq!(copy["artifact_kind"], Value::Null);
    assert_eq!(copy["content"], "**alice:** hello");
    let change = json!({"content":"hello","expected_revision":1});
    org.ask("PUT", &path(&copy), alice)
        .json(change)
        .await
        .is(200);
    org.ask("DELETE", &path(&copy), alice)
        .send("")
        .await
        .is(200);
}

/// Bob may not open a file of alice's, and writes its address into something in the chat. Nobody
/// opens it because she shares a copy of that, whole or with a word of her own in it.
#[tokio::test]
async fn a_copy_opens_no_file_that_was_named_in_vain() {
    let two = Two::new().await;
    let Two {
        org,
        carol,
        alice,
        bob,
        ..
    } = &two;
    two.say(bob, "look at this").await;
    let file = org.ask("POST", "/v1/media", alice).send("a secret").await;
    let secret = format!("/v1/media/{}", text(&file.is(201)["media_id"]));
    let mine = json!({"title":"Mine","scope":"private","content":"-","payload":{"url":secret}});
    org.post("/v1/artifacts", alice, mine).await.is(201);
    let says = format!("Look ![here]({secret}) first.");
    let plan = two.shows(bob, json!({ "content": says })).await;
    for more in [
        json!({"scope":"org"}),
        json!({"scope":"org","content":says.replace("first", "now")}),
    ] {
        two.copies(alice, &plan, more).await.is(201);
        for who in [bob, carol] {
            let read = org.read(&secret, who).await;
            read.refused(404, "media_not_found");
        }
    }
    org.get(&path(&plan), alice).await;
}
