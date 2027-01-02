//! The first time an artifact is shared: one is made there, whatever becomes of the answer.

use super::*;

/// Its server knows it by the name that it was sent under, and one that takes no names by what it
/// says.
#[tokio::test]
async fn an_answer_that_is_lost_makes_no_second_artifact() {
    for takes_names in [true, false] {
        let scene = Scene::new(&format!("artifacts-first-lost-{takes_names}")).await;
        if !takes_names {
            scene.org.before_names();
        }
        // This member has one there that says the very same. It is another one.
        let other = scene.org.publish("usr-alice", "org", "The plan", "Same.");
        let id = scene.writes(OWN, "Same.").await;
        scene.org.loses("POST /v1/artifacts");
        let line = ["share", &id, "--org", "org-alpha"];
        let shared = scene.artifact("", &line).await;
        // It is not known to be there, and nobody is told that it were.
        assert_eq!(shared.exit, 1, "{shared:?}");
        let note = shared.out["note"].as_str().unwrap();
        assert!(note.starts_with("Not sent yet."), "{shared:?}");
        assert_eq!(shared.out["org_sync"]["state"], "sending");
        scene.stands(&id, "live", 1).await;
        let there = scene.sync_of(&id).await["org_artifact_id"]
            .as_str()
            .unwrap()
            .to_owned();
        assert_ne!(there, other);
        // Where it takes names it is asked once more, with nothing that one could be made of.
        let sent = if takes_names { 2 } else { 1 };
        assert_eq!(scene.org.asked("POST", "/v1/artifacts"), sent);
        assert_eq!(scene.org.artifacts().len(), 2);
        scene.rewrites(&id, "Another.").await;
        assert_eq!(scene.there(&there, 2).await["content"], "Another.");
        assert_eq!(scene.org.artifact(&other).unwrap()["revision"], 1);
    }
}

/// It was removed there before this computer knew of it, and the same member has shared the same
/// words from elsewhere since. That is another one, and stays as it is.
#[tokio::test]
async fn what_only_says_the_same_is_not_taken_for_what_was_sent() {
    let scene = Scene::new("artifacts-first-same").await;
    let id = scene.writes(OWN, "Same.").await;
    scene.org.loses_then_is_away("POST /v1/artifacts");
    let line = ["share", &id, "--org", "org-alpha"];
    let shared = scene.artifact("", &line).await;
    assert_eq!(shared.exit, 1, "{shared:?}");
    let sent = scene.org.artifacts().remove(0)["id"]
        .as_str()
        .unwrap()
        .to_owned();
    scene.org.removes("usr-alice", &sent);
    let other = scene.org.publish("usr-alice", "org", "The plan", "Same.");
    scene.org.away(false);
    scene.stands(&id, "live", 1).await;
    let there = scene.sync_of(&id).await["org_artifact_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(there != other && there != sent, "{there}");
    scene.rewrites(&id, "Another.").await;
    assert_eq!(scene.there(&there, 2).await["content"], "Another.");
    assert_eq!(scene.org.artifact(&other).unwrap()["revision"], 1);
}

#[tokio::test]
async fn what_is_written_before_the_answer_comes_goes_on_top_of_it() {
    let scene = Scene::new("artifacts-first-held").await;
    let id = scene.writes(OWN, "First.").await;
    scene.org.holds("POST /v1/artifacts");
    let line = ["share", &id, "--org", "org-alpha"];
    let (shared, ()) = tokio::join!(scene.artifact("", &line), async {
        until("the request", async || {
            scene.org.asked("POST", "/v1/artifacts") == 1
        })
        .await;
        scene.rewrites(&id, "Second.").await;
        scene.org.lets_through();
    });
    assert_eq!(shared.exit, 0, "{shared:?}");
    let there = shared.out["org_sync"]["org_artifact_id"].as_str().unwrap();
    assert_eq!(scene.there(there, 2).await["content"], "Second.");
    assert_eq!(scene.org.revisions(there)[0]["content"], "First.");
    scene.stands(&id, "live", 2).await;
    assert_eq!(scene.org.artifacts().len(), 1);
}

#[tokio::test]
async fn one_that_cannot_get_there_now_is_sent_when_the_server_is_back() {
    let scene = Scene::new("artifacts-first-away").await;
    let (id, other) = (
        scene.writes(OWN, "First.").await,
        scene.writes(OWN, "Never.").await,
    );
    scene.org.away(true);
    for id in [&id, &other] {
        let shared = scene
            .artifact("", &["share", id, "--org", "org-alpha"])
            .await;
        assert_eq!(
            (shared.exit, &shared.out["org_sync"]["state"]),
            (1, &json!("sending"))
        );
        assert_eq!(shared.out["org_sync"]["org_artifact_id"], "", "{shared:?}");
    }
    // Nothing of it has got there: it is taken back at once.
    let ended = scene.artifact("", &["unshare", &other]).await;
    assert_eq!(
        (ended.exit, &ended.out["org_sync"]),
        (0, &Value::Null),
        "{ended:?}"
    );
    scene.rewrites(&id, "Second.").await;
    scene.org.away(false);
    scene.stands(&id, "live", 1).await;
    let all = scene.org.artifacts();
    assert_eq!(all.len(), 1, "{all:?}");
    assert_eq!(all[0]["content"], "Second.");
}

/// It was sent and nobody knows whether it came, and is to be shared no more: it is looked for,
/// and is gone.
#[tokio::test]
async fn one_that_may_have_got_there_is_found_and_taken_back() {
    let scene = Scene::new("artifacts-first-back").await;
    let id = scene.writes(OWN, "First.").await;
    scene.org.holds("POST /v1/artifacts");
    let line = ["share", &id, "--org", "org-alpha"];
    let (shared, ()) = tokio::join!(scene.artifact("", &line), async {
        until("the request", async || {
            scene.org.asked("POST", "/v1/artifacts") == 1
        })
        .await;
        scene.org.loses("POST /v1/artifacts");
        scene.org.lets_through();
    });
    assert_eq!(shared.exit, 1, "{shared:?}");
    assert_eq!(scene.org.artifacts().len(), 1);
    let ended = scene.artifact("", &["unshare", &id]).await;
    assert_eq!(
        (ended.exit, &ended.out["org_sync"]),
        (0, &Value::Null),
        "{ended:?}"
    );
    assert!(scene.org.artifacts().is_empty());
    assert_eq!(scene.text_of(&id).await, "First.");
}

#[tokio::test]
async fn it_is_shared_with_those_who_are_named_and_nobody_else() {
    let scene = Scene::new("artifacts-first-named").await;
    let id = scene.writes(HERS, "For bob.").await;
    let line = ["share", &id, "--org", "org-alpha", "--with", "usr-bob:view"];
    let shared = scene.artifact("", &line).await;
    assert_eq!(shared.exit, 0, "{shared:?}");
    let there = shared.out["org_sync"]["org_artifact_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let readers = scene.org.shared(&there);
    assert_eq!(
        (&readers["scope"], &readers["members"]),
        (
            &json!("private"),
            &json!([{ "user_id": "usr-bob", "display_name": "Bob", "role": "view" }])
        )
    );
    // Asked for again as it is, it is brought up to date. Who reads it is changed in another way.
    assert_eq!(scene.shares(&id).await, there);
    let wider = ["share", &id, "--org", "org-alpha", "--scope", "org"];
    let refused = scene.artifact("", &wider).await;
    assert!(
        refused.exit == 1
            && refused.err.contains("already_shared")
            && refused.err.contains("artifact sharing"),
        "{refused:?}"
    );
    assert_eq!(scene.org.shared(&there)["scope"], "private");
    // Somebody who is not there cannot be let in, and nothing is left waiting for them.
    let other = scene.writes(HERS, "For nobody.").await;
    let line = [
        "share",
        &other,
        "--org",
        "org-alpha",
        "--with",
        "usr-nobody:view",
    ];
    let refused = scene.artifact("", &line).await;
    assert!(
        refused.exit == 1 && refused.err.contains("unknown_member"),
        "{refused:?}"
    );
    assert_eq!(scene.sync_of(&other).await, Value::Null);
}
