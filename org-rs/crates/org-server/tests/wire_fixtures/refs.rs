//! A podcast of alice's, which bob changes with her, and a plan of their group: who these are for,
//! and how that ends.
use super::dms::all;
use super::*;

/// alice and bob are in a group, carol owns the organization, and dave is a guest.
async fn everybody_is_there(wire: &mut Wire) {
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
    for name in ["alice", "bob"] {
        let host = wire.org.host(&wire.person(name).clone()).await;
        wire.sign_in(&format!("{name}-host"), &host);
    }
}

/// A file of alice's that the examples only name.
async fn has_file(wire: &mut Wire, name: &str, kind: &str, bytes: impl Into<Vec<u8>>) {
    let alice = wire.person("alice").clone();
    let ask = wire.org.ask("POST", "/v1/media", &alice);
    let bytes: Vec<u8> = bytes.into();
    let sent = ask.header("content-type", kind).send(bytes).await.is(201);
    wire.name(name, &text(&sent["media_id"]));
}

/// An artifact of alice's that the examples only name.
async fn has_artifact(wire: &mut Wire, name: &str, fields: Value) {
    let alice = wire.person("alice").clone();
    let made = wire.org.post("/v1/artifacts", &alice, fields).await.is(201);
    wire.name(name, &text(&made["id"]));
}

pub async fn alice_shares_a_podcast(wire: &mut Wire) {
    everybody_is_there(wire).await;
    for name in ["med_opening", "med_plans"] {
        has_file(wire, name, "audio/mpeg", name).await;
    }
    for name in ["med_cover", "med_picture"] {
        has_file(wire, name, "image/png", name).await;
    }
    has_file(wire, "med_episode_two", "audio/mpeg", vec![0; 5000]).await;
    has_file(wire, "med_episode_three", "audio/mpeg", vec![0; 6000]).await;
    let alice = wire.person("alice").clone();
    let lecture =
        json!({"content_type":"audio/mpeg","bytes":8000,"client_upload_id":"lecture.mp3"});
    let lecture = wire.org.post("/v1/media/uploads", &alice, lecture).await;
    wire.name("upl_lecture", &text(&lecture.is(201)["upload_id"]));
    all(
        wire,
        &[
            "peer-card",
            "media-upload",
            "media-too-large",
            "upload-begin",
            "upload-piece",
            "upload-gap",
            "upload-begin-again",
            "upload-name-used",
            "upload-too-many-bytes",
            "upload-not-yours",
            "upload",
            "upload-whole",
            "upload-whole-again",
            "upload-delete",
            "artifact-create",
        ],
    )
    .await;
    wire.heard("event-artifact-created").await;
    all(
        wire,
        &[
            "payload-too-large",
            "artifact-kind-reserved",
            "agent-name-not-allowed",
            "media-not-readable",
            "artifact",
            "artifacts",
            "artifact-forbidden",
            "media",
            "media-range",
            "media-range-last",
            "media-range-changed",
            "media-range-not-satisfiable",
            "artifact-update",
        ],
    )
    .await;
    wire.heard("event-artifact-updated").await;
    all(
        wire,
        &[
            "artifact-update-stale",
            "artifact-update-revision-required",
            "artifact-kind-fixed",
            "restore",
        ],
    )
    .await;
    wire.heard("event-artifact-restored").await;
    all(
        wire,
        &[
            "restore-same",
            "restore-stale",
            "restore-unknown",
            "revisions",
            "revisions-page",
            "revisions-next-page",
            "revision",
        ],
    )
    .await;
}

pub async fn two_change_it_at_once(wire: &mut Wire) {
    all(
        wire,
        &[
            "artifact-merge-replaced",
            "artifact-create-for-group",
            "artifact-create-again",
            "artifact-update-text",
            "artifact-merge",
            "artifact-merge-conflict",
            "artifacts-page",
            "artifacts-next-page",
            "artifacts-page-invalid",
        ],
    )
    .await;
}

pub async fn she_decides_who_it_is_for(wire: &mut Wire) {
    all(wire, &["sharing", "sharing-member", "sharing-put"]).await;
    wire.heard("event-access-view").await;
    all(
        wire,
        &[
            "artifact-update-forbidden",
            "sharing-conflict",
            "sharing-revision-required",
            "sharing-not-owner",
            "sharing-forbidden",
            "sharing-unknown-member",
            "sharing-guest-view-only",
            "sharing-put-org",
        ],
    )
    .await;
    wire.heard("event-access-none").await;
    all(wire, &["sharing-by-scope", "sharing-put-scope-edit"]).await;
    wire.heard("event-access-edit").await;
    all(wire, &["sharing-stop"]).await;
    wire.heard("event-access-stopped").await;
    all(
        wire,
        &[
            "media-after-sharing-ended",
            "artifact-delete-not-owner",
            "artifact-delete",
            "artifact-delete-again",
        ],
    )
    .await;
    wire.heard("event-artifact-deleted").await;
    all(wire, &["artifact-deleted"]).await;
}

/// What is made in their direct message stays there. What alice sends to it from elsewhere, bob
/// can read from then on.
pub async fn what_is_said_between_two(wire: &mut Wire) {
    let alice = wire.person("alice").clone();
    let with = json!({"user_id": wire.person("bob").id});
    let opened = wire.org.post("/v1/dms", &alice, with).await;
    let room = text(&opened.json()["room_id"]);
    wire.name("room_alice_bob", &room);
    let notes = json!({"title":"Notes","content":"Between us.","scope":format!("room:{room}")});
    has_artifact(wire, "art_notes", notes).await;
    wire.org.sql(&format!(
        "INSERT INTO artifacts (id, title, summary, content_type, content, sha256, scope,
                                owner_user_id, source_room_id, created_at, updated_at, updated_by,
                                artifact_kind)
         VALUES ('art_call', 'A call', '', 'text/markdown', 'Hello.', 'hash', 'room:{room}',
                 '{0}', '{room}', 1, 1, '{0}', 'call_transcript')",
        alice.id
    ));
    wire.name("art_transcript", "art_call");
    all(
        wire,
        &[
            "sharing-dm",
            "sharing-in-room",
            "sharing-transcript",
            "restore-transcript",
            "artifact-delete-transcript",
            "message-shares-artifact",
        ],
    )
    .await;
    wire.heard("event-access-by-message").await;
}

pub async fn she_leaves(wire: &mut Wire) {
    let bob = json!([{"user_id": wire.person("bob").id, "role": "view"}]);
    let fields = json!({"title":"Handbook","content":"How we work.","scope":"org","members":bob});
    has_artifact(wire, "art_handbook", fields).await;
    let (carol, alice) = (wire.person("carol").clone(), wire.person("alice").clone());
    wire.org.offboard(&carol, &alice).await;
    all(
        wire,
        &[
            "sharing-owner-left",
            "sharing-admin-widens",
            "sharing-admin-narrows",
        ],
    )
    .await;
}
