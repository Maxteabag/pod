//! What waits to be sent and is refused in the end: nothing of it is lost, and its owner is told
//! of it once, with the reason.

use clarp_protocol::requests::CreateAgentRequest;

use super::*;
use crate::fleet::Amend;

/// Whom a wish names that nobody there goes by.
const FOR_NOBODY: [&str; 4] = ["--org", "org-alpha", "--with", "usr-nobody:view"];

impl Scene {
    /// What the owner was told in this agent's chat of what was refused.
    pub(super) async fn told_of(&self, session: &str) -> Vec<Value> {
        self.own_artifacts(session, true).await
    }

    /// The artifacts of this agent's: what was told of refusals, or all the others.
    pub(super) async fn own_artifacts(&self, session: &str, of_refusals: bool) -> Vec<Value> {
        let path = format!("/artifacts?session={session}&full=1");
        let listed = done(self.host.asks(Method::GET, &path, Value::Null).await);
        let mut rows = listed["artifacts"].as_array().unwrap().clone();
        rows.retain(|row| {
            let reference = row["reference_id"].as_str().unwrap();
            reference.starts_with("org-refused:") == of_refusals
        });
        rows
    }

    /// Waits for the one thing the owner is told of it, and answers what they read.
    pub(super) async fn is_told(&self, session: &str) -> (String, String) {
        until("the word to the owner", async || {
            !self.told_of(session).await.is_empty()
        })
        .await;
        settled().await;
        let mut told = self.told_of(session).await;
        assert_eq!(told.len(), 1, "{told:?}");
        let card = told.remove(0);
        let text = |field: &Value| field.as_str().unwrap().to_owned();
        (
            text(&card["artifact_id"]),
            format!(
                "{}\n{}",
                text(&card["title"]),
                text(&card["payload"]["content"])
            ),
        )
    }

    /// Something of this agent's that its owner shares with somebody who is not there.
    async fn shares_with_nobody(&self, session: &str) -> String {
        let id = self.writes(session, "One.").await;
        self.is_for_nobody(&id).await;
        id
    }

    /// The owner shares it with somebody who is not there, while nobody can say so.
    async fn is_for_nobody(&self, id: &str) {
        self.org.away(true);
        let shared = self
            .artifact("", &[&["share", id], &FOR_NOBODY[..]].concat())
            .await;
        assert_eq!(
            (shared.exit, &shared.out["org_sync"]["state"]),
            (1, &json!("sending")),
            "{shared:?}"
        );
        self.org.away(false);
        until("the refusal", async || {
            self.sync_of(id).await["failed"] == "unknown_member"
        })
        .await;
    }

    /// An agent changes what bob wrote while the server is away.
    pub(super) async fn writes_into_one_of_bobs(&self, by: &str, text: &str) -> String {
        let id = self.org.publish("usr-bob", "org", "Bob's plan", "By bob.");
        let read = self.artifact(by, &["show", &id]).await;
        assert_eq!(read.exit, 0, "{read:?}");
        self.org.away(true);
        let words = [
            "update",
            &id,
            "--org",
            "org-alpha",
            "--revision",
            "1",
            "--content",
            text,
        ];
        let said = self.artifact(by, &words).await;
        assert_eq!(said.out["sent"], false, "{said:?}");
        // It is tried again, and then not for a while: whatever becomes of its agent meanwhile is
        // so when it goes.
        let of_it = format!("/v1/artifacts/{id}");
        let asked = || ["/v1/peers/self/card", &of_it].map(|path| self.org.asked("GET", path));
        let before = asked();
        until("another try", async || asked() != before).await;
        id
    }

    /// Nothing is left that goes there by itself.
    pub(super) async fn has_nothing_left(&self) {
        until("nothing to wait", async || {
            self.kept_in("shared").is_empty()
        })
        .await;
    }

    /// What the owner has of an agent's that could not send it itself: the text is theirs to
    /// read, and whoever holds it for them reads none of it.
    async fn is_the_owners(&self, holder: &str, words: &str) {
        let has = || async {
            let rows = self.own_artifacts(holder, false).await;
            rows.into_iter()
                .find(|row| row["payload"]["content"] == words)
        };
        until("the owner's own", async || has().await.is_some()).await;
        let row = has().await.unwrap();
        let read = self
            .read_by(holder, row["artifact_id"].as_str().unwrap())
            .await;
        let read = read.to_string();
        assert!(!read.contains(words) && !read.contains("Bob's"), "{read}");
    }
}

/// A wish that the server refuses after a while stays where the owner made it, with the reason,
/// and is neither tried nor told over and over.
#[tokio::test]
async fn a_share_that_is_refused_later_stays_and_is_told_once() {
    let scene = Scene::new("refused-share").await;
    let turns = scene.turns(HERS).await;
    let id = scene.shares_with_nobody(HERS).await;
    let (card, told) = scene.is_told(HERS).await;
    let wanted = "“The plan” was to be shared with Organization alpha, for one person by name. That \
                  was refused:";
    assert!(told.contains(wanted), "{told}");
    assert!(!told.contains("org-alpha") && !told.contains(&id), "{told}");
    // Its agent reads that there is such a card, and nothing of what the server said.
    let read = scene.read_by(HERS, &card).await.to_string();
    assert!(
        read.contains("unknown_member") && !read.contains("usr-nobody"),
        "{read}"
    );

    let tried = || scene.org.asked("POST", "/v1/artifacts");
    let before = tried();
    scene.heard(&id);
    settled().await;
    scene.listens().await;
    scene.org.cut();
    settled().await;
    scene.is_told(HERS).await;
    let sync = scene.sync_of(&id).await;
    assert_eq!(
        (&sync["state"], &sync["failed"], tried()),
        (&json!("sending"), &json!("unknown_member"), before),
        "{sync}"
    );
    assert!(scene.org.artifacts().is_empty());
    assert_eq!(scene.turns(HERS).await, turns, "nobody is asked about it");

    // Only the owner says who may read it then. An agent makes nothing else of it.
    let wider = scene
        .artifact(HERS, &["share", &id, "--scope", "org"])
        .await;
    assert!(
        wider.exit == 1 && wider.err.contains("already_shared"),
        "{wider:?}"
    );
    let for_bob = ["share", &id, "--org", "org-alpha", "--with", "usr-bob:view"];
    let shared = scene.artifact("", &for_bob).await;
    assert_eq!(
        (shared.exit, &shared.out["org_sync"]["state"]),
        (0, &json!("live")),
        "{shared:?}"
    );
    assert_eq!(shared.out["org_sync"]["failed"], Value::Null);

    // Or they take it back.
    let id = scene.shares_with_nobody(OWN).await;
    scene.is_told(OWN).await;
    let back = scene.artifact("", &["unshare", &id]).await;
    assert_eq!(
        (back.exit, &back.out["org_sync"]),
        (0, &Value::Null),
        "{back:?}"
    );
    assert_eq!(scene.org.artifacts().len(), 1);
}

/// An agent that is put away has done what it was for. What it wrote goes where it was written
/// for.
#[tokio::test]
async fn what_an_agent_wrote_is_sent_after_it_was_archived() {
    let scene = Scene::new("refused-archived").await;
    let id = scene.writes_into_one_of_bobs(HERS, "Hers.").await;
    let archived = scene
        .host
        .app
        .fleet
        .amend(HERS.to_owned(), Amend::Archive(true));
    archived.await.unwrap().unwrap();
    scene.org.away(false);
    let copy = scene.there(&id, 2).await;
    assert_eq!(
        (&copy["content"], &copy["updated_by_agent"]),
        (&json!("Hers."), &json!(HERS))
    );
    scene.has_nothing_left().await;
    assert!(scene.told_of(HERS).await.is_empty());
}

/// It is in no agent's chat. One of the organization's agents could do nothing about it, whatever
/// its owner told that one, also where it was the last at work.
#[tokio::test]
async fn what_came_by_a_link_is_spoken_of_where_an_agent_can_act_on_it() {
    let scene = Scene::new("refused-came").await;
    let id = scene.receives("One.").await;
    scene.host.tells(HERS, "Go on.").await;
    scene.is_for_nobody(&id).await;
    let (_, told) = scene.is_told(OWN).await;
    assert!(told.contains("The plan"), "{told}");
    assert!(scene.told_of(HERS).await.is_empty());
}

/// Whoever wrote it has no part in the organization any more, so nothing of it goes there. Its
/// owner has it instead.
#[tokio::test]
async fn what_an_agent_wrote_that_is_gone_is_its_owners() {
    for (name, moved, holder) in [
        ("refused-deleted", false, OWN),
        ("refused-moved", true, HERS),
    ] {
        let scene = Scene::new(name).await;
        let words = "Hers, and not lost.";
        let id = scene.writes_into_one_of_bobs(HERS, words).await;
        if moved {
            let amended = scene
                .host
                .app
                .fleet
                .amend(HERS.to_owned(), Amend::Org(None));
            amended.await.unwrap().unwrap();
        } else {
            let path = format!("/agents/{HERS}");
            done(scene.host.asks(Method::DELETE, &path, Value::Null).await);
        }
        scene.org.away(false);
        scene.is_the_owners(holder, words).await;
        scene.has_nothing_left().await;
        settled().await;
        assert_eq!(scene.org.revisions(&id).len(), 1, "{name}");
        assert_eq!(scene.own_artifacts(holder, false).await.len(), 1, "{name}");
    }
}

/// The same where the computer leaves the organization before it was sent.
#[tokio::test]
async fn what_waits_when_an_organization_is_left_is_its_owners() {
    let scene = Scene::new("refused-left").await;
    let words = "Hers, and not lost.";
    scene.writes_into_one_of_bobs(HERS, words).await;
    let left = scene
        .host
        .asks(Method::DELETE, "/orgs/org-alpha", Value::Null)
        .await;
    done(left);
    scene.is_the_owners(HERS, words).await;
    assert_eq!(scene.own_artifacts(HERS, false).await.len(), 1);
}

/// What somebody else has to let it do, or has to choose, is told too: it is seen nowhere else.
#[tokio::test]
async fn a_change_of_somebody_elses_that_is_refused_is_told_once() {
    let scene = Scene::new("refused-change").await;
    let id = scene.writes_into_one_of_bobs(HERS, "Hers.").await;
    scene
        .org
        .shares("usr-bob", &id, "private", &[("usr-alice", "view")]);
    scene.org.away(false);
    let (card, told) = scene.is_told(HERS).await;
    let into = "What agent-alice wrote into “Bob's plan” in Organization alpha is not there.";
    assert!(told.contains(into) && told.contains("Hers."), "{told}");
    assert!(!told.contains(&id) && !told.contains("pod-admin"), "{told}");
    let read = scene.read_by(HERS, &card).await.to_string();
    assert!(
        read.contains("artifact_read_only") && read.contains(&id) && read.contains("--theirs"),
        "{read}"
    );
    // Neither another look nor what bob does meanwhile has it told again.
    scene.listens().await;
    scene.org.revise("usr-bob", &id, "By bob, again.");
    settled().await;
    scene.org.cut();
    settled().await;
    scene.is_told(HERS).await;
    // He lets her, and now the two do not go together: that is another reason.
    scene
        .org
        .shares("usr-bob", &id, "private", &[("usr-alice", "edit")]);
    until("the other reason", async || {
        scene.told_of(HERS).await.len() == 2
    })
    .await;
    let cards = scene.told_of(HERS).await;
    let conflicts = cards
        .iter()
        .filter(|card| card["reference_id"].as_str().unwrap().contains("conflict"));
    assert_eq!(conflicts.count(), 1, "{cards:?}");
}

/// An agent that works for another organization reads nothing of this one: neither what was written
/// for it, where that agent made the one that wrote it and moved away with it, nor that something
/// was refused, where it was the last at work.
#[tokio::test]
async fn no_agent_of_another_organization_is_told() {
    const OTHER: &str = "agent-beta";
    let scene = Scene::new("refused-elsewhere").await;
    let beta = OrgServer::start("org-beta");
    beta.person("alice", "member");
    scene.host.joins(&beta, "usr-alice").await;
    scene.host.agent(OTHER, Some("org-alpha")).await;
    let fleet = &scene.host.app.fleet;
    let asked = CreateAgentRequest {
        name: "agent-made".to_owned(),
        backend: Some("claude".to_owned()),
        org_id: Some("org-alpha".to_owned()),
        parent: Some(OTHER.to_owned()),
        ..CreateAgentRequest::default()
    };
    let made = fleet.create(asked).await.unwrap().unwrap().session;
    let amends = async |session: &str, change: Amend| {
        let amended = fleet.amend(session.to_owned(), change).await;
        amended.unwrap().unwrap();
    };
    let words = "Hers, and not lost.";
    scene.writes_into_one_of_bobs(&made, words).await;
    for session in [&made, OTHER] {
        amends(session, Amend::Org(Some("org-beta".to_owned()))).await;
    }
    amends(&made, Amend::Archive(true)).await;
    scene.org.away(false);
    scene.is_the_owners(HERS, words).await;

    let id = scene.writes_into_one_of_bobs(HERS, "Hers.").await;
    scene
        .org
        .shares("usr-bob", &id, "private", &[("usr-alice", "view")]);
    amends(HERS, Amend::Archive(true)).await;
    scene.host.tells(OTHER, "Go on.").await;
    scene.org.away(false);
    let about = "What agent-alice wrote into “Bob's plan” in Organization alpha is not there.";
    until("the word to the owner", async || {
        let cards = scene.told_of(OWN).await;
        cards.iter().any(|card| card.to_string().contains(about))
    })
    .await;
    for of_refusals in [true, false] {
        let reads = scene.own_artifacts(OTHER, of_refusals).await;
        assert!(reads.is_empty(), "{reads:?}");
    }
}
