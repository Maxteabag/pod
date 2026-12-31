//! What is changed here while it is being worked out how the two stand. How they stand is read,
//! asked about at the organization's server, and written. Whoever changes the artifact between
//! the first and the last of these has that change sent all the same.

use clarp_org::OrgLink;

use super::super::settle::Now;
use super::*;
use crate::org::routes::beside;

#[tokio::test]
async fn a_change_made_while_it_is_shared_again_goes_there_too() {
    let scene = Scene::new("meanwhile-again").await;
    let id = scene.writes(HERS, "One.").await;
    let shared = scene.artifact(HERS, &["share", &id]).await;
    assert_eq!(shared.exit, 0, "{shared:?}");
    let there = shared.out["org_sync"]["org_artifact_id"].as_str().unwrap();
    // The owner shares it too, for the same people. Who they are is asked at the server.
    let path = format!("/v1/artifacts/{there}");
    let asked = || scene.org.asked("GET", &path);
    let before = asked();
    scene.org.holds(&format!("GET {path}"));
    let line = ["share", &id, "--org", "org-alpha", "--scope", "org"];
    let (again, ()) = tokio::join!(scene.artifact("", &line), async {
        until("the question", async || asked() > before).await;
        scene.rewrites(&id, "Two.").await;
        scene.org.lets_through();
    });
    assert_eq!(again.exit, 0, "{again:?}");
    assert_eq!(scene.there(there, 2).await["content"], "Two.");
    scene.stands(&id, "live", 2).await;
}

/// It was closed already, and only its record was still to go, when its owner opened it again
/// from another device.
#[tokio::test]
async fn one_that_is_opened_again_while_it_ends_goes_on_with_what_was_written_meanwhile() {
    let scene = Scene::new("meanwhile-ending").await;
    let id = scene.writes(OWN, "One.").await;
    let there = scene.shares(&id).await;
    let path = format!("/v1/artifacts/{there}");
    let closing = format!("PUT {path}/sharing");
    scene.org.holds(&closing);
    let line = ["unshare", &id];
    let (ended, ()) = tokio::join!(scene.artifact("", &line), async {
        until("it to be closed", async || {
            scene.org.asked("PUT", &format!("{path}/sharing")) == 1
        })
        .await;
        let before = scene.org.asked("GET", &path);
        // It is closed, and the next look at it waits.
        scene.org.holds_instead(&format!("GET {path}"));
        // Whether it was closed is asked once more first.
        until("the next look", async || {
            scene.org.asked("GET", &path) > before + 1
        })
        .await;
        scene.org.shares("usr-alice", &there, "org", &[]);
        scene.rewrites(&id, "Two.").await;
        scene.org.lets_through();
    });
    assert!(
        ended.exit == 1 && ended.err.contains("shared_again"),
        "{ended:?}"
    );
    assert_eq!(scene.there(&there, 2).await["content"], "Two.");
    scene.stands(&id, "live", 2).await;
    assert_eq!(scene.org.shared(&there)["scope"], "org");
    // The next time it ends.
    let ended = scene.artifact("", &["unshare", &id]).await;
    assert_eq!(ended.exit, 0, "{ended:?}");
    assert!(scene.org.artifact(&there).is_none());
}

/// That the server could not be asked is written down as well, in the moment after the change or
/// in the one before it.
#[tokio::test]
async fn a_change_made_while_the_server_does_not_answer_is_not_forgotten() {
    let scene = Scene::new("meanwhile-away").await;
    let id = scene.writes(OWN, "Version 1").await;
    let there = scene.shares(&id).await;
    for number in 2..=30 {
        scene.org.away(true);
        scene.heard(&id);
        let words = format!("Version {number}");
        scene.rewrites(&id, &words).await;
        scene.org.away(false);
        scene.heard(&id);
        assert_eq!(scene.there(&there, number).await["content"], words);
        scene.stands(&id, "live", number).await;
    }
}

/// How the two stand is read, and written down again with something else in it. Whoever changed
/// the artifact between the two has marked it by then, and that stays.
#[tokio::test]
async fn what_was_marked_since_a_link_was_read_stays_marked() {
    let scene = Scene::new("meanwhile-marked").await;
    let id = scene.writes(OWN, "One.").await;
    let there = scene.shares(&id).await;
    let app = &scene.host.app;
    // Nobody else works on how it is shared for as long as this is held.
    let one = app.org.desk().one(&id).lock_owned().await;
    let work = || Shared::find(app, &id).unwrap().work(app);
    let not_reached = |now: &Now| OrgLink {
        failed: Some("org_unreachable".to_owned()),
        ..now.link.clone()
    };
    let reads = work();
    let before = beside(move || reads.now()).await.unwrap().unwrap();
    scene.rewrites(&id, "Two.").await;

    let writes = work();
    let kept = beside(move || {
        let kept = writes.keep(&before, Some(&not_reached(&before)))?;
        assert_eq!(writes.now()?.unwrap().link.failed, None);
        writes.relink(|now| Some(not_reached(now)))?;
        Ok(kept)
    });
    assert!(
        !kept.await.unwrap(),
        "it was worked out from what is not shown any more"
    );
    let sync = scene.sync_of(&id).await;
    assert_eq!(
        (&sync["state"], &sync["failed"], &sync["revision"]),
        (&json!("sending"), &json!("org_unreachable"), &json!(1))
    );
    drop(one);
    assert_eq!(scene.there(&there, 2).await["content"], "Two.");
    scene.stands(&id, "live", 2).await;
}
