//! Links an older Host wrote: what this one makes of them, and what an older one finds where it is
//! put back in the place of this one.

use clarp_kernel::artifacts::shared::Linked;

use super::*;
use crate::library::Want;

/// What an older Host had shared of each kind, what it had sent, and the link it wrote down: its
/// own code made all three. Only the names of the files are no random ones here.
const BEFORE: &str = include_str!("shared_before.json");

impl Scene {
    /// This Host finds this link, which an older one wrote, and looks at it.
    async fn linked_before(&self, id: &str, row: Value) {
        let linked = Linked {
            link: Some(row),
            ..Linked::default()
        };
        let want = Want::Linked {
            artifact_id: id.to_owned(),
            linked: Box::new(linked),
            texts: Vec::new(),
        };
        let member = self.host.app.member(OWN).unwrap();
        assert!(member.agent.artifact(want).await.unwrap().is_ok());
        self.heard(id);
    }

    /// The same with a text of the owner's, and what the older Host had made of it there. Answers
    /// what it is called here and there.
    pub(super) async fn shared_before(&self, own: &str, there: &str) -> (String, String) {
        let id = self.writes(OWN, own).await;
        let there = self.org.publish("usr-alice", "org", "The plan", there);
        (id, there)
    }

    /// It finds these two linked by an older Host. `but`: what its link says else.
    pub(super) async fn finds_it_shared(&self, (id, there): &(String, String), but: Value) {
        let mut row = json!({
            "org_id": "org-alpha", "org_artifact_id": there, "auto_push": true,
            "last_pushed_revision": 1, "last_pushed_sha256": "of-before",
        });
        let but = but.as_object().cloned().unwrap_or_default();
        row.as_object_mut().unwrap().extend(but);
        self.linked_before(id, row).await;
    }

    /// What [`BEFORE`] says, with its files here and there, by the names these have now.
    async fn has_what_was_shared_before(&self) -> Vec<Value> {
        let before: Value = serde_json::from_str(BEFORE).unwrap();
        let mut names: Vec<(String, String)> = Vec::new();
        for file in before["files"].as_array().unwrap() {
            let [asset, name, mime, hex] =
                ["asset", "name", "mime", "hex"].map(|field| file[field].as_str().unwrap());
            let digits = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).unwrap();
            let bytes: Vec<u8> = (0..hex.len()).step_by(2).map(digits).collect();
            let there = asset.replacen("asset_", "med_", 1);
            names.push((there, self.org.brings("usr-alice", mime, &bytes)));
            names.push((asset.to_owned(), self.stores(OWN, name, mime, &bytes).await));
        }
        let mut rows = before["artifacts"].to_string();
        for (was, now) in &names {
            rows = rows.replace(was, now);
        }
        serde_json::from_str(&rows).unwrap()
    }

    /// Where it is shared, as it is written down: what an older Host reads of it.
    fn written_of(&self, id: &str) -> Value {
        let shared = Shared::find(&self.host.app, id).unwrap();
        shared.artifact.org_sync.clone().unwrap()
    }
}

/// Nobody changed anything, here or there: nobody is asked anything, and nothing here becomes
/// something else. Where the older rules took out what reaches nobody, it is put right there.
#[tokio::test]
async fn what_an_older_host_shared_goes_on_as_it_is() {
    let scene = Scene::new("older-all").await;
    let mut all = Vec::new();
    for row in scene.has_what_was_shared_before().await {
        let (kind, payload) = (row["kind"].as_str().unwrap(), row["payload"].clone());
        let id = scene.publishes(OWN, kind, payload).await;
        let before = scene.shown(&id).await;
        let mut record = row["record"].clone();
        record["scope"] = json!("org");
        let there = scene.org.publishes("usr-alice", record);
        let mut link = row["sync"].clone();
        link["org_artifact_id"] = there["id"].clone();
        scene.linked_before(&id, link).await;
        all.push((row["name"].as_str().unwrap().to_owned(), id, before, there));
    }
    assert_eq!(all.len(), 20);
    for (name, id, ..) in &all {
        until(name, async || scene.sync_of(id).await["state"] == "live").await;
    }
    settled().await;
    let mut put_right = Vec::new();
    for (name, id, before, there) in &all {
        let (shown, sync) = (scene.shown(id).await, scene.sync_of(id).await);
        assert_eq!(sync["state"], "live", "{name}: {sync}");
        for field in ["type", "title", "summary", "payload"] {
            assert_eq!(shown[field], before[field], "{name}");
        }
        let now = scene.org.artifact(there["id"].as_str().unwrap()).unwrap();
        if now["content"] == there["content"] {
            assert_eq!(now["revision"], 1, "{name}");
        } else {
            let (was, is) = (&there["content"], &now["content"]);
            assert_eq!(*is, before["payload"]["content"], "{name}: {was}");
            put_right.push(name.as_str());
        }
    }
    assert_eq!(
        put_right,
        [
            "document with a package and a scaled picture",
            "document with a build number"
        ]
    );
    assert_eq!(scene.sent(), 2);
    assert!(!scene.org.knows(KEY) && !scene.org.knows("bob@example.test"));
}

/// Its server was set back, and bob made the revision that the link names. Nothing here knows what
/// that one said, so it is known by who made it, and somebody has to choose.
#[tokio::test]
async fn a_revision_of_somebody_elses_is_not_taken_for_the_last_one() {
    let scene = Scene::new("older-set-back").await;
    let it = scene.shared_before("By Friday.", "Before.").await;
    let (id, there) = &it;
    scene.org.revise("usr-bob", there, "By bob, on Monday.");
    let sent = json!({
        "last_pushed_revision": 2,
        "last_pushed_sha256": clarp_org::sha256_hex(b"By Friday."),
    });
    scene.finds_it_shared(&it, sent).await;
    scene.stands(id, "conflict", 2).await;
    settled().await;
    assert_eq!(scene.sent(), 0);
    assert_eq!(scene.text_of(id).await, "By Friday.");
    let taken = scene.artifact("", &["sync", id, "--theirs"]).await;
    assert_eq!(taken.exit, 0, "{taken:?}");
    assert_eq!(scene.text_of(id).await, "By bob, on Monday.");
}

/// What others made of it since is no question either, where nobody here changed anything.
#[tokio::test]
async fn what_others_made_of_one_an_older_host_shared_comes_here() {
    let scene = Scene::new("older-news").await;
    let own = "Use pkg@1.2.3.\n\nBy Friday.\n";
    let it = scene
        .shared_before(own, "Use [REDACTED:EMAIL].\n\nBy Friday.\n")
        .await;
    let (id, there) = &it;
    scene
        .org
        .revise("usr-bob", there, "Use [REDACTED:EMAIL].\n\nBy Monday.\n");
    scene.finds_it_shared(&it, json!({})).await;
    scene.comes(id, "By Monday.").await;
    scene.stands(id, "live", 3).await;
    let now = "Use pkg@1.2.3.\n\nBy Monday.\n";
    assert_eq!(scene.text_of(id).await, now);
    assert_eq!(scene.org.artifact(there).unwrap()["content"], now);
    // The agent it belongs to goes on from its own.
    assert_eq!(scene.read_by(OWN, id).await["payload"]["content"], own);
}

/// What is no text went out as its fields in words, and something was taken out of those too.
#[tokio::test]
async fn what_an_older_host_sent_in_words_is_known_by_them() {
    let scene = Scene::new("older-words").await;
    let version = json!({ "version": "1.0.0+20261231" });
    let id = scene.publishes(OWN, "release", version.clone()).await;
    let words = "- **version**: 1.0.0[REDACTED:PHONE]\n";
    let it = (id, scene.org.publish("usr-alice", "org", "The plan", words));
    scene.finds_it_shared(&it, json!({})).await;
    scene.stands(&it.0, "live", 2).await;
    let (shown, there) = (scene.shown(&it.0).await, scene.org.artifact(&it.1).unwrap());
    assert_eq!(
        (&shown["type"], &shown["payload"]),
        (&json!("release"), &version)
    );
    assert_eq!(
        (
            &there["artifact_kind"],
            &there["payload"],
            &there["content"]
        ),
        (
            &json!("release"),
            &version,
            &json!("- **version**: 1.0.0+20261231\n")
        )
    );
    settled().await;
    assert_eq!(scene.sent(), 1);
}

/// An older Host asked a person wherever both had changed something. That is looked at again, and
/// put together where it goes together.
#[tokio::test]
async fn what_an_older_host_left_apart_is_put_together_where_that_goes() {
    let scene = Scene::new("older-apart").await;
    let it = scene
        .shared_before("First.\n\nTwo.\n", "One.\n\nTwo.\n")
        .await;
    let (id, there) = &it;
    scene
        .org
        .revise("usr-bob", there, "One.\n\nTwo, says bob.\n");
    let apart = json!({ "conflict": { "org_revision": 2 } });
    scene.finds_it_shared(&it, apart).await;
    scene.stands(id, "live", 3).await;
    let both = "First.\n\nTwo, says bob.\n";
    assert_eq!(scene.text_of(id).await, both);
    assert_eq!(scene.org.artifact(there).unwrap()["content"], both);
}

/// A change that an older Host had not sent waits like any other. Whoever gives it up has what was
/// sent last, which is their own, and so has the agent.
#[tokio::test]
async fn what_an_older_host_had_not_sent_waits_like_any_other() {
    let scene = Scene::new("older-held").await;
    let it = scene.shared_before("By Saturday.", "By Friday.").await;
    let id = &it.0;
    scene
        .finds_it_shared(&it, json!({ "auto_push": false }))
        .await;
    scene.stands(id, "sending", 1).await;
    settled().await;
    assert_eq!(scene.sent(), 0);
    let taken = scene.artifact("", &["sync", id, "--theirs"]).await;
    assert_eq!(taken.exit, 0, "{taken:?}");
    scene.stands(id, "live", 1).await;
    assert_eq!(scene.text_of(id).await, "By Friday.");
    let read = scene.read_by(OWN, id).await;
    assert_eq!(read["payload"]["content"], "By Friday.");
    assert_eq!(scene.sent(), 0);
}

/// A server that was set back to an earlier time does not have what this computer sent last. It
/// goes on where the two say the same, and where they do not nobody knows which is the later one.
#[tokio::test]
async fn what_the_server_does_not_have_is_known_by_what_it_says() {
    let scene = Scene::new("older-set-back").await;
    let later = json!({ "last_pushed_revision": 5 });
    let same = scene.shared_before("By Friday.", "By Friday.").await;
    scene.finds_it_shared(&same, later.clone()).await;
    scene.stands(&same.0, "live", 1).await;

    let apart = scene.shared_before("By Saturday.", "By Friday.").await;
    let id = &apart.0;
    scene.finds_it_shared(&apart, later).await;
    scene.stands(id, "conflict", 1).await;
    settled().await;
    assert_eq!(scene.sent(), 0);
    let taken = scene.artifact("", &["sync", id, "--over"]).await;
    assert_eq!(taken.exit, 0, "{taken:?}");
    assert_eq!(scene.there(&apart.1, 2).await["content"], "By Saturday.");
}

/// An older Host wrote only which revision it had sent last. Where the two say the same it goes on;
/// where somebody here wrote something else as well, the first look sends nothing, and a person
/// says which of the two stands.
#[tokio::test]
async fn a_link_of_an_older_host_goes_on_where_the_two_say_the_same() {
    let scene = Scene::new("older-same").await;
    let (own, seen) = (format!("The key: {KEY}"), format!("The key: {TAKEN_OUT}"));
    let same = scene.shared_before(&own, &seen).await;
    scene.finds_it_shared(&same, json!({})).await;
    scene.stands(&same.0, "live", 1).await;
    assert_eq!(scene.text_of(&same.0).await, own);

    let apart = scene.shared_before("By alice.", "First.").await;
    scene.org.revise("usr-bob", &apart.1, "By bob.");
    scene.finds_it_shared(&apart, json!({})).await;
    scene.stands(&apart.0, "conflict", 1).await;
    assert_eq!(scene.text_of(&apart.0).await, "By alice.");
    settled().await;
    assert_eq!(scene.sent(), 0);
    let over = scene.artifact("", &["sync", &apart.0, "--over"]).await;
    assert_eq!(over.exit, 0, "{over:?}");
    assert_eq!(scene.there(&apart.1, 3).await["content"], "By alice.");
}

/// What an older Host took out says how to reach somebody, whatever stands right beside it. This
/// Host looks at each place again by itself, and nothing of that kind goes there by it.
#[tokio::test]
async fn how_to_reach_somebody_goes_there_by_no_upgrade() {
    let scene = Scene::new("older-beside").await;
    let day = "\n\nBy Friday.\n";
    let own = "Ask _bob@example.test_ or bob@example.test-too.";
    let before = "Ask [REDACTED:EMAIL] or [REDACTED:EMAIL].";
    let now = "Ask _[REDACTED:EMAIL]_ or [REDACTED:EMAIL]-too.";
    let it = scene
        .shared_before(&format!("{own}{day}"), &format!("{before}{day}"))
        .await;
    scene.finds_it_shared(&it, json!({})).await;
    let there = scene.there(&it.1, 2).await;
    assert_eq!(there["content"], format!("{now}{day}"));
    scene.stands(&it.0, "live", 2).await;
    assert_eq!(scene.text_of(&it.0).await, format!("{own}{day}"));
    assert!(!scene.org.knows("bob@example.test"));
}

/// Whoever takes what the others made of it takes their words, and never the marks that stand
/// there for the owner's own.
#[tokio::test]
async fn what_was_taken_out_is_written_into_no_text_of_its_owners() {
    let scene = Scene::new("older-marks").await;
    let text = |way: &str, day: &str| format!("# Plan\n\n{way}\n\n{day}\n");
    let (own, before) = (
        format!("Use pkg@1.2.3 with {KEY}, or ask bob@example.test."),
        format!("Use [REDACTED:EMAIL] with {TAKEN_OUT}, or ask [REDACTED:EMAIL]."),
    );
    let now = format!("Use pkg@1.2.3 with {TAKEN_OUT}, or ask [REDACTED:EMAIL].");
    let it = scene
        .shared_before(&text(&own, "By Saturday."), &text(&before, "By Friday."))
        .await;
    let (id, there) = &it;
    scene
        .org
        .revise("usr-bob", there, &text(&before, "By Monday."));
    scene.finds_it_shared(&it, json!({})).await;
    scene.stands(id, "conflict", 1).await;
    let taken = scene.artifact("", &["sync", id, "--theirs"]).await;
    assert_eq!(taken.exit, 0, "{taken:?}");
    scene.stands(id, "live", 3).await;
    assert_eq!(scene.text_of(id).await, text(&own, "By Monday."));
    assert_eq!(
        scene.org.artifact(there).unwrap()["content"],
        text(&now, "By Monday.")
    );

    // Bob wrote on in that very line: what stands for the marks in it is the owner's all the same.
    let it = scene
        .shared_before(
            &text(&format!("{own} Now."), "By Friday."),
            &text(&before, "By Friday."),
        )
        .await;
    let (id, there) = &it;
    let later = text(&format!("{before} Later."), "By Friday.");
    scene.org.revise("usr-bob", there, &later);
    scene.finds_it_shared(&it, json!({})).await;
    scene.stands(id, "conflict", 1).await;
    let taken = scene.artifact("", &["sync", id, "--theirs"]).await;
    assert_eq!(taken.exit, 0, "{taken:?}");
    until("the end of it", async || {
        scene.sync_of(id).await["state"] == "live"
    })
    .await;
    assert_eq!(
        scene.text_of(id).await,
        text(&format!("{own} Later."), "By Friday.")
    );
    assert!(!scene.org.knows(KEY) && !scene.org.knows("bob@example.test"));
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
