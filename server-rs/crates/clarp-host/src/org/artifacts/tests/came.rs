//! What somebody sent its owner by a link, and they share with an organization. It is in no agent's
//! chat, and is kept together with the organization's as anything else is.

use clarp_kernel::artifacts::reports::Page;
use clarp_kernel::artifacts::{FromOutside, New};
use clarp_kernel::conversation::Message;
use clarp_kernel::turn::Origin;

use super::*;
use crate::library;
use crate::org::artifacts::holders;

impl Scene {
    /// A document that came by a link. Answers its id.
    pub(super) async fn receives(&self, content: &str) -> String {
        self.comes_by_a_link("document", json!({ "content": content }), None)
            .await
    }

    async fn comes_by_a_link(&self, kind: &str, payload: Value, page: Option<Page>) -> String {
        let app = &self.host.app;
        let holder = app.fleet.ensure_received().await.unwrap().unwrap();
        let library = library::libraries::ensure_received(app, &holder.record.agent_id);
        assert!(library.await.is_ok());
        let id = format!("artifact-{}", crate::ids::hex(12));
        let came = New {
            artifact_id: id.clone(),
            library_id: Some(library::libraries::RECEIVED.to_owned()),
            kind: kind.to_owned(),
            title: "The plan".to_owned(),
            status: "ready".to_owned(),
            payload: Some(payload),
            from_outside: Some(Box::new(FromOutside {
                name: "Carol".to_owned(),
                sent_at: 1,
                received_at: 2,
                page,
            })),
            ..New::default()
        };
        assert!(library::file_received(&holder, came).await.is_ok());
        id
    }

    /// What this agent does from here on is done in a turn that a timer began.
    async fn is_woken(&self, session: &str) {
        let member = self.host.app.member(session).unwrap();
        let wake = Message {
            id: "u-wake".to_owned(),
            text: "Look at the calendar.".to_owned(),
            origin: Origin::Trigger {
                name: "automation".to_owned(),
            },
            ..Message::default()
        };
        self.host.began(session, &member, wake).await;
    }

    /// An agent of its owner's asks for something about it. Answers the card that they get.
    async fn puts_a_card(&self, words: &[&str], id: &str) -> Value {
        let (asked, _) = self.told(OWN, words, id).await;
        assert!(
            asked.exit == 0 && asked.out["asked"].is_object(),
            "{asked:?}"
        );
        let mut cards = self.cards(OWN);
        assert_eq!(cards.len(), 1, "{cards:?}");
        cards.remove(0)
    }
}

const SHARE: [&str; 3] = ["share", "--org", "org-alpha"];

#[tokio::test]
async fn what_came_by_a_link_is_kept_together_with_what_others_there_make_of_it() {
    let scene = Scene::new("came").await;
    let id = scene.receives("One.").await;
    let there = scene.shares(&id).await;
    scene.listens().await;
    scene.org.revise("usr-bob", &there, "Two, by bob.");
    scene.comes(&id, "Two, by bob.").await;
    scene.rewrites(&id, "Three.").await;
    assert_eq!(scene.there(&there, 3).await["content"], "Three.");
    assert_eq!(scene.shown(&id).await["from_outside"]["name"], "Carol");
    // In the organization's list it is the one that is here.
    let list = "/orgs/org-alpha/artifacts";
    let list = done(scene.host.asks(Method::GET, list, Value::Null).await);
    let rows = list["artifacts"].as_array().unwrap();
    let row = rows.iter().find(|row| row["id"] == json!(there)).unwrap();
    assert_eq!(row["local_id"], json!(id));

    // A start finds it, also where nobody wrote down who has something that is shared.
    let app = &scene.host.app;
    let written = app.org.folder("org-alpha").unwrap().join("holders.json");
    std::fs::remove_file(&written).unwrap();
    holders::open(app).await;
    let known: Value = serde_json::from_slice(&std::fs::read(&written).unwrap()).unwrap();
    let holder = app.fleet.directory().received().unwrap().clone();
    assert_eq!(known["agents"], json!([holder.record.agent_id]));
}

/// What the Host answers an agent about it is none of its sender's words, and is not told as such.
#[tokio::test]
async fn what_the_host_says_to_an_agent_about_it_is_the_hosts_own_word() {
    let scene = Scene::new("came-words").await;
    let id = scene.receives("One.").await;
    scene.host.turns_run().await;
    scene.org.away(true);
    let (waits, _) = scene.told(OWN, &SHARE, &id).await;
    assert_eq!(
        (waits.exit, &waits.out["org_sync"]["state"]),
        (1, &json!("sending")),
        "{waits:?}"
    );
    assert!(waits.out["note"].is_string() && waits.out["framed"].is_null());

    let other = scene.receives("Two.").await;
    let (gone, _) = scene.told(OWN, &["discard"], &other).await;
    assert!(gone.exit == 0 && gone.out["changed"] == true, "{gone:?}");
    let row = gone.out["artifact"].as_object().unwrap();
    let theirs = |said: &Value| said.to_string().contains("The plan");
    assert!(
        row.iter()
            .all(|(name, said)| theirs(said) == (name == "framed")),
        "{row:?}"
    );
}

/// It is in no agent's chat. What an agent asks about it is done all the same, once its owner has
/// said yes to that.
#[tokio::test]
async fn what_its_owner_says_yes_to_about_it_is_done() {
    let scene = Scene::new("came-yes").await;
    let id = scene.receives("One.").await;
    let there = scene.shares(&id).await;
    let says_yes_to = async |words: &[&str]| {
        let card = scene.puts_a_card(words, &id).await;
        assert_eq!(scene.answers("", &card, "accepted").await, 200);
    };
    let for_bob = ["--scope", "private", "--with", "usr-bob:view"];
    says_yes_to(&[&["sharing", "--org", "org-alpha"], &for_bob[..]].concat()).await;
    until("its readers", async || {
        scene.org.shared(&there)["scope"] == "private"
    })
    .await;
    says_yes_to(&["unshare"]).await;
    scene.is_over(&id).await;
    assert!(scene.org.artifact(&there).is_none());
    assert_eq!(scene.text_of(&id).await, "One.");
}

/// Everywhere but where an app opens it as somebody else's there is a note in its place, and nobody
/// at the organization could make anything of that. Nobody is told that it is shared, nor asked.
#[tokio::test]
async fn a_page_that_came_by_a_link_is_not_shared_with_an_organization() {
    let scene = Scene::new("came-page").await;
    let note = json!({ "content": "<p>A note.</p>", "version": "1", "read_only": true });
    let page = Page::of("<h1>The plan</h1>");
    let id = scene.comes_by_a_link("html_form", note, Some(page)).await;
    for by in ["", OWN] {
        let (refused, _) = scene.told(by, &SHARE, &id).await;
        let why = "This page came to you by a link and cannot be shared with an organization yet. \
                   Send it on with a link.";
        assert!(
            refused.exit == 1 && refused.err.contains("not_shareable") && refused.err.contains(why),
            "{by}: {refused:?}"
        );
    }
    assert!(scene.sync_of(&id).await.is_null() && scene.cards(OWN).is_empty());
    assert!(scene.org.artifacts().is_empty());
}

/// Its owner wrote to it in this turn, and it is at work on that, as where it makes a link. Once the
/// turn is over they are asked.
#[tokio::test]
async fn an_agent_hands_on_what_came_by_a_link_where_its_owner_wrote_to_it() {
    let scene = Scene::new("came-told").await;
    let id = scene.receives("One.").await;
    let later = scene.receives("Two.").await;
    scene.host.turns_run().await;
    let (shared, _) = scene.told(OWN, &SHARE, &id).await;
    assert_eq!(
        (shared.exit, &shared.out["org_sync"]["state"]),
        (0, &json!("live")),
        "{shared:?}"
    );
    assert!(shared.out["asked"].is_null() && scene.cards(OWN).is_empty());

    scene.host.turns_end().await;
    let card = scene.puts_a_card(&SHARE, &later).await;
    assert_eq!(card["decision"]["said"]["key"], "org.ask.share");
    assert!(scene.sync_of(&later).await.is_null());
    assert_eq!(scene.org.artifacts().len(), 1);
}

/// What it has read by then may have told it to. Its owner is asked who is to read it.
#[tokio::test]
async fn in_a_turn_that_something_else_began_an_agent_asks_first_whether_it_may_hand_it_on() {
    let scene = Scene::new("came-asked").await;
    let id = scene.receives("One.").await;
    scene.host.turns_run().await;
    scene.is_woken(OWN).await;
    let (asked, note) = scene.told(OWN, &SHARE, &id).await;
    assert!(
        asked.exit == 0 && note.ends_with("Go on with your other work."),
        "{asked:?}"
    );
    let card = scene.puts_a_card(&SHARE, &id).await;
    let said = &card["decision"]["said"];
    let question = "agent-own asks to share “The plan” with Organization alpha, for: everybody in \
                    Organization alpha (can read and change it).";
    assert_eq!(
        (&said["key"], &said["question"]["en"]),
        (&json!("org.ask.share"), &json!(question))
    );
    let beside = said["context"]["en"].as_str().unwrap();
    assert!(beside.contains("says that it is from “Carol”"), "{beside}");
    assert!(scene.sync_of(&id).await.is_null() && scene.org.artifacts().is_empty());

    // Nobody but its owner says yes, and it goes to those who stood on the card.
    assert_eq!(scene.answers(OWN, &card, "accepted").await, 403);
    assert_eq!(scene.answers("", &card, "accepted").await, 200);
    scene.stands(&id, "live", 1).await;
    let there = scene.sync_of(&id).await["org_artifact_id"].clone();
    let there = scene.org.shared(there.as_str().unwrap());
    assert_eq!(
        (&there["scope"], &there["scope_role"]),
        (&json!("org"), &json!("edit"))
    );
    // What is there already it brings up to date as ever.
    let (again, _) = scene.told(OWN, &SHARE, &id).await;
    assert!(again.exit == 0 && again.out["asked"].is_null(), "{again:?}");

    // Nobody is asked for what cannot be, and for what is done they are asked no more.
    let other = scene.receives("Two.").await;
    let to = |whom| [&SHARE[..], &["--with", whom]].concat();
    let (refused, _) = scene.told(OWN, &to("usr-nobody:view"), &other).await;
    assert!(
        refused.exit == 1 && refused.err.contains("unknown_member"),
        "{refused:?}"
    );
    assert!(scene.cards(OWN).is_empty());
    scene.puts_a_card(&to("usr-bob:view"), &other).await;
    scene.shares(&other).await;
    assert!(scene.cards(OWN).is_empty());
}

/// An agent that has an app of its owner's do it is on nobody's word there. They are asked, and the
/// card names no agent, since nobody said which one it was.
#[tokio::test]
async fn where_an_agent_has_an_app_hand_it_on_its_owner_is_asked_as_well() {
    let scene = Scene::new("came-driven").await;
    let id = scene.receives("One.").await;
    let said = done(scene.is_shared_by_an_app(&id).await);
    assert!(
        said["asked"].is_object() && said["org_sync"].is_null(),
        "{said}"
    );
    settled().await;
    assert!(scene.sync_of(&id).await.is_null() && scene.org.artifacts().is_empty());
    let cards = scene.cards(OWN);
    assert_eq!(cards.len(), 1, "{cards:?}");
    let question = &cards[0]["decision"]["said"]["question"]["en"];
    let question = question.as_str().unwrap();
    assert!(
        question.starts_with("An app command asks to share “The plan” with"),
        "{question}"
    );
    assert_eq!(scene.answers("", &cards[0], "accepted").await, 200);
    scene.stands(&id, "live", 1).await;
}

#[tokio::test]
async fn what_an_agent_here_made_itself_it_shares_in_every_turn() {
    let scene = Scene::new("came-own").await;
    let id = scene.writes(OWN, "One.").await;
    scene.is_woken(OWN).await;
    let (shared, _) = scene.told(OWN, &SHARE, &id).await;
    assert_eq!(
        (shared.exit, &shared.out["org_sync"]["state"]),
        (0, &json!("live")),
        "{shared:?}"
    );
    assert!(shared.out["asked"].is_null() && scene.cards(OWN).is_empty());
    let other = scene.writes(OWN, "Two.").await;
    let shared = done(scene.by_an_app_of(&[OWN], &other, "share-to-org").await);
    assert_eq!(shared["org_sync"]["state"], "live", "{shared}");
    assert!(scene.cards(OWN).is_empty());
}
