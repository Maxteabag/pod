//! Two who change the same artifact: what each of them sees, what is put together, and what a
//! person has to decide.

use clarp_kernel::artifacts::shared::Linked;
use clarp_org::Said;

use super::*;
use crate::library::Want;

/// A plan in three parts, with something in it that the others do not see.
fn plan(first: &str, last: &str, key: &str) -> String {
    format!("# {first}\n\nThe key: {key}\n\n{last}")
}

#[tokio::test]
async fn what_others_change_is_shown_here_and_wakes_nobody() {
    let scene = Scene::new("together-news").await;
    let id = scene.writes(HERS, &plan("Plan", "By Friday.", KEY)).await;
    let there = scene.shares(&id).await;
    let turns = scene.turns(HERS).await;
    let theirs = plan("Plan", "By Monday.", TAKEN_OUT);
    let change = json!({ "content": theirs, "updated_by_agent": "agent-bob" });
    scene.org.changes("usr-bob", &there, change);
    scene.heard(&id);
    scene.stands(&id, "live", 2).await;
    // It is the same artifact, with the owner's own words where the others have a mark.
    assert_eq!(scene.text_of(&id).await, plan("Plan", "By Monday.", KEY));
    let last = &scene.history(&id).await[0];
    assert_eq!(
        (
            &last["org_revision"],
            &last["others"],
            &last["updated_by"],
            &last["updated_by_agent"]
        ),
        (
            &json!(2),
            &json!(true),
            &json!("usr-bob"),
            &json!("agent-bob")
        ),
        "{last}"
    );
    // Its agent reads what it wrote itself, and was told nothing. Nothing went there.
    let read = scene.read_by(HERS, &id).await;
    assert_eq!(read["payload"]["content"], plan("Plan", "By Friday.", KEY));
    assert!(!read.to_string().contains("Monday"), "{read}");
    settled().await;
    assert_eq!((scene.turns(HERS).await, scene.sent()), (turns, 0));
    // What the agent writes next goes on from its own words, and undoes nothing of bob's.
    let change = json!({ "payload_patch": { "content": plan("The plan", "By Friday.", KEY) } });
    scene.changes(HERS, &id, change).await;
    let copy = scene.there(&there, 3).await;
    assert_eq!(copy["content"], plan("The plan", "By Monday.", TAKEN_OUT));
    assert_eq!(copy["updated_by_agent"], HERS);
    assert_eq!(
        scene.text_of(&id).await,
        plan("The plan", "By Monday.", KEY)
    );
    assert!(!scene.org.knows(KEY));
}

#[tokio::test]
async fn changes_in_different_places_are_put_together_whoever_was_first() {
    let scene = Scene::new("together-both").await;
    let id = scene.writes(OWN, &plan("Plan", "By Friday.", KEY)).await;
    let there = scene.shares(&id).await;
    // Bob was first, and this computer has not heard of it.
    scene
        .org
        .revise("usr-bob", &there, &plan("Plan", "By Monday.", TAKEN_OUT));
    scene
        .rewrites(&id, &plan("Our plan", "By Friday.", KEY))
        .await;
    let copy = scene.there(&there, 3).await;
    assert_eq!(copy["content"], plan("Our plan", "By Monday.", TAKEN_OUT));
    scene.stands(&id, "live", 3).await;
    assert_eq!(
        scene.text_of(&id).await,
        plan("Our plan", "By Monday.", KEY)
    );

    // Bob comes in between, while the change is on its way: the server puts them together.
    scene.org.holds(&format!("PUT /v1/artifacts/{there}"));
    let before = scene.sent();
    scene
        .rewrites(&id, &plan("My plan", "By Monday.", KEY))
        .await;
    until("the request", async || scene.sent() == before + 1).await;
    scene.org.revise(
        "usr-bob",
        &there,
        &plan("Our plan", "By Tuesday.", TAKEN_OUT),
    );
    scene.org.lets_through();
    let copy = scene.there(&there, 5).await;
    assert_eq!(copy["content"], plan("My plan", "By Tuesday.", TAKEN_OUT));
    scene.stands(&id, "live", 5).await;
    assert_eq!(
        scene.text_of(&id).await,
        plan("My plan", "By Tuesday.", KEY)
    );
    settled().await;
    assert_eq!(
        (scene.sent(), scene.org.revisions(&there).len()),
        (before + 1, 5)
    );
}

/// Whoever does not know a kind reads its fields in words. A server puts those together by line, and
/// says that the two do not go together where the lines touch. The fields do, and nobody is asked.
#[tokio::test]
async fn fields_that_go_together_are_no_question_for_a_person() {
    let scene = Scene::new("together-fields").await;
    let release = json!({ "version": "1.2", "channel": "beta" });
    let id = scene.publishes(OWN, "release", release).await;
    let there = scene.shares(&id).await;
    // Bob comes in between, while the change is on its way.
    scene.org.holds(&format!("PUT /v1/artifacts/{there}"));
    let next = json!({ "payload_patch": { "version": "1.3" } });
    scene.changes("", &id, next).await;
    until("the request", async || scene.sent() == 1).await;
    let mut bobs = Said::from_wire(&scene.org.artifact(&there).unwrap()).unwrap();
    let channel = ("channel".to_owned(), json!("stable"));
    bobs.said.payload.extend([channel]);
    let bobs = Value::Object(bobs.said.to_wire());
    scene.org.changes("usr-bob", &there, bobs);
    scene.org.lets_through();
    let both = json!({ "version": "1.3", "channel": "stable" });
    assert_eq!(scene.there(&there, 3).await["payload"], both);
    scene.stands(&id, "live", 3).await;
    assert_eq!(scene.sent(), 2, "the first one was refused");
}

#[tokio::test]
async fn an_answer_that_is_lost_makes_one_revision() {
    let scene = Scene::new("together-lost").await;
    let id = scene.writes(OWN, "First.").await;
    let there = scene.shares(&id).await;
    scene.org.loses(&format!("PUT /v1/artifacts/{there}"));
    scene.rewrites(&id, "Second.").await;
    until("the revision there", async || {
        scene.org.revisions(&there).len() == 2
    })
    .await;
    // Bob goes on from it before this computer knows that it came.
    scene.org.revise("usr-bob", &there, "Second.\n\nBy bob.");
    scene.stands(&id, "live", 3).await;
    assert_eq!(scene.text_of(&id).await, "Second.\n\nBy bob.");
    let rows = scene.history(&id).await;
    let counted: Vec<&Value> = rows.iter().map(|row| &row["org_revision"]).collect();
    assert_eq!(counted, [&json!(3), &json!(2), &json!(1)], "{rows:?}");
    assert_eq!((scene.sent(), scene.org.revisions(&there).len()), (1, 3));
}

impl Scene {
    /// An artifact in which bob and alice both changed the same line. Answers its id here and
    /// there.
    async fn apart(&self) -> (String, String) {
        let id = self.writes(OWN, "The line.\n\nThe end.").await;
        let there = self.shares(&id).await;
        self.org.revise("usr-bob", &there, "By bob.\n\nThe end.");
        self.rewrites(&id, "By alice.\n\nThe end.").await;
        until("the conflict", async || {
            self.sync_of(&id).await["state"] == "conflict"
        })
        .await;
        (id, there)
    }
}

#[tokio::test]
async fn where_two_do_not_go_together_a_person_decides_and_nothing_is_lost() {
    let scene = Scene::new("together-apart").await;
    let (id, there) = scene.apart().await;
    let sync = scene.sync_of(&id).await;
    assert_eq!(sync["conflict"]["org_revision"], 2, "{sync}");
    assert_eq!(scene.text_of(&id).await, "By alice.\n\nThe end.");
    // Neither side is changed by itself, and whoever asks again is told what there is to choose.
    let again = scene.artifact("", &["sync", &id]).await;
    assert!(
        again.exit == 1 && again.err.contains("--over") && again.err.contains("--theirs"),
        "{again:?}"
    );
    assert_eq!((scene.sent(), scene.org.revisions(&there).len()), (0, 2));

    // Hers stands.
    let over = scene.artifact("", &["sync", &id, "--over"]).await;
    assert_eq!(
        (over.exit, &over.out["org_sync"]["state"]),
        (0, &json!("live")),
        "{over:?}"
    );
    assert_eq!(
        scene.there(&there, 3).await["content"],
        "By alice.\n\nThe end."
    );
    // What bob had made of it is among what it was, here too.
    let rows = scene.history(&id).await;
    assert!(
        rows.iter()
            .any(|row| row["org_revision"] == 2 && row["others"] == true),
        "{rows:?}"
    );

    // Bob's stands, and hers is among what it was.
    let (id, there) = scene.apart().await;
    let theirs = scene.artifact("", &["sync", &id, "--theirs"]).await;
    assert_eq!(
        (theirs.exit, &theirs.out["org_sync"]["state"]),
        (0, &json!("live")),
        "{theirs:?}"
    );
    assert_eq!(scene.text_of(&id).await, "By bob.\n\nThe end.");
    assert_eq!(scene.org.revisions(&there).len(), 2);
    let rows = scene.history(&id).await;
    let mine = rows.iter().find(|row| row["local_only"] == true);
    let mine = mine.unwrap_or_else(|| panic!("{rows:?}"))["revision"].clone();
    let path = format!("/artifacts/{id}/revisions?revision={mine}");
    let mine = done(scene.host.asks(Method::GET, &path, Value::Null).await);
    assert_eq!(
        mine["revision"]["payload"]["content"],
        "By alice.\n\nThe end."
    );

    // She writes something that goes together with bob's, and it goes there by itself.
    let (id, there) = scene.apart().await;
    scene.rewrites(&id, "By bob.\n\nThe end, by alice.").await;
    assert_eq!(
        scene.there(&there, 3).await["content"],
        "By bob.\n\nThe end, by alice."
    );
    scene.stands(&id, "live", 3).await;
}

/// The two have one history: what is brought back of a shared artifact is brought back there.
#[tokio::test]
async fn an_earlier_version_is_brought_back_for_everybody() {
    let scene = Scene::new("together-restore").await;
    let id = scene.writes(HERS, "Before.").await;
    scene.rewrites(&id, "One.").await;
    let there = scene.shares(&id).await;
    scene.org.revise("usr-bob", &there, "Two, by bob.");
    scene.heard(&id);
    scene.stands(&id, "live", 2).await;
    let path = format!("/artifacts/{id}/restore");
    let restores = async |by: &str, asked: Value| match by {
        "" => scene.host.asks(Method::POST, &path, asked).await,
        by => scene.host.agent_asks(by, Method::POST, &path, asked).await,
    };
    let refused = async |by: &str, asked: Value, status: u16, code: &str| {
        let (was, said) = restores(by, asked).await;
        assert_eq!((was, &said["code"]), (status, &json!(code)), "{said}");
    };
    // What was never shared is not sent there by a way round.
    refused("", json!({ "revision": 1 }), 409, "revision_local_only").await;
    refused("", json!({ "revision": 9 }), 404, "revision_not_found").await;
    refused(
        "",
        json!({ "revision": 2, "expected_revision": 2 }),
        409,
        "revision_conflict",
    )
    .await;
    let made = done(restores("", json!({ "revision": 2, "expected_revision": 3 })).await);
    assert_eq!(
        (&made["changed"], &made["current_revision"]),
        (&json!(true), &json!(4))
    );
    assert_eq!(made["artifact"]["payload"]["content"], "One.");
    let last = scene.org.revisions(&there).pop().unwrap();
    assert_eq!(
        (&last["content"], &last["restored_from"], &last["revision"]),
        (&json!("One."), &json!(1), &json!(3))
    );
    assert_eq!(scene.history(&id).await[0]["restored_from"], 2);

    // Its agent brings back what it wrote, and nothing it cannot read.
    refused(HERS, json!({ "revision": 3 }), 403, "owner_only").await;
    scene
        .changes(
            HERS,
            &id,
            json!({ "payload_patch": { "content": "Three." } }),
        )
        .await;
    scene.there(&there, 4).await;
    scene.stands(&id, "live", 4).await;
    done(restores(HERS, json!({ "revision": 2 })).await);
    let last = scene.org.revisions(&there).pop().unwrap();
    assert_eq!(
        (&last["content"], &last["updated_by_agent"]),
        (&json!("One."), &json!(HERS))
    );
}

/// An older Host wrote only which revision it had sent last. The first look compares the two, and
/// sends nothing.
#[tokio::test]
async fn a_link_of_an_older_host_goes_on_where_the_two_say_the_same() {
    let scene = Scene::new("together-older").await;
    let links = async |id: &str, there: &str| {
        let row = json!({
            "org_id": "org-alpha", "org_artifact_id": there, "auto_push": true,
            "last_pushed_revision": 1, "last_pushed_sha256": "of-before",
        });
        let linked = Linked {
            link: Some(row),
            ..Linked::default()
        };
        let want = Want::Linked {
            artifact_id: id.to_owned(),
            linked: Box::new(linked),
            texts: Vec::new(),
        };
        let member = scene.host.app.member(OWN).unwrap();
        assert!(member.agent.artifact(want).await.unwrap().is_ok());
        scene.heard(id);
    };
    let same = scene.writes(OWN, &format!("The key: {KEY}")).await;
    let text = format!("The key: {TAKEN_OUT}");
    let there = scene.org.publish("usr-alice", "org", "The plan", &text);
    links(&same, &there).await;
    scene.stands(&same, "live", 1).await;
    assert_eq!(scene.text_of(&same).await, format!("The key: {KEY}"));

    let other = scene.writes(OWN, "By alice.").await;
    let apart = scene.org.publish("usr-alice", "org", "The plan", "First.");
    scene.org.revise("usr-bob", &apart, "By bob.");
    links(&other, &apart).await;
    until("the conflict", async || {
        scene.sync_of(&other).await["state"] == "conflict"
    })
    .await;
    assert_eq!(scene.text_of(&other).await, "By alice.");
    settled().await;
    assert_eq!(scene.sent(), 0);
    assert_eq!(
        scene.artifact("", &["sync", &other, "--over"]).await.exit,
        0
    );
    assert_eq!(scene.there(&apart, 3).await["content"], "By alice.");
}
