//! What the owner decided about an artifact stays decided while the server is away, whatever an
//! agent asks for meanwhile.

use super::*;

impl Scene {
    /// This agent is refused to share it, for this reason. It is told the truth: nothing of what it
    /// asked for waits.
    async fn may_not_share(&self, session: &str, id: &str, more: &[&str], code: &str) {
        let refused = self
            .artifact(session, &[&["share", id], more].concat())
            .await;
        assert!(
            refused.exit == 1 && refused.err.contains(code) && !refused.err.contains("Not sent"),
            "{refused:?}"
        );
    }
}

#[tokio::test]
async fn an_agent_does_not_go_on_with_what_its_owner_ended() {
    let scene = Scene::new("decided-ended").await;
    // One is there. What became of the other nobody knows: its answer did not come.
    let (id, unknown) = (
        scene.writes(HERS, "One.").await,
        scene.writes(HERS, "Taken back.").await,
    );
    let there = scene.shares(&id).await;
    scene
        .org
        .loses_then_holds("POST /v1/artifacts", "GET /v1/artifacts");
    let shared = scene
        .artifact("", &["share", &unknown, "--org", "org-alpha"])
        .await;
    assert_eq!(shared.out["org_sync"]["state"], "sending", "{shared:?}");
    scene.org.away(true);
    scene.org.lets_through();
    for id in [&id, &unknown] {
        scene.artifact("", &["unshare", id]).await;
        for more in [&[][..], &["--scope", "org"], &["--no-auto"]] {
            scene.may_not_share(HERS, id, more, "owner_only").await;
        }
        assert_eq!(scene.sync_of(id).await["state"], "stopping");
    }
    let words = json!({ "payload_patch": { "content": "Not for others any more." } });
    scene.changes(HERS, &id, words).await;
    scene.org.away(false);
    for id in [&id, &unknown] {
        scene.is_over(id).await;
    }
    settled().await;
    assert!(scene.org.artifact(&there).is_none() && scene.org.artifacts().is_empty());
    assert!(!scene.org.knows("Not for others any more."));

    // The owner can take that back in person, as ever.
    let id = scene.writes(HERS, "Two.").await;
    let there = scene.shares(&id).await;
    scene.org.away(true);
    scene.artifact("", &["unshare", &id]).await;
    scene
        .artifact("", &["share", &id, "--org", "org-alpha"])
        .await;
    scene.org.away(false);
    scene.stands(&id, "live", 1).await;
    assert_eq!(scene.org.shared(&there)["scope"], "org");
}

/// Who is to read it is the owner's to say from the moment they said it, and not only once it is
/// there. With it stay the contact details they left in it for those.
#[tokio::test]
async fn an_agent_does_not_open_to_others_what_its_owner_shares() {
    let scene = Scene::new("decided-readers").await;
    scene
        .host
        .goes_by(&scene.org, |policy| {
            policy.insert("contact_details".to_owned(), json!("owner_decides"));
        })
        .await;
    let keeps = json!({ "scrub_contact_info": false });
    let settings = "/orgs/org-alpha/settings";
    done(scene.host.asks(Method::PATCH, settings, keeps).await);
    let words = "Call me: +1 202 555 0143, alice@example.test.";
    let for_bob = ["--org", "org-alpha", "--with", "usr-bob:view"];

    let id = scene.writes(HERS, words).await;
    let line = |id| [&["share", id], &for_bob[..]].concat();
    scene.org.away(true);
    let shared = scene.artifact("", &line(&id)).await;
    assert_eq!(shared.out["org_sync"]["state"], "sending", "{shared:?}");
    let wider = ["--scope", "org"];
    scene
        .may_not_share(HERS, &id, &wider, "already_shared")
        .await;
    // What it was to be shared as is what an agent may ask for, too. That changes nothing.
    let same = scene.artifact(HERS, &line(&id)).await;
    assert_eq!(same.out["org_sync"]["state"], "sending", "{same:?}");
    scene.org.away(false);
    scene.stands(&id, "live", 1).await;
    let there = scene.sync_of(&id).await["org_artifact_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let sharing = scene.org.shared(&there);
    assert_eq!(
        (&sharing["scope"], &sharing["members"][0]["user_id"]),
        (&json!("private"), &json!("usr-bob")),
        "{sharing}"
    );
    assert_eq!(scene.org.artifact(&there).unwrap()["content"], words);
    // Once it is there, it is refused in the same words.
    scene
        .may_not_share(HERS, &id, &wider, "already_shared")
        .await;

    // What an agent shares goes without them.
    let id = scene.writes(HERS, words).await;
    scene.org.away(true);
    scene.artifact(HERS, &["share", &id]).await;
    scene.org.away(false);
    scene.stands(&id, "live", 1).await;
    let there = scene.sync_of(&id).await["org_artifact_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(
        scene.org.artifact(&there).unwrap()["content"],
        "Call me: [REDACTED:PHONE], [REDACTED:EMAIL]."
    );
}

/// An agent that cannot be told whether others read it already is refused, and not put off: nothing
/// of what it asked for was written down.
#[tokio::test]
async fn what_was_not_written_down_is_not_said_to_wait() {
    let scene = Scene::new("decided-unknown").await;
    let id = scene.writes(HERS, "One.").await;
    let there = scene.shares(&id).await;
    scene.org.away(true);
    for by in [HERS, ""] {
        let line = ["share", &id, "--org", "org-alpha", "--with", "usr-bob:view"];
        let refused = scene.artifact(by, &line).await;
        assert!(
            refused.exit == 1 && refused.out["note"].is_null() && !refused.err.is_empty(),
            "{by}: {refused:?}"
        );
    }
    scene.org.away(false);
    settled().await;
    assert_eq!(scene.org.shared(&there)["scope"], "org");
}
