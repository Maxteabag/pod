//! What a member decides for themselves, and for nobody else.
use super::*;

pub const SETTINGS: &str = "/v1/me/settings";

pub async fn decide(org: &Org, who: &Person, settings: Value) -> Reply {
    org.ask("PATCH", SETTINGS, who).json(settings).await
}

/// From when on a device reads that signs in as alice with a code from an administrator.
async fn next_device(org: &Org, carol: &Person) -> Value {
    let code = org.code(carol, "alice", json!({})).await;
    let joined = org.redeem(&code, "alice tablet", "app").await.is(200);
    joined["private_from_ms"].clone()
}

#[tokio::test]
async fn new_devices_wait_unless_their_member_opens_to_them() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let host = org.host(&alice).await;
    for who in [&alice, &host] {
        let settings = &org.get(ME, who).await["settings"];
        assert_eq!(settings["new_devices"], "ask");
    }
    let waiting = org.again(&carol, "alice", "alice desktop", "app").await;
    let as_host = org.again(&carol, "alice", "alice host", "host").await;

    let opened = decide(&org, &alice, json!({"new_devices":"open"})).await;
    assert_eq!(opened.is(200)["settings"]["new_devices"], "open");
    let settings = &org.get(ME, &host).await["settings"];
    assert_eq!(settings["new_devices"], "open");
    // The one that waited is in. A Host stays outside all the same.
    assert_eq!(devices::opens_from(&org, &waiting), 0);
    assert_eq!(devices::opens_from(&org, &as_host), Value::Null);
    assert_eq!(next_device(&org, &carol).await, 0);
    let idp = Idp::of(&org, &carol).await;
    let login = idp.sign_in(&org, "alice", json!({})).await.is(200);
    assert_eq!(login["private_from_ms"], 0);

    // What is in stays in. The next one waits again, and so does the next login.
    decide(&org, &alice, json!({"new_devices":"ask"}))
        .await
        .is(200);
    assert_eq!(devices::opens_from(&org, &waiting), 0);
    assert_eq!(next_device(&org, &carol).await, Value::Null);
    let login = idp.sign_in(&org, "alice", json!({})).await.is(200);
    assert_eq!(login["private_from_ms"], Value::Null);
    // None of this was about anybody else.
    org.join(&carol, "bob", json!({})).await;
    let bob = org.again(&carol, "bob", "bob desktop", "app").await;
    assert_eq!(devices::opens_from(&org, &bob), Value::Null);
}

/// Whoever began anew cannot open to the next device what is closed to their own.
#[tokio::test]
async fn a_new_device_reads_no_more_than_the_one_on_which_that_was_decided() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let first = org.join(&carol, "alice", json!({})).await;
    let alice = org.again(&carol, "alice", "alice desktop", "app").await;
    let revoke = format!("/v1/devices/{}", first.device);
    org.ask("DELETE", &revoke, &alice).send("").await.is(200);
    let fresh = org.post(FRESH, &alice, json!({})).await.is(200);
    let from = fresh["device"]["private_from_ms"].clone();
    assert!(from.as_i64().unwrap() > 0);
    let waiting = org.again(&carol, "alice", "alice watch", "app").await;
    let open = json!({"new_devices":"open"});
    decide(&org, &alice, open).await.is(200);
    assert_eq!(devices::opens_from(&org, &waiting), from);
    assert_eq!(next_device(&org, &carol).await, from);
}

#[tokio::test]
async fn only_an_app_that_reads_the_messages_decides() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let open = json!({"new_devices":"open"});
    let waiting = org.again(&carol, "alice", "alice desktop", "app").await;
    let session = org.again(&carol, "alice", "alice host", "host").await;
    let old = org.again(&carol, "alice", "alice tablet", "").await;
    for (who, code) in [
        (&waiting, "device_not_approved"),
        (&org.host(&alice).await, "person_required"),
        (&session, "person_required"),
        (&old, "app_update_required"),
    ] {
        let refused = decide(&org, who, open.clone()).await;
        refused.refused(403, code);
    }
    for (settings, code) in [
        (json!({}), "empty_patch"),
        (json!({"new_devices":"closed"}), "invalid_settings"),
    ] {
        decide(&org, &alice, settings).await.refused(400, code);
    }
    let settings = &org.get(ME, &alice).await["settings"];
    assert_eq!(settings["new_devices"], "ask");
}

/// Their address may be somebody else's by the time that it is let in again.
#[tokio::test]
async fn whoever_leaves_leaves_nothing_open_for_the_next() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let bob = org.join(&carol, "bob", json!({})).await;
    let open = json!({
        "new_devices":"open","agents_read_chats":"all","before_sharing":"keep",
        "agents_may":{"write":"always"}
    });
    decide(&org, &alice, open).await.is(200);
    let with_bob = json!({"user_id":bob.id});
    let chat = org.post("/v1/dms", &alice, with_bob.clone()).await.is(201);
    let path = format!("/v1/rooms/{}/settings", text(&chat["room_id"]));
    let set = json!({"transcribe":"always","calls":"silent","notify":"none","muted_until":1,
        "tags":["Work"]});
    org.ask("PATCH", &path, &alice).json(set).await.is(200);
    org.offboard(&carol, &alice).await;
    let path = format!("/v1/users/{}", alice.id);
    let back = json!({"active":true});
    org.ask("PATCH", &path, &carol).json(back).await.is(200);
    let new = org.again(&carol, "alice", "alice tablet", "app").await;
    assert_eq!(new.id, alice.id);
    assert_eq!(devices::opens_from(&org, &new), Value::Null);
    let settings = &org.get(ME, &new).await["settings"];
    assert_eq!(settings, &org.get(ME, &bob).await["settings"]);
    org.post(FRESH, &new, json!({})).await.is(200);
    let again = org.post("/v1/dms", &new, with_bob).await.is(200);
    assert_eq!(again["settings"], chat["settings"]);
}

/// The next that is told to somebody of their own settings and devices, or the change to another
/// member that the test ends with.
async fn told(events: &mut Events) -> String {
    loop {
        let event = events.event().await.expect("the stream ended");
        let change = text(&event.data["change"]);
        match event.event.as_str() {
            "me_updated" => return change,
            "member_updated" if change == "profile" => return "over".to_string(),
            _ => {}
        }
    }
}

#[tokio::test]
async fn a_members_own_devices_hear_of_it_and_nobody_else() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let desktop = org.second(&carol, &alice, "alice").await;
    let host = org.host(&alice).await;
    let mut own = Vec::new();
    for who in [&alice, &desktop, &host] {
        own.push(org.listen(EVENTS, who, "").await);
    }
    let mut others = org.listen(EVENTS, &carol, "").await;

    // Somebody signs in as her.
    let new = org.again(&carol, "alice", "alice watch", "app").await;
    org.approve(&alice, &new).await.is(200);
    decide(&org, &alice, json!({"new_devices":"open"}))
        .await
        .is(200);
    // That is so already.
    decide(&org, &alice, json!({"new_devices":"open"}))
        .await
        .is(200);
    // What was approved on a device goes with it, if that is stolen.
    org.host(&new).await;
    let revoke = format!("/v1/devices/{}?stolen=true", new.device);
    org.ask("DELETE", &revoke, &alice).send("").await.is(200);
    org.rename(&carol, json!({"bio":"over"})).await;
    for events in &mut own {
        for change in [
            "devices", "devices", "settings", "hosts", "devices", "hosts", "over",
        ] {
            assert_eq!(told(events).await, change);
        }
    }
    assert_eq!(told(&mut others).await, "over");
}
