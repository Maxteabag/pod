//! What the owner of an organization leaves to its members about their own Hosts.
use super::*;
use org_core::{canonical_json_bytes, OrgSigningKey};

const POLICY: &str = "/v1/policies/org";
const BUNDLE: &str = "/v1/bundle";

/// What the signed bundle says of the two, first of contact details and then of an agent's reading.
async fn rules(org: &Org, who: &Person) -> [String; 2] {
    let mut bundle = org.get(BUNDLE, who).await;
    let signature = bundle.as_object_mut().unwrap().remove("signature");
    let key = org.state.signing_key.public_key_b64();
    let signed = canonical_json_bytes(&bundle);
    let signature = text(&signature.unwrap());
    assert!(OrgSigningKey::verify_b64(&key, &signed, &signature));
    ["contact_details", "personal_agent_read"].map(|rule| text(&bundle[rule]))
}

#[tokio::test]
async fn what_nobody_decided_or_understands_is_strict() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let host = org.host(&alice).await;
    for stored in [
        None,
        Some("{}"),
        Some(r#"{"contact_details":"owners_decide","personal_agent_read":"always"}"#),
        Some(r#"{"contact_details":null,"personal_agent_read":""}"#),
    ] {
        org.sql("DELETE FROM org_meta WHERE key = 'org_policy'");
        if let Some(stored) = stored {
            org.sql(&format!(
                "INSERT INTO org_meta (key, value) VALUES ('org_policy', '{stored}')"
            ));
        }
        for who in [&alice, &host] {
            assert_eq!(rules(&org, who).await, ["scrub", "never"], "{stored:?}");
        }
    }
}

#[tokio::test]
async fn whoever_saves_the_policy_changes_neither_without_the_owner() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let erin = org.join(&carol, "erin", json!({"role":"org_admin"})).await;
    let alice = org.join(&carol, "alice", json!({})).await;
    let host = org.host(&alice).await;
    let puts = |who: &Person, policy: Value| org.ask("PUT", POLICY, who).json(policy);

    let first = org.read(BUNDLE, &host).await.header("etag").to_string();
    let strict = json!({"contact_details":"scrub"});
    puts(&erin, strict).await.is(200);
    let open = json!({"contact_details":"owner_decides"});
    puts(&erin, open.clone())
        .await
        .refused(403, "owner_required");
    puts(&carol, open.clone()).await.is(200);
    assert_eq!(rules(&org, &host).await, ["owner_decides", "never"]);
    // A Host that has the bundle from before is given another one.
    let ask = org
        .ask("GET", BUNDLE, &host)
        .header("if-none-match", &first);
    ask.send("").await.is(200);

    // One console saves all that it read, and an older one leaves out what it does not know.
    let read = org.get(POLICY, &erin).await["policy"].take();
    for policy in [read, json!({"denied_tools":["send_email"]})] {
        puts(&erin, policy).await.is(200);
        assert_eq!(rules(&org, &host).await, ["owner_decides", "never"]);
    }
    let closed = json!({"contact_details":"scrub"});
    puts(&erin, closed.clone())
        .await
        .refused(403, "owner_required");
    puts(&carol, closed).await.is(200);
    assert_eq!(rules(&org, &host).await, ["scrub", "never"]);

    let written = org.look(
        "SELECT json_group_array(json_extract(metadata_json, '$.contact_details') ORDER BY seq)
         FROM audit_log WHERE action = 'policy.org_update'",
    );
    let open = "owner_decides";
    assert_eq!(written, json!(["scrub", open, open, open, "scrub"]));
}

/// Whether the server says that a member may let in a device by themselves.
async fn names_codes(org: &Org) -> bool {
    let card = org.get("/v1/peers/self/card", &Person::nobody()).await;
    let named = card["capabilities"].as_array().unwrap();
    named.contains(&json!("device_codes"))
}

/// A company that signs its people in at a provider counts on that one seeing each sign-in.
#[tokio::test]
async fn with_a_provider_an_administrator_lets_in_each_device_unless_the_owner_says_otherwise() {
    let org = Org::memory();
    let carol = org.found("carol").await;
    let erin = org.join(&carol, "erin", json!({"role":"org_admin"})).await;
    let puts = |who: &Person, policy: Value| org.ask("PUT", POLICY, who).json(policy);
    let code = || org.post(codes::CODES, &erin, json!({}));
    assert!(names_codes(&org).await);
    code().await.is(201);

    let _idp = Idp::of(&org, &carol).await;
    assert!(!names_codes(&org).await);
    code().await.refused(403, "org_policy_forbids");
    let open = json!({"device_codes":"owner_decides"});
    puts(&erin, open.clone())
        .await
        .refused(403, "owner_required");
    puts(&carol, json!({"device_codes":"always"}))
        .await
        .refused(400, "invalid_device_codes");
    puts(&carol, open).await.is(200);
    assert!(names_codes(&org).await);
    let shown = code().await.is(201);
    // Whoever does not know the rule saves the policy without it.
    puts(&erin, json!({})).await.is(200);
    assert!(names_codes(&org).await);

    let asks = json!({"code":shown["code"],"device_name":"erin phone","device_kind":"app"});
    let nobody = Person::nobody();
    let asks = org.post("/v1/auth/device/join", &nobody, asks).await;
    asks.is(202);
    puts(&carol, json!({"device_codes":"never"})).await.is(200);
    assert!(!names_codes(&org).await);
    let answer = format!("{}/{}/answer", codes::CODES, text(&shown["code_id"]));
    let yes = org.post(&answer, &erin, json!({"let_in":true})).await;
    yes.refused(403, "org_policy_forbids");
}
