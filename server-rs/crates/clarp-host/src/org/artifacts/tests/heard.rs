//! What an organization's server tells by itself, and what this computer makes of it.

use std::time::Duration;

use super::*;
use crate::org::listener;

impl Scene {
    /// Has this Host listen to the organization from here on.
    pub(super) async fn listens(&self) {
        let before = self.opened();
        listener::start(&self.host.app);
        until("the stream", async || self.opened() > before).await;
        settled().await;
    }

    /// How often this Host asked for the organization's stream.
    fn opened(&self) -> usize {
        self.org.asked("GET", "/v1/events")
    }

    /// How far it has heard the stream, as it is written down.
    fn heard_to(&self) -> Option<u64> {
        let folder = self.host.app.org.folder("org-alpha")?;
        std::fs::read_to_string(folder.join("heard"))
            .ok()?
            .parse()
            .ok()
    }

    pub(super) async fn comes(&self, id: &str, words: &str) {
        until(words, async || self.text_of(id).await.contains(words)).await;
    }

    /// Where this Host gives out the one file that it has, for this artifact.
    fn file_of(&self, id: &str) -> String {
        let file = self.kept_in("media").remove(0);
        format!("/orgs/org-alpha/artifacts/{id}/media/{file}")
    }

    /// What the owner (`""`) or an agent is answered that asks for a file.
    async fn opens(&self, by: &str, path: &str) -> u16 {
        let asked = match by {
            "" => self.host.asks(Method::GET, path, Value::Null).await,
            by => {
                self.host
                    .agent_asks(by, Method::GET, path, Value::Null)
                    .await
            }
        };
        let (status, said) = asked;
        assert!(
            (status == 409) == (said["error"] == "org_sign_in_refused"),
            "{said}"
        );
        status
    }

    /// Waits until the server was heard to refuse the sign-in: the file is for nobody then.
    async fn is_shut_out(&self, path: &str) {
        for by in [HERS, ""] {
            until("the refusal", async || self.opens(by, path).await == 409).await;
        }
    }
}

#[tokio::test]
async fn what_others_change_comes_here_by_itself_and_wakes_nobody() {
    let scene = Scene::new("heard-changes").await;
    let id = scene.writes(HERS, "One.").await;
    let there = scene.shares(&id).await;
    scene.listens().await;
    let turns = scene.turns(HERS).await;
    scene.org.revise("usr-bob", &there, "Two, by bob.");
    scene.comes(&id, "Two, by bob.").await;
    // The connection breaks, and he goes on in that moment.
    scene.org.cut();
    scene.org.revise("usr-bob", &there, "Three, by bob.");
    scene.comes(&id, "Three, by bob.").await;
    // The server is gone for a while, and something was written on both sides.
    scene.org.away(true);
    scene
        .changes("", &id, json!({ "title": "The better plan" }))
        .await;
    scene.org.revise("usr-bob", &there, "Four, by bob.");
    scene.org.away(false);
    scene.comes(&id, "Four, by bob.").await;
    let copy = scene.there(&there, 5).await;
    assert_eq!(
        (&copy["title"], &copy["content"]),
        (&json!("The better plan"), &json!("Four, by bob."))
    );
    assert_eq!(scene.shown(&id).await["title"], "The better plan");
    assert_eq!(
        scene.turns(HERS).await,
        turns,
        "nobody is asked what to make of it"
    );

    // Each of his is told with the time he made it, however late it was heard of.
    let made = scene.org.revisions(&there);
    let his = scene.history(&id).await;
    let his = his.iter().filter(|row| row["updated_by"] == "usr-bob");
    let mut told = Vec::new();
    for row in his {
        let revision = &row["org_revision"];
        let there = made.iter().find(|made| made["revision"] == *revision);
        assert_eq!(row["created_at"], there.unwrap()["updated_at"], "{row}");
        told.push(revision.clone());
    }
    assert_eq!(json!(told), json!([4, 3, 2]));
}

#[tokio::test]
async fn it_goes_on_from_where_it_was_heard_to() {
    let scene = Scene::new("heard-place").await;
    let org = &scene.org;
    let id = org.publish("usr-bob", "org", "The plan", "One.");
    scene.listens().await;
    assert_eq!(org.listened(), [None], "it begins with now");
    for words in ["Two.", "Three.", "Four."] {
        org.revise("usr-bob", &id, words);
    }
    let all = org.told_so_far();
    until("the place", async || scene.heard_to() == Some(all)).await;
    org.cut();
    until("the stream again", async || org.listened().len() == 2).await;
    assert_eq!(org.listened()[1], Some(all));

    // It is over with the membership, and so is what is known of it.
    done(
        scene
            .host
            .asks(Method::DELETE, "/orgs/org-alpha", Value::Null)
            .await,
    );
    let opened = scene.opened();
    org.cut();
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!((scene.opened(), scene.heard_to()), (opened, None));
}

/// Nothing of an artifact stays on this computer once this member may not read it, whether that
/// is told, or found out after a time without the server.
#[tokio::test]
async fn nothing_stays_of_what_is_closed_to_this_member() {
    let scene = Scene::new("heard-closed").await;
    let org = &scene.org;
    scene.listens().await;
    for (way, away) in [
        ("withdrawn", false),
        ("removed", false),
        ("withdrawn", true),
        ("removed", true),
    ] {
        let file = org.brings("usr-bob", "image/png", &png(b"canary-picture"));
        let made = json!({
            "title": "canary-title", "content": format!("canary-text ![a](/v1/media/{file})"),
            "scope": "private", "members": [{ "user_id": "usr-alice", "role": "view" }],
        });
        let id = org.publishes("usr-bob", made)["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let path = format!("/orgs/org-alpha/artifacts/{id}");
        done(
            scene
                .host
                .agent_asks(HERS, Method::GET, &path, Value::Null)
                .await,
        );
        let picture = format!("{path}/media/{file}");
        assert_eq!(
            scene
                .host
                .agent_asks(HERS, Method::GET, &picture, Value::Null)
                .await
                .0,
            200
        );
        let pulled = scene
            .host
            .admin(HERS, &["org", "pull", "--artifact", &id])
            .await;
        assert_eq!(pulled.exit, 0, "{pulled:?}");
        assert_eq!(scene.kept_in("media"), [file], "{way}");

        org.away(away);
        match way {
            "withdrawn" => {
                org.shares("usr-bob", &id, "private", &[]);
            }
            _ => org.removes("usr-bob", &id),
        }
        org.away(false);
        let what = format!("{way}, away: {away}");
        until(&what, async || scene.kept_in("media").is_empty()).await;
        let (status, said) = scene
            .host
            .agent_asks(HERS, Method::GET, &path, Value::Null)
            .await;
        let why = said["message"].as_str().unwrap_or_default();
        assert!(
            status == 404 && why.contains("no longer shared with you"),
            "{what}: {said}"
        );
        let told = scene.host.admin(HERS, &["org", "pull"]).await;
        assert_eq!(
            told.out["gone"][0]["artifact_id"],
            json!(id),
            "{what}: {told:?}"
        );
        assert_eq!(
            holding(scene.host.data.path(), "canary"),
            Vec::<String>::new(),
            "{what}"
        );
    }
}

/// The files under this folder that have this word in them.
fn holding(folder: &std::path::Path, word: &str) -> Vec<String> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            found.extend(holding(&path, word));
        } else if std::fs::read(&path).is_ok_and(|bytes| {
            bytes
                .windows(word.len())
                .any(|some| some == word.as_bytes())
        }) {
            found.push(path.display().to_string());
        }
    }
    found
}

#[tokio::test]
async fn a_refused_sign_in_ends_it_until_there_is_another() {
    let scene = Scene::new("heard-signed-out").await;
    let id = scene.writes(HERS, "One.").await;
    let there = scene.shares(&id).await;
    scene.listens().await;
    scene.org.sign_out("usr-alice");
    scene.org.cut();
    until("the refusal", async || scene.opened() == 2).await;
    // It would have tried again by now, and more than once.
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(scene.opened(), 2);
    scene.org.revise("usr-bob", &there, "Two, by bob.");
    scene.host.joins(&scene.org, "usr-alice").await;
    scene.comes(&id, "Two, by bob.").await;
    until("the stream again", async || scene.opened() == 3).await;
}

/// What others made was here for one who belongs there. Once the server does not take this
/// computer's sign-in any more nobody is given any of it, and where it says that the member or the
/// device is gone, nothing of it stays.
#[tokio::test]
async fn nothing_others_made_is_given_out_once_the_sign_in_is_refused() {
    for (name, why, is_gone) in [
        ("heard-taken-back", None, true),
        ("heard-inactive", Some("user_inactive"), true),
        ("heard-unknown", Some("invalid_token"), false),
    ] {
        let scene = Scene::new(name).await;
        let picture = scene.has_a_picture().await;
        let path = scene.file_of(&picture);
        scene.listens().await;
        match why {
            None => scene.org.sign_out("usr-alice"),
            why => scene.org.turns_away("usr-alice", why),
        }
        scene.org.cut();
        scene.is_shut_out(&path).await;
        settled().await;
        assert_eq!(scene.kept_in("media").is_empty(), is_gone, "{name}");

        // Signed in anew, it is opened again.
        scene.org.turns_away("usr-alice", None);
        scene.host.joins(&scene.org, "usr-alice").await;
        assert_eq!(scene.opens(HERS, &path).await, 200, "{name}");
    }
}

/// Where the server takes the same sign-in again after a while, all goes on: what was closed
/// meanwhile is found out, and what an agent wrote before is sent.
#[tokio::test]
async fn one_that_is_let_in_again_is_as_it_was() {
    let scene = Scene::new("heard-let-in-again").await;
    let picture = scene.has_a_picture().await;
    let path = scene.file_of(&picture);
    scene.listens().await;
    let waits = scene.writes_into_one_of_bobs(HERS, "By alice.").await;
    scene.org.turns_away("usr-alice", Some("invalid_token"));
    scene.org.away(false);
    scene.org.cut();
    scene.is_shut_out(&path).await;
    scene.org.shares("usr-bob", &picture, "private", &[]);
    settled().await;
    assert_eq!(
        (scene.kept_in("media").len(), scene.kept_in("shared").len()),
        (1, 1)
    );

    scene.org.turns_away("usr-alice", None);
    scene.host.app.org.member("org-alpha").unwrap().look_now();
    until("the picture to be gone", async || {
        scene.kept_in("media").is_empty()
    })
    .await;
    assert_eq!(scene.opens(HERS, &path).await, 404);
    until("what waited", async || {
        scene.org.artifact(&waits).unwrap()["content"] == "By alice."
    })
    .await;
}

/// One from before there was anything to listen to is asked once, and is not lost to this
/// computer for that.
#[tokio::test]
async fn an_older_server_is_not_asked_over_and_over() {
    let scene = Scene::new("heard-older").await;
    scene.org.before_refs();
    scene.listens().await;
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(scene.opened(), 1);
    let id = scene.writes(HERS, "One.").await;
    let there = scene.shares(&id).await;
    scene.org.revise("usr-bob", &there, "Two, by bob.");
    let pulled = scene.host.admin(HERS, &["org", "pull"]).await;
    assert_eq!(pulled.out["changed"][0]["state"], "live", "{pulled:?}");
    assert_eq!(scene.text_of(&id).await, "Two, by bob.");
}
