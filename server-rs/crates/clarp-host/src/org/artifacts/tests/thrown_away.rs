//! What becomes of a shared artifact at its organization once it is thrown away here.

use super::*;
use crate::org::artifacts::theirs::{local_id, waiting};

impl Scene {
    /// The owner (`""`) or this agent throws it away, who saw it as it was at this time.
    async fn throws_away(&self, by: &str, id: &str, seen: &Value) -> (u16, Value) {
        let path = format!("/artifacts/{id}/discard");
        let asked = json!({ "expected_updated_at": seen });
        match by {
            "" => self.host.asks(Method::POST, &path, asked).await,
            by => self.host.agent_asks(by, Method::POST, &path, asked).await,
        }
    }

    async fn is_thrown_away(&self, by: &str, id: &str) {
        let seen = self.shown(id).await["updated_at"].clone();
        let said = done(self.throws_away(by, id, &seen).await);
        assert_eq!(said["changed"], true, "{said}");
    }

    async fn is_gone_there(&self, there: &str) {
        until("its end there", async || self.org.artifact(there).is_none()).await;
        self.has_nothing_left().await;
    }
}

/// Its owner had ended that it is shared. That is done also where nothing of it is here any more.
#[tokio::test]
async fn one_whose_sharing_was_being_ended_is_removed_there_too() {
    let scene = Scene::new("thrown-ending").await;
    // Something that bob put into it does not come, and nobody waits for that now.
    let (id, there, _) = scene.with_a_lost_picture(OWN).await;
    scene.told("", &["unshare"], &id).await;
    assert!(scene.is_read_by_nobody(&there));
    scene.is_thrown_away("", &id).await;
    scene.is_gone_there(&there).await;
    until("its files to be gone here", async || !scene.keeps_a_file()).await;

    // Its server does not know yet that nobody else is to read it.
    let id = scene.writes(OWN, "One.").await;
    let there = scene.shares(&id).await;
    scene.org.away(true);
    scene.told("", &["unshare"], &id).await;
    scene.is_thrown_away("", &id).await;
    // It is written down: a Host that starts now has it to do.
    let waits = waiting(&scene.host.app.org, "org-alpha");
    assert_eq!(waits, [local_id("org-alpha", &there)]);
    scene.org.away(false);
    scene.is_gone_there(&there).await;
}

/// This computer has not heard yet that its owner opened it again from another device.
#[tokio::test]
async fn one_that_was_opened_again_stays_there() {
    let scene = Scene::new("thrown-again").await;
    let (id, there, _) = scene.with_a_lost_picture(OWN).await;
    scene.told("", &["unshare"], &id).await;
    scene.org.shares("usr-alice", &there, "org", &[]);
    scene.is_thrown_away("", &id).await;
    scene.has_nothing_left().await;
    settled().await;
    assert_eq!(scene.org.shared(&there)["scope"], "org");
}

/// Somebody changed it in the meantime, so that it is not thrown away after all.
#[tokio::test]
async fn where_it_is_not_thrown_away_its_end_goes_on_as_it_was() {
    let scene = Scene::new("thrown-refused").await;
    let (id, there, lost) = scene.with_a_lost_picture(OWN).await;
    scene.told("", &["unshare"], &id).await;
    let (status, said) = scene.throws_away("", &id, &json!(1)).await;
    assert_eq!(status, 409, "{said}");
    scene.has_nothing_left().await;
    settled().await;
    assert!(scene.is_read_by_nobody(&there));
    scene.org.breaks(&lost, None);
    scene.heard(&id);
    scene.is_over(&id).await;
    assert!(scene.org.artifact(&there).is_none());
    assert_eq!(scene.opened_from(&id).await, [200, 200]);
}

/// Others read it, or had a part in it that is not saved here: an agent does not decide about that
/// for its owner.
#[tokio::test]
async fn an_agent_throws_nothing_away_that_its_organization_has() {
    let scene = Scene::new("thrown-by-agent").await;
    let (id, there, lost) = scene.with_a_lost_picture(HERS).await;
    let is_refused = async || {
        let seen = scene.shown(&id).await["updated_at"].clone();
        let (status, why) = scene.throws_away(HERS, &id, &seen).await;
        let message = why["message"].as_str().unwrap_or_default();
        assert!(
            status == 409
                && why["error"] == "still_shared"
                && why["org_id"] == "org-alpha"
                && message.contains(&format!("pod-admin org artifact unshare {id}")),
            "{why}"
        );
        scene.shown(&id).await;
    };
    is_refused().await;
    scene.told("", &["unshare"], &id).await;
    is_refused().await;
    assert!(scene.is_read_by_nobody(&there));
    scene.org.breaks(&lost, None);
    scene.heard(&id);
    scene.is_over(&id).await;
    scene.is_thrown_away(HERS, &id).await;

    // What others read stays with them where its owner throws it away here: an app says so before.
    let id = scene.writes(HERS, "One.").await;
    let there = scene.shares(&id).await;
    scene.is_thrown_away("", &id).await;
    settled().await;
    assert_eq!(scene.org.shared(&there)["scope"], "org");
    assert!(scene.kept_in("shared").is_empty());
}
