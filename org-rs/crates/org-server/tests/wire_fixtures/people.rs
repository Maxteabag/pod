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

    // An agent of carol's does for her on her own Host what she does in her app, and an administrator.
    let host = wire.org.host(&carol).await;
    wire.sign_in("carol-host", &host);
    wire.name("hst_carol", &host.device);
    wire.name("dev_carol_phone", &carol.device);
    wire.exchange("invite-create-by-agent").await;
    wire.exchange("invite-create-by-host").await;
    for step in ["user-role-asks", "approvals-act", "approval-act-yes"] {
        wire.exchange(step).await;
    }
    wire.exchange("me-settings-by-agent").await;
    wire.exchange("me-settings-by-agent-asks").await;
    wire.exchange("me-device-last-app").await;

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
    wire.exchange("me-device-sign-out").await;
    let path = format!("/v1/devices/{}", wire.real("dev_alice_desktop"));
    let ask = wire.org.ask("DELETE", &path, &new);
    ask.send("").await.is(200);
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

/// A device asks with this code, and the examples know what it waits with by this name.
async fn asks(wire: &mut Wire, code: &str, name: &str, wait: &str) {
    let nobody = Person::nobody();
    let body = json!({"code":wire.real(code),"device_name":name,"device_kind":"app"});
    let asked = wire.org.post("/v1/auth/device/join", &nobody, body).await;
    wire.name(wait, &text(&asked.is(202)["wait_token"]));
}

/// A code that this member shows on a device, and what the examples call it.
async fn shown(wire: &mut Wire, who: &str, id: &str, code: &str) {
    let who = wire.person(who).clone();
    let shown = wire.org.post("/v1/me/devices/codes", &who, json!({})).await;
    let shown = shown.is(201);
    wire.name(id, &text(&shown["code_id"]));
    wire.name(code, &text(&shown["code"]));
}

/// alice lets in her iPhone by herself, and nobody else with it.
pub async fn the_next_device_is_let_in(wire: &mut Wire) {
    let carol = found(wire).await;
    let groups = json!({"groups":["engineering"]});
    let alice = wire.org.join(&carol, "alice", groups).await;
    wire.sign_in("alice", &alice);
    wire.name("usr_alice", &alice.id);
    wire.name("dev_alice_phone", &alice.device);
    for step in [
        "code-show",
        "code-open",
        "code-not-taken",
        "join-invalid-name",
        "join",
        "join-used",
        "code-asking",
        "join-waiting",
        "code-answer",
        "code-answered",
    ] {
        wire.exchange(&format!("device-{step}")).await;
    }
    let joined = wire.exchange("device-join-let-in").await;
    wire.sign_in("alice-iphone", &signed_in(&joined));
    wire.exchange("device-code-not-found").await;
    wire.exchange("me-devices-let-in").await;

    // An agent on her computer asks her for the next ones. She shows a code for the phone, as above.
    let host = wire.org.host(&alice).await;
    wire.sign_in("alice-host", &host);
    wire.name("hst_alice", &host.device);
    wire.exchange("device-ask").await;
    wire.heard("event-me-updated-device-asks").await;
    let laptop = json!({"host_name":"alice-laptop","mode":"personal"});
    let start = "/v1/auth/device/start";
    let laptop = wire.org.post(start, &Person::nobody(), laptop).await;
    wire.name("K7PX-3MQA", &text(&laptop.is(200)["user_code"]));
    for step in [
        "ask-computer",
        "asks",
        "ask-answer",
        "ask-answered",
        "ask-state",
        "ask-in-app",
    ] {
        wire.exchange(&format!("device-{step}")).await;
    }

    let path = format!("/v1/me/hosts/{}", host.device);
    let out = wire.org.ask("DELETE", &path, &alice).send("").await;
    assert_eq!(out.status, 204);

    shown(wire, "alice", "dvc_alice_next", "H3WT-9RKD").await;
    asks(wire, "H3WT-9RKD", "bob phone", "pod_rt_bob_waits").await;
    wire.exchange("device-code-answer-no").await;
    wire.exchange("device-join-refused").await;
    shown(wire, "alice", "dvc_alice_old", "T4WD-H9RC").await;
    shown(wire, "alice", "dvc_alice_new", "M6ZB-P7YN").await;
    wire.exchange("device-join-expired").await;
    wire.exchange("device-code-by-agent").await;

    // The phone is stolen, and somebody let in a tablet with it.
    asks(wire, "M6ZB-P7YN", "alice tablet", "pod_rt_tablet_waits").await;
    let yes = format!("/v1/me/devices/codes/{}/answer", wire.real("dvc_alice_new"));
    let yes = wire.org.post(&yes, &alice, json!({"let_in":true})).await;
    yes.is(200);
    let waits = json!({"wait_token":wire.real("pod_rt_tablet_waits")});
    let poll = "/v1/auth/device/join/poll";
    let tablet = wire.org.post(poll, &Person::nobody(), waits).await.is(200);
    wire.name("dev_alice_tablet", &text(&tablet["device_id"]));
    // She is not sure of the laptop either, which was allowed to read on that phone.
    let laptop = wire.org.again(&carol, "alice", "alice laptop", "app").await;
    wire.org.approve(&alice, &laptop).await.is(200);
    wire.name("dev_alice_laptop", &laptop.device);
    wire.exchange("me-device-stolen-with-others").await;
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
    // An administrator lets in each device, and no member does it by themselves.
    wire.exchange("policy-put-device-codes").await;
    wire.sign_in("alice", &alice);
    wire.exchange("device-code-forbidden").await;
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
