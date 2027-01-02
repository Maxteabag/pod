//! The end of something at an organization that is not on this computer any more.

use super::*;
use crate::org::artifacts::theirs::{local_id, waiting};

const THERE: [&str; 3] = ["unshare", "--org", "org-alpha"];

impl Scene {
    /// One of this agent's that was thrown away here while others read it there. Answers what it is
    /// called there.
    async fn left_there(&self, session: &str) -> String {
        let id = self.writes(session, "One.").await;
        let there = self.shares(&id).await;
        self.is_thrown_away("", &id).await;
        settled().await;
        assert_eq!(self.org.shared(&there)["scope"], "org");
        there
    }

    /// Nothing of it goes there any more, and nothing waits to.
    async fn is_refused(&self, by: &str, id: &str, code: &str) {
        let (said, _) = self.told(by, &THERE, id).await;
        assert!(
            said.exit == 1 && said.err.contains(code),
            "{by} {id}: {said:?}"
        );
        assert!(self.kept_in("shared").is_empty());
    }
}

#[tokio::test]
async fn its_owner_has_it_removed_there() {
    let scene = Scene::new("removal-owner").await;
    let there = scene.left_there(OWN).await;
    let (ended, note) = scene.told("", &THERE, &there).await;
    assert!(
        ended.exit == 0 && ended.out["removed"] == true && note.contains("cannot be taken back"),
        "{ended:?}"
    );
    assert!(scene.org.artifact(&there).is_none());
    scene.has_nothing_left().await;
    scene.is_refused("", &there, "artifact_not_found").await;
}

/// It is the only one there is, and others read it: an agent does not decide about that.
#[tokio::test]
async fn an_agent_asks_its_owner_to_have_it_removed() {
    let scene = Scene::new("removal-asked").await;
    let there = scene.left_there(HERS).await;
    let (asked, _) = scene.told(HERS, &THERE, &there).await;
    assert!(
        asked.exit == 0 && asked.out["asked"].is_object() && asked.out["removed"] == false,
        "{asked:?}"
    );
    let card = scene.cards(HERS).pop().unwrap();
    let said = &card["decision"]["said"];
    assert_eq!(
        (&said["key"], &card["title"], &said["title"]["nb"]),
        (
            &json!("org.ask.remove"),
            &json!("Remove “The plan” from Organization alpha?"),
            &json!("Fjerne «The plan» fra Organization alpha?")
        )
    );
    assert!(
        !card["decision"].to_string().contains("org-alpha"),
        "{card}"
    );
    for by in [HERS, OWN] {
        assert_eq!(scene.answers(by, &card, "accepted").await, 403, "{by}");
    }
    assert!(scene.org.artifact(&there).is_some());
    let turns = scene.turns(HERS).await;
    assert_eq!(scene.answers("", &card, "accepted").await, 200);
    until("its end there", async || {
        scene.org.artifact(&there).is_none()
    })
    .await;
    scene.has_nothing_left().await;
    until("the answer", async || scene.turns(HERS).await > turns).await;
    let told = scene.host.told(HERS).await;
    let by_id = format!("the artifact {there} is removed from the organization org-alpha.");
    assert!(told.contains(&by_id), "{told}");
}

/// What its owner said is written down before it is done.
#[tokio::test]
async fn it_is_removed_by_itself_once_its_server_answers() {
    let scene = Scene::new("removal-later").await;
    let there = scene.left_there(OWN).await;
    scene
        .org
        .loses_then_is_away(&format!("DELETE /v1/artifacts/{there}"));
    let (ended, note) = scene.told("", &THERE, &there).await;
    assert!(
        ended.exit == 1
            && ended.out["removed"] == false
            && note.contains("It is removed when org-alpha can be reached."),
        "{ended:?}"
    );
    let waits = waiting(&scene.host.app.org, "org-alpha");
    assert_eq!(waits, [local_id("org-alpha", &there)]);
    scene.org.away(false);
    scene.has_nothing_left().await;
    assert!(scene.org.artifact(&there).is_none());

    // Whose it is its server alone says. Where it does not, nothing was begun.
    let there = scene.left_there(OWN).await;
    scene.org.away(true);
    scene.is_refused("", &there, "unavailable").await;
    scene.org.away(false);
    settled().await;
    assert!(scene.org.artifact(&there).is_some());
}

#[tokio::test]
async fn nobody_removes_what_is_somebody_elses() {
    let scene = Scene::new("removal-others").await;
    let his = scene.org.publish("usr-bob", "org", "His plan", "Bob's.");
    let for_him = scene
        .org
        .publish("usr-bob", "private", "Not for her", "Bob's.");
    for by in ["", HERS] {
        scene.is_refused(by, &his, "not_artifact_owner").await;
        scene.is_refused(by, &for_him, "artifact_not_found").await;
        scene
            .is_refused(by, "art-nobody", "artifact_not_found")
            .await;
    }
    // One that reads nothing there is told nothing of what there is.
    for id in [&his, &for_him] {
        scene.is_refused(OWN, id, "other_organization").await;
    }
    assert!(scene.cards(HERS).is_empty() && scene.cards(OWN).is_empty());
    assert!(scene.org.artifact(&his).is_some() && scene.org.artifact(&for_him).is_some());
}

/// By either of its names, and with all of its versions, whether an agent here made it or somebody
/// sent it to its owner by a link.
#[tokio::test]
async fn one_that_is_on_this_computer_stays_there() {
    let scene = Scene::new("removal-here").await;
    for (came, by_its_name_here) in [(false, true), (false, false), (true, true), (true, false)] {
        let id = match came {
            true => scene.receives("One.").await,
            false => scene.writes(OWN, "One.").await,
        };
        let there = scene.shares(&id).await;
        scene.org.revise("usr-bob", &there, "Two, by bob.");
        let name = if by_its_name_here { &id } else { &there };
        let (ended, _) = scene.told("", &THERE, name).await;
        assert!(
            ended.exit == 0 && ended.out["artifact_id"] == id.as_str(),
            "{ended:?}"
        );
        assert!(ended.out["org_sync"].is_null(), "{ended:?}");
        scene.is_over(&id).await;
        assert!(scene.org.artifact(&there).is_none());
        assert_eq!(scene.text_of(&id).await, "Two, by bob.");
    }
}
