use super::*;

/// Carol founds the organization, alice and bob join it, and dave comes as a guest.
async fn story() -> Wire {
    let mut wire = Wire::new(Org::memory(), "people-v1");
    let carol = wire.org.found("carol").await;
    wire.sign_in("carol", &carol);
    wire.name("usr_carol", &carol.id);
    wire
}

async fn invite(wire: &mut Wire, code: &str, name: &str) {
    let carol = wire.person("carol").clone();
    let groups = json!({"groups":["engineering"]});
    let made = wire.org.code(&carol, name, groups).await;
    wire.name(code, &made);
}

#[tokio::test]
async fn member_profiles() {
    let mut wire = story().await;
    let carol = wire.person("carol").clone();

    invite(&mut wire, "code_alice", "alice").await;
    let joined = wire.exchange("auth-join").await;
    let alice = signed_in(&joined);
    wire.sign_in("alice", &alice);
    wire.name("pod_rt_alice_phone", &alice.refresh);
    wire.exchange("auth-device-kind-invalid").await;
    let fresh = wire.exchange("auth-refresh").await;
    let alice = Person {
        token: text(&fresh["access_token"]),
        refresh: text(&fresh["refresh_token"]),
        ..alice
    };
    wire.sign_in("alice", &alice);

    let bob = json!({"groups":["engineering"]});
    let bob = wire.org.join(&carol, "bob", bob).await;
    wire.sign_in("bob", &bob);
    wire.name("usr_bob", &bob.id);
    wire.heard("event-member-updated-joined").await;

    wire.exchange("me-new").await;
    wire.exchange("me-patch").await;
    wire.heard("event-member-updated-profile").await;
    for refused in [
        "stale",
        "revision-required",
        "empty",
        "invalid-name",
        "invalid-bio",
    ] {
        wire.exchange(&format!("me-patch-{refused}")).await;
    }
    wire.exchange("me-avatar-unsupported").await;
    wire.exchange("me-avatar-too-large").await;
    wire.exchange("me-avatar-put").await;
    for read in [
        "me",
        "members",
        "members-search",
        "members-page",
        "members-next-page",
    ] {
        wire.exchange(read).await;
    }
    for read in ["member", "member-not-found", "member-avatar"] {
        wire.exchange(read).await;
    }
    let guest = json!({"role":"external_guest"});
    let dave = wire.org.join(&carol, "dave", guest).await;
    wire.sign_in("dave", &dave);
    wire.exchange("members-guest-forbidden").await;

    invite(&mut wire, "code_alice_again", "alice").await;
    wire.exchange("auth-join-again").await;
    wire.exchange("me-devices").await;
    wire.exchange("me-device-approve").await;
    wire.exchange("me-device-not-found").await;
    let new = wire.org.again(&carol, "alice", "alice new", "app").await;
    wire.sign_in("alice-new", &new);
    wire.name("dev_alice_new", &new.device);
    wire.exchange("me-start-fresh-refused").await;
    for device in [&alice.device, &wire.real("dev_alice_desktop").to_string()] {
        let path = format!("/v1/devices/{device}");
        let ask = wire.org.ask("DELETE", &path, &new);
        ask.send("").await.is(200);
    }
    wire.exchange("me-start-fresh").await;

    // Her phone is gone, and the new device goes on with the profile.
    wire.sign_in("alice", &new);
    wire.exchange("me-avatar-delete").await;
    let path = format!("/v1/users/{}", bob.id);
    let role = json!({"role":"group_admin"});
    let ask = wire.org.ask("PATCH", &path, &carol);
    ask.json(role).await.is(200);
    wire.sign_in("alice", &new);
    wire.heard("event-member-updated-role").await;
    wire.org.offboard(&carol, &bob).await;
    wire.heard("event-member-updated-left").await;
}

/// Signing in at an identity provider answers in the same words.
#[tokio::test]
async fn a_sign_in_at_the_provider_answers_as_joining_does() {
    let mut wire = story().await;
    let carol = wire.person("carol").clone();
    invite(&mut wire, "code_alice", "alice").await;
    let joined = wire.exchange("auth-join").await;
    let idp = Idp::of(&wire.org, &carol).await;
    let signed = idp.sign_in(&wire.org, "bob", json!({})).await.is(200);
    let fields = |answer: &Value| -> Vec<String> {
        let own = answer.as_object().unwrap().keys();
        let user = answer["user"].as_object().unwrap().keys();
        let mut fields: Vec<_> = own.chain(user).cloned().collect();
        fields.sort();
        fields
    };
    assert_eq!(fields(&signed), fields(&joined));
}
