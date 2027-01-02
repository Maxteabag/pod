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
            "upload-in-room-begin",
            "upload-in-room-whole",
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
    wire.heard("event-message").await;
    all(wire, &["room-stop"]).await;
    wire.heard("event-room-stopped").await;
    all(wire, &["room-resume"]).await;
    wire.heard("event-room-resumed").await;

    let alice = wire.person("alice").clone();
    let host = wire.org.host(&alice).await;
    wire.sign_in("alice-host", &host);
    wire.name("hst_alice", &host.device);
    all(
        wire,
        &[
            "me-host",
            "agent-request",
            "agent-state",
            "agent-state-not-found",
            "agent-answer",
            "agent-answer-again",
            "agent-invite",
            "agent-invite-unknown-host",
            "agent-invite-by-host",
            "message-by-agent",
            "message-agent-seat-required",
            "agent-working",
            "agent-working-by-person",
            "agents",
            "media-in-room",
            "agent-remove",
            "agent-remove-over",
            "dms-list-agent-left",
            "dms-list-host",
        ],
    )
    .await;
    wire.heard("event-dm-updated-agents").await;
    wire.heard("event-agent-working").await;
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

    // She says no to an agent, and its Host hears of it.
    let (alice, host) = (wire.person("alice"), wire.person("alice-host"));
    let agents = format!("/v1/rooms/{}/agents", wire.real("room_alice_carol"));
    let asked = json!({"agent_name":"agent-alice-2"});
    let request = format!("{agents}/request");
    let asked = wire.org.post(&request, host, asked).await.is(201);
    let seat = text(&asked["seat_id"]);
    let answer = format!("{agents}/{seat}/answer");
    let no = json!({"answer":"no"});
    wire.org.post(&answer, alice, no).await.is(200);
    wire.name("seat_declined", &seat);
    wire.exchange("agent-state-declined").await;
    wire.heard("event-dm-updated-agents-host").await;
}

/// alice opens her chats to all of her agents, and thinks better of it.
pub async fn all_her_agents_read(wire: &mut Wire) {
    let bob = wire.person("bob").clone();
    let (room, seat) = (wire.real("room_alice_bob"), wire.real("seat_asked"));
    let seat = format!("/v1/rooms/{room}/agents/{seat}");
    wire.org.ask("DELETE", &seat, &bob).send("").await.is(200);
    all(
        wire,
        &[
            "me-settings-agents",
            "dms-list-agents-read",
            "artifact-seat-required",
            "me-hosts",
            "user-hosts",
            "me-host-patch",
            "me-host-not-found",
        ],
    )
    .await;
    wire.heard("event-me-updated-hosts").await;
    let alice = wire.person("alice").clone();
    let old = wire.org.host(&alice).await;
    wire.name("hst_alice_old", &old.device);
    wire.exchange("me-host-delete").await;
    let other = wire.org.host(&alice).await;
    wire.name("hst_alice_old", &other.device);
    wire.sign_in("alice-host-old", &other);
    wire.exchange("user-host-delete").await;
    wire.exchange("me-signed-out").await;
    let invited = json!({"agents_read_chats":"invited"});
    let ask = wire.org.ask("PATCH", "/v1/me/settings", &alice);
    ask.json(invited).await.is(200);
}

/// The Host of alice was signed in on that phone, so its agent goes with it. The next device of
/// hers begins anew, and bob is told so.
pub async fn a_phone_is_stolen(wire: &mut Wire) {
    let new = wire.person("alice-new").clone();
    wire.exchange("me-device-stolen").await;
    wire.org.post(FRESH, &new, json!({})).await.is(200);
    wire.exchange("dms-list-new-device").await;
    wire.heard("event-dm-updated-device").await;

    // A computer of hers leaves by itself, and is a device of its own.
    let carol = wire.person("carol").clone();
    let computer = wire.org.again(&carol, "alice", "alice computer", "host");
    let computer = computer.await;
    wire.sign_in("alice-computer", &computer);
    wire.name("dev_alice_computer", &computer.device);
    let host = wire.org.host(&computer).await;
    wire.name("hst_alice_computer", &host.device);
    wire.exchange("me-device-sign-out-host").await;
}

pub async fn one_of_them_leaves(wire: &mut Wire) {
    let (carol, bob) = (wire.person("carol").clone(), wire.person("bob").clone());
    wire.org.offboard(&carol, &bob).await;
    wire.exchange("dms-list-peer-left").await;
    wire.exchange("message-peer-inactive").await;
    wire.heard("event-dm-updated-closed").await;
}

/// alice and bob have a room, and she has a Host that none of them let in yet.
async fn two_with_a_host(wire: &mut Wire) -> (Person, Person) {
    let carol = wire.org.found("carol").await;
    wire.sign_in("carol", &carol);
    wire.name("usr_carol", &carol.id);
    for name in ["alice", "bob"] {
        let person = wire.org.join(&carol, name, json!({})).await;
        wire.sign_in(name, &person);
        wire.name(&format!("usr_{name}"), &person.id);
    }
    wire.exchange("dms-open").await;
    let alice = wire.person("alice").clone();
    let host = wire.org.host(&alice).await;
    wire.sign_in("alice-host", &host);
    wire.name("hst_alice", &host.device);
    (alice, host)
}

/// bob takes a copy of something along, and an agent of alice does it for her.
pub async fn something_is_shared_from_it(wire: &mut Wire) {
    two_with_a_host(wire).await;
    all(
        wire,
        &[
            "message-post",
            "media-upload",
            "artifact-create",
            "artifact-copy",
            "artifact-copied",
            "artifact-copy-not-from-a-chat",
            "artifact-copy-stale",
            "agent-invite-for-owner",
            "artifact-copy-may-not",
            "artifact-copy-for-owner",
            "dms-list-shared",
            "room-max-hops",
            "room-max-hops-invalid",
            "dms-list-max-hops",
        ],
    )
    .await;
    wire.heard("event-dm-updated-shared").await;
    wire.heard("event-dm-updated-max-hops").await;
}

/// alice sends the notes to a room for more than two. bob is in it, and carol only sees it.
pub async fn they_talk_in_a_group(wire: &mut Wire) {
    let (alice, _) = two_with_a_host(wire).await;
    wire.exchange("rooms-create-group").await;
    let room = wire.real("room_team").to_string();
    let notes = json!({"title":"Notes","content":"# Notes","content_type":"text/markdown",
        "scope":format!("room:{room}")});
    let notes = wire.org.post("/v1/artifacts", &alice, notes).await.is(201);
    wire.name("art_notes", &text(&notes["id"]));
    let path = format!("/v1/rooms/{room}/messages");
    let said = json!({"body":"Here are the notes","artifacts":[notes["id"]]});
    wire.org.post(&path, &alice, said).await.is(201);
    all(
        wire,
        &[
            "rooms-list",
            "rooms-list-host",
            "rooms-list-not-in-it",
            "read-in-group",
            "read-not-in-group",
        ],
    )
    .await;
    wire.heard("event-room-notice-read").await;
}

/// An agent of alice lets agents in and writes in her name, as far as she leaves that to them.
pub async fn an_agent_does_it_for_her(wire: &mut Wire) {
    let (alice, host) = two_with_a_host(wire).await;
    all(
        wire,
        &[
            "agent-invite-may-not",
            "agent-invite-for-owner",
            "dms-open-for-owner",
            "message-in-owners-name-may-not",
            "me-settings-acts",
            "message-in-owners-name",
        ],
    )
    .await;
    let path = format!("/v1/me/hosts/{}", host.device);
    let off = json!({"for_owner":false});
    let ask = wire.org.ask("PATCH", &path, &alice);
    ask.json(off).await.is(200);
    wire.exchange("host-may-not").await;
}

/// An agent of hers goes on from her next computer, and from one that the organization runs.
pub async fn an_agent_goes_on_elsewhere(wire: &mut Wire) {
    let (alice, old) = two_with_a_host(wire).await;
    let new = wire.org.host(&alice).await;
    wire.sign_in("alice-host-new", &new);
    wire.name("hst_alice_new", &new.device);
    let made = json!({"id":"hst_managed","user_id":alice.id,"host_name":"host-managed",
        "host_url":"https://host.example.test","host_token":"test-owner-key"});
    let made = wire
        .org
        .post("/v1/managed-hosts", wire.person("carol"), made);
    made.await.is(201);
    let given = json!({"host_id":"hst_managed"});
    let given = wire.org.post("/v1/me/host/credential", &alice, given).await;
    let managed = Person {
        token: text(&given.is(201)["org_token"]),
        ..alice.clone()
    };
    wire.name("hst_managed", "hst_managed");
    wire.sign_in("alice-host-managed", &managed);
    all(
        wire,
        &[
            "message-post",
            "agent-invite-for-owner",
            "agent-move",
            "agent-move-gone",
            "agent-move-there",
            "agent-move-by-owner",
            "dms-list-agent-moved",
        ],
    )
    .await;
    // It comes back. Meanwhile she lets in one of its name from the first computer.
    let agents = format!("/v1/rooms/{}/agents", wire.real("room_alice_bob"));
    let moves = format!("{agents}/{}/move", wire.real("seat_for_owner"));
    let back = json!({"host_id":new.device});
    wire.org.post(&moves, &managed, back).await.is(200);
    let other = json!({"host_id":old.device,"agent_name":"agent-alice"});
    wire.org.post(&agents, &alice, other).await.is(201);
    all(
        wire,
        &[
            "agent-move-seat-exists",
            "agent-move-asks",
            "agent-move-answer-lost",
            "agent-answer-moved",
        ],
    )
    .await;
}
