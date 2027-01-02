use super::*;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;

/// What each device is reached by.
fn reached(org: &Org) -> Value {
    org.look(
        "SELECT json_group_object(device_id, json_array(alert, voip)) FROM push_devices
         WHERE device_id IN (SELECT id FROM devices)",
    )
}

async fn one() -> (Org, Person, Person) {
    let org = with_phones(
        AppState::new_in_memory("org-alpha").unwrap(),
        &Arc::default(),
    );
    let carol = org.found("carol").await;
    let bob = org.join(&carol, "bob", json!({})).await;
    (org, carol, bob)
}

#[tokio::test]
async fn an_app_says_how_its_phone_is_reached_and_takes_it_back() {
    let (org, _, bob) = one().await;
    let mut body = registration("bob");
    body["voip_grant"] = json!("pg1.bob-voip");
    body["features"] = json!(["org_call/1"]);
    let answer = register(&org, &bob, body).await.is(200);
    let expected = json!({"registered":true,"platform":"ios","environment":"production",
        "previews":false,"features":["org_call/1"],"sealed":false});
    assert_eq!(answer, expected);
    assert_eq!(
        reached(&org),
        json!({ &bob.device: ["pg1.bob", "pg1.bob-voip"] })
    );

    // The next one is instead of it, and not on top of it.
    let body = json!({"platform":"ios","environment":"sandbox","alert_grant":"pg1.new"});
    let answer = register(&org, &bob, body).await.is(200);
    assert_eq!(answer["environment"], "sandbox");
    assert_eq!(answer["features"], json!([]));
    assert_eq!(reached(&org), json!({ &bob.device: ["pg1.new", null] }));

    for _ in 0..2 {
        let gone = org.ask("DELETE", PUSH, &bob).send("").await.is(200);
        assert_eq!(gone, json!({"registered":false}));
    }
    assert_eq!(reached(&org), json!({}));
}

/// It goes back to the app as it was said, for the app looks it up among those that it knows.
#[tokio::test]
async fn the_address_of_the_organization_may_have_its_port() {
    let (org, _, bob) = one().await;
    for origin in [
        "https://org-alpha.example.test:443",
        "HTTPS://Org-Alpha.example.test/",
        "http://127.0.0.1:80",
        "http://127.0.0.1:8080",
        "https://[2001:DB8::1]:443",
    ] {
        let mut body = registration("bob");
        body["origin"] = json!(origin);
        register(&org, &bob, body).await.is(200);
        let kept = org.look("SELECT json_array(origin) FROM push_devices");
        assert_eq!(kept, json!([origin]));
    }
}

#[tokio::test]
async fn what_is_no_way_to_a_phone_is_refused() {
    let (org, _, bob) = one().await;
    let long = "x".repeat(513);
    let key = |bytes: usize| URL_SAFE_NO_PAD.encode(vec![9; bytes]);
    for (field, value) in [
        ("platform", json!("pager")),
        ("environment", json!("test")),
        ("alert_grant", Value::Null),
        ("alert_grant", json!("")),
        ("alert_grant", json!("pg1.with a blank")),
        ("alert_grant", json!("pg1.with\na line")),
        ("alert_grant", json!(long)),
        ("voip_grant", json!("pg1.ø")),
        ("features", json!([""])),
        ("features", json!([long])),
        ("features", json!(vec!["org_call/1"; 33])),
        ("origin", json!("org-alpha.example.test")),
        ("origin", json!("file:///etc")),
        ("origin", json!("https://org-alpha.example.test/a?b=c")),
        ("origin", json!("https://org-alpha.example.test:443/a")),
        ("origin", json!("https://bob@org-alpha.example.test:443")),
        ("origin", json!(format!("https://{long}.example.test"))),
        ("sealing_key", json!("")),
        ("sealing_key", json!(key(31))),
        ("sealing_key", json!(key(33))),
        ("sealing_key", json!(format!("{}=", key(32)))),
        // What is sealed with this one can be read by anybody.
        ("sealing_key", json!("A".repeat(43))),
    ] {
        let mut body = registration("bob");
        body[field] = value.clone();
        let refused = register(&org, &bob, body).await;
        assert_eq!(refused.status, 400, "{field}: {value}");
        refused.refused(400, "invalid_push");
    }
    assert_eq!(reached(&org), json!({}));
}

#[tokio::test]
async fn only_an_app_of_the_member_themselves_is_told_things() {
    let (org, carol, bob) = one().await;
    let host = org.host(&bob).await;
    let runner = org.runner(&carol, "machine", &[]).await;
    let new = org.again(&carol, "bob", "bob new", "app").await;
    let old = org.again(&carol, "bob", "bob old", "").await;
    let held = org.again(&carol, "bob", "bob host", "host").await;
    for (who, status, code) in [
        (&host, 403, "person_required"),
        (&runner, 403, "person_required"),
        (&held, 403, "person_required"),
        (&new, 403, "device_not_approved"),
        (&old, 403, "app_update_required"),
        (&Person::nobody(), 401, "missing_authorization"),
    ] {
        let refused = register(&org, who, registration("bob")).await;
        refused.refused(status, code);
        let refused = org.ask("DELETE", PUSH, who).send("").await;
        refused.refused(status, code);
    }
    assert_eq!(reached(&org), json!({}));
}

/// One phone has one member at a time in an organization, the one who signed in last.
#[tokio::test]
async fn a_phone_that_goes_to_another_member_is_told_of_theirs_alone() {
    let (org, carol, bob) = one().await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let mut body = registration("phone");
    body["voip_grant"] = json!("pg1.phone-voip");
    register(&org, &bob, body.clone()).await.is(200);
    register(&org, &alice, body.clone()).await.is(200);
    let of_alice = json!({ &alice.device: ["pg1.phone", "pg1.phone-voip"] });
    assert_eq!(reached(&org), of_alice);
    // One of the two is enough to tell that it is the same phone.
    body["alert_grant"] = json!("pg1.phone-new");
    register(&org, &bob, body).await.is(200);
    let of_bob = json!({ &bob.device: ["pg1.phone-new", "pg1.phone-voip"] });
    assert_eq!(reached(&org), of_bob);
}

#[tokio::test]
async fn it_ends_with_the_device() {
    let (org, carol, bob) = one().await;
    let mut devices = Vec::new();
    for name in ["first", "second", "third"] {
        let device = org.second(&carol, &bob, "bob").await;
        register(&org, &device, registration(name)).await.is(200);
        devices.push(device);
    }
    let left = || reached(&org).as_object().unwrap().len();
    let path = format!("/v1/devices/{}", devices[0].device);
    org.ask("DELETE", &path, &bob).send("").await.is(200);
    assert_eq!(left(), 2);
    // An app that turns out to be a Host.
    let refresh = json!({"refresh_token":devices[1].refresh,"device_kind":"host"});
    let nobody = Person::nobody();
    org.post("/v1/auth/refresh", &nobody, refresh).await.is(200);
    assert_eq!(left(), 1);
    org.offboard(&carol, &bob).await;
    assert_eq!(left(), 0);
}

#[tokio::test]
async fn how_a_phone_is_reached_is_told_to_nobody() {
    let scene = Scene::new().await;
    let Scene {
        org, carol, bob, ..
    } = &scene;
    scene.say(&scene.alice, "hello").await;
    scene.told().await;
    let mut said = String::new();
    for (path, who) in [
        (DEVICES, bob),
        (ME, bob),
        ("/v1/audit?limit=500", carol),
        ("/v1/compliance/snapshot", carol),
        ("/v1/users", carol),
    ] {
        said += &org.get(path, who).await.to_string();
    }
    said += &text(&org.look("SELECT coalesce(group_concat(data_json), '') FROM org_events"));
    assert!(said.contains(&bob.device));
    assert!(!said.contains("pg1."), "{said}");
}

#[tokio::test]
async fn without_a_way_to_phones_nothing_is_promised() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let bob = org.join(&carol, "bob", json!({})).await;
    let card = "/v1/peers/self/card";
    let can = |card: Value| card["capabilities"].to_string().contains("org_push");
    assert!(!can(org.get(card, &bob).await));
    let refused = register(&org, &bob, registration("bob")).await;
    refused.refused(503, "push_unavailable");
    org.ask("DELETE", PUSH, &bob).send("").await.is(200);
    let (org, _, bob) = one().await;
    assert!(can(org.get(card, &bob).await));
}

/// Nobody can call it yet, and it is sent no words that could be sealed.
#[tokio::test]
async fn an_android_phone_is_reached_by_its_leave_and_by_nothing_else() {
    let (org, _, bob) = one().await;
    let answer = register(&org, &bob, android("bob")).await.is(200);
    let expected = json!({"registered":true,"platform":"android","environment":"production",
        "previews":false,"features":[],"sealed":false});
    assert_eq!(answer, expected);
    assert_eq!(reached(&org), json!({ &bob.device: ["pg1.bob", null] }));
    // A version from before would send along what is kept here.
    let mut body = android("bob");
    body["previews"] = json!(true);
    body["origin"] = json!("https://org-alpha.example.test");
    register(&org, &bob, body).await.is(200);
    let kept = org.look("SELECT json_array(previews, origin) FROM push_devices");
    assert_eq!(kept, json!([0, null]));
    for (field, value) in [
        ("alert_grant", Value::Null),
        ("voip_grant", json!("pg1.bob-voip")),
        ("alert_token", json!("0123456789abcdef".repeat(4))),
        ("voip_token", json!("0123456789abcdef".repeat(4))),
        ("sealing_key", json!(URL_SAFE_NO_PAD.encode([9; 32]))),
    ] {
        let mut body = android("bob");
        body[field] = value;
        let refused = register(&org, &bob, body).await;
        assert_eq!(refused.status, 400, "{field}");
        refused.refused(400, "invalid_push");
    }
}

/// With a key of the operator's own a phone is reached by its token, and a leave for the relay is
/// of no use.
#[tokio::test]
async fn the_way_decides_what_a_phone_is_reached_by() {
    let phones = Arc::new(Phones {
        by_token: true,
        ..Phones::default()
    });
    let org = with_phones(AppState::new_in_memory("org-alpha").unwrap(), &phones);
    let bob = org.found("bob").await;
    register(&org, &bob, registration("bob"))
        .await
        .refused(400, "invalid_push");
    let token = "0123456789abcdef".repeat(4);
    let mut body = registration("bob");
    for wrong in ["not hexadecimal", "abcd", &token[1..]] {
        body["alert_token"] = json!(wrong);
        let refused = register(&org, &bob, body.clone()).await;
        refused.refused(400, "invalid_push");
    }
    body["alert_token"] = json!(token.to_uppercase());
    body["voip_token"] = json!(token);
    register(&org, &bob, body).await.is(200);
    assert_eq!(reached(&org), json!({ &bob.device: [token, token] }));
    // That key is Apple's, and its app can see so before it asks.
    let card = org.get("/v1/peers/self/card", &bob).await;
    assert!(!card["capabilities"].to_string().contains("android_push"));
    let refused = register(&org, &bob, android("bob")).await;
    refused.refused(503, "push_unavailable");
}
