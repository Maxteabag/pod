use super::*;

/// Carol founds the organization, alice and bob join it, and dave comes as a guest.
async fn found(wire: &mut Wire) -> Person {
    let carol = wire.org.found("carol").await;
    wire.sign_in("carol", &carol);
    wire.name("usr_carol", &carol.id);
    carol
}

async fn invite(wire: &mut Wire, code: &str, name: &str) {
    let carol = wire.person("carol").clone();
    let groups = json!({"groups":["engineering"]});
    let made = wire.org.code(&carol, name, groups).await;
    wire.name(code, &made);
}

pub async fn member_profiles(wire: &mut Wire) {
    let carol = found(wire).await;
    wire.exchange("invite-create").await;
    invite(wire, "code_alice", "alice").await;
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

    invite(wire, "code_alice_again", "alice").await;
    wire.exchange("auth-join-again").await;
    wire.exchange("me-devices").await;
    wire.exchange("me-device-approve").await;
    wire.exchange("me-device-not-found").await;
    wire.heard("event-me-updated-devices").await;
    for step in ["", "-invalid", "-empty"] {
        wire.exchange(&format!("me-settings{step}")).await;
    }
    wire.heard("event-me-updated-settings").await;
    let ask = wire.org.ask("PATCH", "/v1/me/settings", &alice);
    ask.json(json!({"new_devices":"ask"})).await.is(200);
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

/// carol leaves it to the members what their own Hosts do, and nobody else decides that for her.
pub async fn the_owner_leaves_it_to_them(wire: &mut Wire) {
    let carol = found(wire).await;
    let groups = json!({"groups":["engineering"]});
    let alice = wire.org.join(&carol, "alice", groups).await;
    wire.name("usr_alice", &alice.id);
    wire.sign_in("alice-host", &wire.org.host(&alice).await);
    let admin = json!({"role":"org_admin"});
    wire.sign_in("erin", &wire.org.join(&carol, "erin", admin).await);
    for step in [
        "bundle",
        "policy-put",
        "bundle-owner-decides",
        "policy-put-by-admin",
        "policy-put-unknown",
    ] {
        wire.exchange(step).await;
    }
    wire.sign_in("carol-host-session", &wire.org.as_host(&carol).await);
    wire.exchange("policy-put-by-host").await;
}

/// Signing in at an identity provider answers in the same words.
#[tokio::test]
async fn a_sign_in_at_the_provider_answers_as_joining_does() {
    let mut wire = Wire::new("people-v1");
    let carol = found(&mut wire).await;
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
