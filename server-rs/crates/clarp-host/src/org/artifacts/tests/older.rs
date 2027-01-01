//! What an older Host finds where it is put back in the place of this one.

use super::*;

impl Scene {
    /// Where it is shared, as it is written down: what an older Host reads of it.
    fn written_of(&self, id: &str) -> Value {
        let shared = Shared::find(&self.host.app, id).unwrap();
        shared.artifact.org_sync.clone().unwrap()
    }
}

/// An older Host sends what the artifact's agent has of it on top of the revision it finds here,
/// without asking. It finds the last one that said no more than that, so that the server refuses
/// what would be sent over anything else. To apps and agents it is told as it is.
#[tokio::test]
async fn an_older_host_finds_no_revision_that_others_wrote() {
    let scene = Scene::new("older-again").await;
    let id = scene.writes(OWN, "One.\n\nTwo.\n").await;
    let there = scene.shares(&id).await;
    let says = async |finds: u64, told: u64| {
        let (written, sync) = (scene.written_of(&id), scene.sync_of(&id).await);
        assert_eq!(
            (
                &written["last_pushed_revision"],
                &sync["last_pushed_revision"]
            ),
            (&json!(finds), &json!(told)),
            "{written}"
        );
        assert_eq!(sync["revision"], told, "{sync}");
    };
    says(1, 1).await;
    scene
        .org
        .revise("usr-bob", &there, "One.\n\nTwo.\n\nBob's.\n");
    scene.heard(&id);
    scene.stands(&id, "live", 2).await;
    says(1, 2).await;
    // What the owner writes on top of it has bob's in it all the same.
    let words = json!({ "payload_patch": { "content": "First.\n\nTwo.\n\nBob's.\n" } });
    scene.changes("", &id, words).await;
    scene.stands(&id, "live", 3).await;
    says(1, 3).await;

    // Where the owner has theirs stand over his, nothing of his is in it any more. What the agent
    // has is an earlier one all the same, and would take the place of theirs.
    scene.org.away(true);
    scene.rewrites(&id, "Hers alone.\n").await;
    scene.org.revise("usr-bob", &there, "His alone.\n");
    scene.org.away(false);
    scene.stands(&id, "conflict", 3).await;
    let over = scene.artifact("", &["sync", &id, "--over"]).await;
    assert_eq!(over.exit, 0, "{over:?}");
    scene.stands(&id, "live", 5).await;
    says(1, 5).await;
    let own = scene.read_by(OWN, &id).await["payload"]["content"].clone();
    assert_eq!(own, "First.\n\nTwo.\n");
    // Once the two sides say the same there is nothing it could do harm to.
    scene
        .changes("", &id, json!({ "payload_patch": { "content": own } }))
        .await;
    scene.stands(&id, "live", 6).await;
    says(6, 6).await;
}

/// What the owner is ending is not sent on by an older Host either.
#[tokio::test]
async fn an_older_host_sends_nothing_of_what_is_being_ended() {
    let scene = Scene::new("older-ending").await;
    let id = scene.writes(OWN, "One.").await;
    let there = scene.shares(&id).await;
    assert_eq!(scene.written_of(&id)["auto_push"], true);
    scene.org.away(true);
    scene.artifact("", &["unshare", &id]).await;
    let (written, sync) = (scene.written_of(&id), scene.sync_of(&id).await);
    assert_eq!(
        (&written["auto_push"], &sync["auto_push"], &sync["state"]),
        (&json!(false), &json!(true), &json!("stopping")),
        "{written}"
    );
    scene.org.away(false);
    scene.is_over(&id).await;
    assert!(scene.org.artifact(&there).is_none());
}
