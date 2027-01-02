//! What becomes of a shared artifact at its organization once it is thrown away here.

use clarp_org::{Begun, LinkState as State, OrgLink};

use super::*;
use crate::org::artifacts::settle::Work;
use crate::org::artifacts::theirs::{Theirs, local_id, waiting};
use crate::org::artifacts::thrown_away::LeftThere;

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

    pub(super) async fn is_thrown_away(&self, by: &str, id: &str) {
        let seen = self.shown(id).await["updated_at"].clone();
        let said = done(self.throws_away(by, id, &seen).await);
        assert_eq!(said["changed"], true, "{said}");
    }

    async fn is_gone_there(&self, there: &str) {
        until("its end there", async || self.org.artifact(there).is_none()).await;
        self.has_nothing_left().await;
    }

    /// The owner shares it. It is there by then, and nobody here knows, for the answer was lost and
    /// its server cannot be reached since.
    async fn is_shared_unknown(&self, id: &str) {
        self.org.loses_then_is_away("POST /v1/artifacts");
        let (shared, _) = self.told("", &["share", "--org", "org-alpha"], id).await;
        assert_eq!(shared.out["org_sync"]["state"], "sending", "{shared:?}");
    }

    /// The same, and the owner ends that again.
    async fn is_there_unknown(&self, id: &str) {
        self.is_shared_unknown(id).await;
        self.told("", &["unshare"], id).await;
    }

    /// What is there of this member's, by what its text is.
    fn texts_there(&self) -> Vec<String> {
        let all = self.org.artifacts().into_iter();
        let mut all: Vec<String> = all
            .map(|one| one["content"].as_str().unwrap().to_owned())
            .collect();
        all.sort();
        all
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

/// Nobody here knew that it is there when its owner ended that it is shared and threw it away.
/// Another one that says the same is theirs as well, and stays.
#[tokio::test]
async fn one_that_nobody_knew_to_be_there_is_removed_there_too() {
    for takes_names in [true, false] {
        let scene = Scene::new(&format!("thrown-unknown-{takes_names}")).await;
        if !takes_names {
            scene.org.before_names();
        }
        let twin = scene.writes(OWN, "One.").await;
        let stays = scene.shares(&twin).await;
        let id = scene.writes(OWN, "One.").await;
        scene.is_there_unknown(&id).await;
        scene.is_thrown_away("", &id).await;
        assert_eq!(scene.texts_there(), ["One.", "One."]);
        assert_eq!(waiting(&scene.host.app.org, "org-alpha").len(), 1);
        scene.org.away(false);
        until("its end there", async || scene.texts_there() == ["One."]).await;
        scene.has_nothing_left().await;
        assert_eq!(scene.org.shared(&stays)["scope"], "org");
    }
}

/// While another one that says the same is on its way to a server that takes no names, nobody can
/// tell which of the two it is that is there.
#[tokio::test]
async fn none_is_removed_that_may_be_another_one() {
    let scene = Scene::new("thrown-twin").await;
    scene.org.before_names();
    let id = scene.writes(OWN, "One.").await;
    scene.is_there_unknown(&id).await;
    let link = |id: &str| Shared::find(&scene.host.app, id).unwrap().link();
    let State::Beginning(begun) = link(&id).unwrap().state else {
        panic!("{:?}", link(&id));
    };
    scene.is_thrown_away("", &id).await;
    let twin = scene.writes(OWN, "One.").await;
    scene
        .told("", &["share", "--org", "org-alpha"], &twin)
        .await;
    let shared = Shared::find(&scene.host.app, &twin).unwrap();
    let one = scene.host.app.org.desk().one(&twin).lock_owned().await;
    let goes = move |work: &Work| {
        work.relink(|now| {
            let state = State::Beginning(Begun {
                ends: false,
                ..begun.clone()
            });
            Some(OrgLink {
                state,
                ..now.link.clone()
            })
        })
    };
    let work = shared.work(&scene.host.app);
    work.on_its_own(one, goes).await.unwrap();

    let (app, org) = (
        &scene.host.app,
        scene.host.app.org.reach("org-alpha").unwrap(),
    );
    let theirs = Theirs::of(&app.org, "org-alpha").unwrap();
    let [noted] = &theirs.ids()[..] else {
        panic!("{:?}", theirs.ids());
    };
    let ends = theirs.get(noted).ends.unwrap();
    let done = ends.finish(app, &org, theirs.clone(), noted.clone()).await;
    let why = done.unwrap_err();
    assert!(why.passing() && why.code == "sharing_busy", "{why}");
    assert!(theirs.get(noted).ends.is_some());
}

/// An agent is deleted, and everything it made is gone with it. What its owner had ended goes on,
/// and what is shared stays with those who read it.
#[tokio::test]
async fn what_an_owner_ended_goes_on_without_the_agent_that_made_it() {
    let scene = Scene::new("thrown-agent").await;
    let mut there = Vec::new();
    for text in ["One.", "Two."] {
        let id = scene.writes(HERS, text).await;
        there.push((scene.shares(&id).await, id));
    }
    let unknown = scene.writes(HERS, "Three.").await;
    scene.is_there_unknown(&unknown).await;
    scene.told("", &["unshare"], &there[0].1).await;
    assert_eq!(scene.texts_there(), ["One.", "Three.", "Two."]);

    let path = format!("/agents/{HERS}");
    let gone = done(scene.host.asks(Method::DELETE, &path, Value::Null).await);
    assert_eq!(gone["ok"], true, "{gone}");
    assert_eq!(waiting(&scene.host.app.org, "org-alpha").len(), 2);
    scene.org.away(false);
    until("both ends there", async || scene.texts_there() == ["Two."]).await;
    scene.has_nothing_left().await;
    assert_eq!(scene.org.shared(&there[1].0)["scope"], "org");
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

/// What goes away for everybody is removed there whoever reads it, also where this computer never
/// heard whether it is there.
#[tokio::test]
async fn what_goes_for_everybody_is_gone_there_whoever_reads_it() {
    let scene = Scene::new("thrown-for-all").await;
    let (read, unknown) = (
        scene.writes(HERS, "One.").await,
        scene.writes(HERS, "Two.").await,
    );
    scene.shares(&read).await;
    scene.is_shared_unknown(&unknown).await;
    assert_eq!(scene.texts_there(), ["One.", "Two."]);
    let app = &scene.host.app;
    for id in [&read, &unknown] {
        let link = Shared::find(app, id).and_then(|shared| shared.link());
        let left = LeftThere::for_all(app, id, &link.unwrap()).await.unwrap();
        scene.is_thrown_away("", id).await;
        left.unwrap().goes_on(app);
    }
    scene.org.away(false);
    until("both ends there", async || scene.texts_there().is_empty()).await;
    scene.has_nothing_left().await;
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
