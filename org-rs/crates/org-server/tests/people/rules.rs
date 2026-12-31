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
