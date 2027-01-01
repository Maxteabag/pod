use super::*;

pub async fn all(wire: &mut Wire, files: &[&str]) {
    for file in files {
        wire.exchange(file).await;
    }
}

/// alice writes to bob, sends him a file and lets agents of hers in.
pub async fn two_people_talk(wire: &mut Wire) {
    let carol = wire.org.found("carol").await;
    wire.sign_in("carol", &carol);
    wire.name("usr_carol", &carol.id);
    for (name, more) in [
        ("alice", json!({"groups":["engineering"]})),
        ("bob", json!({"groups":["engineering"]})),
        ("dave", json!({"role":"external_guest"})),
    ] {
        let person = wire.org.join(&carol, name, more).await;
        wire.sign_in(name, &person);
        wire.name(&format!("usr_{name}"), &person.id);
    }
    all(
        wire,
        &[
            "dms-open",
            "dms-open-again",
            "dms-open-self",
            "dms-open-unknown",
            "dms-open-guest",
            "push-put",
            "push-put-invalid",
            "message-post",
        ],
    )
    .await;
    wire.pushed("push-message").await;
    all(
        wire,
        &[
            "message-post-retry",
            "message-agent-not-allowed",
            "dms-list",
            "read",
            "settings",
            "settings-invalid",
            "settings-empty",
        ],
    )
    .await;
    for event in ["room-notice", "dm-updated-read", "dm-updated-settings"] {
        wire.heard(&format!("event-{event}")).await;
    }
    all(
        wire,
        &[
            "media-upload",
            "artifact-create",
            "artifact-dm-scope-required",
            "artifacts-in-room",
            "artifacts-everywhere",
            "message-with-file",
            "message-artifact-not-readable",
            "history-tail",
            "history-before",
            "history-after",
            "history-paging-invalid",
            "dms-search",
            "dms-search-empty-query",
        ],
    )
    .await;

    let alice = wire.person("alice").clone();
    let host = wire.org.host(&alice).await;
    wire.sign_in("alice-host", &host);
    wire.name("hst_alice", &host.device);
    all(
        wire,
        &[
            "me-host",
            "agent-request",
            "agent-answer",
            "agent-answer-again",
            "agent-invite",
            "agent-invite-unknown-host",
            "agent-invite-by-host",
            "message-by-agent",
            "message-agent-seat-required",
            "agents",
            "media-in-room",
            "agent-remove",
            "dms-list-host",
        ],
    )
    .await;
    wire.heard("event-dm-updated-agents").await;
}

pub async fn nobody_else_does(wire: &mut Wire) {
    let carol = wire.person("carol").clone();
    for (name, kind) in [
        ("alice-new", "app"),
        ("alice-old", ""),
        ("alice-host-session", "host"),
    ] {
        let device = wire.org.again(&carol, "alice", name, kind).await;
        wire.sign_in(name, &device);
    }
    all(
        wire,
        &[
            "room-forbidden",
            "room-not-found",
            "dms-outsider",
            "artifact-forbidden",
            "artifacts-room-forbidden",
            "media-forbidden",
            "device-not-approved",
            "app-update-required",
            "person-required",
            "dms-open-by-host",
            "agent-take-back",
            "dms-open-by-host-unnamed",
            "rooms-dm-needs-two-people",
            "rooms-dm-group-forbidden",
            "rooms-dm-guest-forbidden",
            "invite-dm-forbidden",
            "push-delete",
            "peer-card",
        ],
    )
    .await;
}

/// The Host of alice was signed in on that phone, so its agent goes with it. The next device of
/// hers begins anew, and bob is told so.
pub async fn a_phone_is_lost(wire: &mut Wire) {
    let alice = wire.person("alice").clone();
    let path = format!("/v1/devices/{}", alice.device);
    let new = wire.person("alice-new").clone();
    wire.org.ask("DELETE", &path, &new).send("").await.is(200);
    wire.org.post(FRESH, &new, json!({})).await.is(200);
    wire.exchange("dms-list-new-device").await;
    wire.heard("event-dm-updated-device").await;
}

pub async fn one_of_them_leaves(wire: &mut Wire) {
    let (carol, bob) = (wire.person("carol").clone(), wire.person("bob").clone());
    wire.org.offboard(&carol, &bob).await;
    wire.exchange("dms-list-peer-left").await;
    wire.exchange("message-peer-inactive").await;
    wire.heard("event-dm-updated-closed").await;
}
