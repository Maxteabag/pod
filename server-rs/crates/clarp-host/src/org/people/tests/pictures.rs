//! The picture that the others in an organization see of the owner. They change it at once, and an
//! agent shows them the one it means before they say yes.

use clarp_kernel::python::b64encode;

use super::*;
use crate::org::testing::{TAKEN_AT, photo};

/// A photo in a request.
fn with(photo: &[u8]) -> Value {
    json!({ "avatar_base64": b64encode(photo) })
}

impl Scene {
    fn picture(&self) -> Option<Vec<u8>> {
        self.org.picture("usr-alice")
    }

    async fn has_one(&self) -> Value {
        done(self.reads("", "/profile").await)["profile"]["has_avatar"].clone()
    }

    /// The file that this computer has under this id.
    async fn file(&self, id: &str) -> Vec<u8> {
        let id = id.to_owned();
        let read = self.host.app.gallery.ask(move |store| {
            let (_, size) = store.content(&id)?;
            store.read(&id, 0, usize::try_from(size).unwrap())
        });
        read.await.unwrap()
    }

    /// How often the organization was brought a picture, was told that there is to be none, and
    /// was told of other words.
    fn changes(&self) -> [usize; 3] {
        [
            ("PUT", "/v1/me/avatar"),
            ("DELETE", "/v1/me/avatar"),
            ("PATCH", "/v1/me"),
        ]
        .map(|(method, path)| self.org.asked(method, path))
    }
}

#[tokio::test]
async fn the_owner_is_seen_with_another_picture_at_once_and_with_nothing_else_of_the_photo() {
    let scene = Scene::new("picture-owner").await;
    assert_eq!(scene.has_one().await, false);
    let taken = photo(600, 400, 6);
    let changed = done(scene.sets("", with(&taken)).await);
    assert_eq!(
        (&changed["changed"], &changed["profile"]["has_avatar"]),
        (&json!(true), &json!(true)),
        "{changed}"
    );
    assert_eq!(scene.has_one().await, true);
    let square = image::load_from_memory(&scene.picture().unwrap()).unwrap();
    assert_eq!((square.width(), square.height()), (400, 400));
    assert!(!scene.org.knows(TAKEN_AT));
    // Where the organization has it is nothing that anybody opens from here.
    assert!(!changed.to_string().contains("/v1/"), "{changed}");
    // It is the same one already.
    let again = done(scene.sets("", with(&taken)).await);
    assert_eq!(again["changed"], false, "{again}");

    // What they say of themselves goes with another one in one request.
    let mut both = with(&photo(300, 300, 1));
    both["bio"] = json!("Release planning");
    let before = scene.picture();
    let changed = done(scene.sets("", both).await);
    assert_eq!(changed["profile"]["bio"], "Release planning", "{changed}");
    assert_eq!(scene.alice().1, "Release planning");
    assert_ne!(scene.picture(), before);

    let none = json!({ "remove_avatar": true });
    let changed = done(scene.sets("", none.clone()).await);
    assert_eq!(
        (&changed["changed"], &changed["profile"]["has_avatar"]),
        (&json!(true), &json!(false)),
        "{changed}"
    );
    assert_eq!(
        (scene.picture(), scene.alice().1.as_str()),
        (None, "Release planning")
    );
    // Nobody is told twice.
    assert_eq!(done(scene.sets("", none).await)["changed"], false);
    assert_eq!(scene.changes(), [3, 1, 1]);
}

#[tokio::test]
async fn what_can_be_no_picture_is_refused_before_anybody_is_asked() {
    let scene = Scene::new("picture-refused").await;
    let mut both = with(&photo(60, 40, 1));
    both["remove_avatar"] = json!(true);
    let mut beside = with(b"notes about bob");
    beside["bio"] = json!("Release planning");
    for by in ["", HERS] {
        for (asked, refusal) in [
            (with(b"notes about bob"), (415, "unsupported_image")),
            // The words that go with it do not go alone.
            (beside.clone(), (415, "unsupported_image")),
            (json!({ "avatar_base64": "?" }), (400, "invalid_request")),
            (json!({ "avatar_base64": 7 }), (400, "invalid_request")),
            (json!({ "remove_avatar": "yes" }), (400, "invalid_request")),
            (both.clone(), (400, "invalid_request")),
            (json!({ "remove_avatar": false }), (400, "empty_update")),
        ] {
            let answer = scene.sets(by, asked).await;
            assert_eq!(refused(&answer), refusal, "{by}: {}", answer.1);
        }
    }
    assert_eq!(scene.changes(), [0; 3]);
    assert!(scene.cards(HERS).is_empty() && scene.picture().is_none());
}

#[tokio::test]
async fn an_agent_shows_its_owner_the_picture_and_that_one_alone_is_brought_there() {
    let scene = Scene::new("picture-asked").await;
    let taken = photo(600, 400, 6);
    let asked = done(scene.sets(HERS, with(&taken)).await);
    assert_eq!(asked["changed"], false, "{asked}");
    let id = asked["picture"]["asset_id"].as_str().unwrap().to_owned();
    // Not every app draws it on the card. The agent is told to show it, and with what.
    let shows = asked["picture"]["markdown"].as_str().unwrap();
    assert!(
        shows.contains(&format!("clarp-media://asset/{id}")),
        "{shows}"
    );
    assert!(asked["note"].as_str().unwrap().contains("markdown"));
    let cards = scene.cards(HERS);
    assert_eq!(cards.len(), 1);
    let decision = &cards[0]["decision"];
    assert_eq!(
        (&decision["cards"][0]["type"], &decision["cards"][0]["url"]),
        (&json!("photo"), &json!(format!("/media/{id}"))),
        "{decision}"
    );
    let beside = decision["context"].as_str().unwrap();
    for part in ["picture there now: none", "Everybody in the organization"] {
        assert!(beside.contains(part), "{part}: {beside}");
    }
    let shown = scene.file(&id).await;
    let square = image::load_from_memory(&shown).unwrap();
    assert_eq!((square.width(), square.height()), (400, 400));
    // Asked for again it is the same question, about the same file.
    let again = done(scene.sets(HERS, with(&taken)).await);
    assert_eq!(
        (&again["asked"], &again["picture"], scene.cards(HERS).len()),
        (&asked["asked"], &asked["picture"], 1)
    );
    scene.answers(&cards[0], "rejected").await;
    settled().await;
    assert_eq!(scene.changes(), [0; 3]);

    let mut both = with(&taken);
    both["bio"] = json!("Release planning");
    done(scene.sets(HERS, both).await);
    scene.answers(&scene.cards(HERS)[0], "accepted").await;
    until("the picture", async || scene.picture().is_some()).await;
    assert_eq!(scene.picture().unwrap(), shown);
    assert_eq!(scene.alice().1, "Release planning");
    assert!(!scene.org.knows(TAKEN_AT));

    // It asks for there to be none, too.
    let none = json!({ "remove_avatar": true });
    let asked = done(scene.sets(HERS, none).await);
    assert_eq!(asked["picture"], Value::Null, "{asked}");
    let card = scene.cards(HERS).remove(0);
    let beside = card["decision"]["context"].as_str().unwrap();
    assert!(beside.contains("after a yes: none"), "{beside}");
    scene.answers(&card, "accepted").await;
    until("no picture", async || scene.picture().is_none()).await;
}

/// A yes is one to the picture on the card, on top of the profile as it was then.
#[tokio::test]
async fn a_yes_brings_what_the_card_shows_or_nothing() {
    let scene = Scene::new("picture-gone").await;
    let asks = async |photo: &[u8]| {
        let asked = done(scene.sets(HERS, with(photo)).await);
        asked["picture"]["asset_id"].as_str().unwrap().to_owned()
    };
    let says_yes = async || scene.answers(&scene.cards(HERS)[0], "accepted").await;
    let hears = async |code: &str| {
        until(code, async || scene.told(HERS).await.contains(code)).await;
    };
    // Its owner took it out of the gallery. The card shows it still.
    let id = asks(&photo(60, 40, 1)).await;
    let file = format!("/media/{id}");
    done(scene.host.asks(Method::DELETE, &file, Value::Null).await);
    says_yes().await;
    until("the picture", async || scene.picture().is_some()).await;
    let brought = scene.picture();
    assert_eq!(brought.as_ref(), Some(&scene.file(&id).await));

    // The disk has lost it. The same photo is another file then.
    let id = asks(&photo(80, 40, 1)).await;
    let app = &scene.host.app;
    let kept = id.clone();
    let kept = app.gallery.ask(move |store| store.content(&kept)).await;
    let (kept, _) = kept.unwrap();
    app.blobs.remove(&kept.asset.blob()).unwrap();
    says_yes().await;
    hears("file_gone").await;
    assert_ne!(asks(&photo(80, 40, 1)).await, id);

    // The owner has written something of themselves since they were asked.
    scene.org.says_of_themselves("usr-alice", "On leave.");
    says_yes().await;
    hears("stale_revision").await;
    assert_eq!((scene.picture(), scene.changes()), (brought, [1, 0, 0]));
}

#[tokio::test]
async fn where_the_words_alone_went_through_that_is_what_is_said() {
    let scene = Scene::new("picture-half").await;
    let both = |bio: &str| {
        let mut both = with(&photo(60, 40, 1));
        both["bio"] = json!(bio);
        both
    };
    scene.org.loses("PUT /v1/me/avatar");
    let (status, said) = scene.sets("", both("Release planning")).await;
    assert_eq!((status, &said["changed"]), (502, &json!(true)), "{said}");
    assert!(said["message"].as_str().unwrap().contains("picture"));
    assert_eq!(scene.alice().1, "Release planning");

    done(scene.sets("", json!({ "remove_avatar": true })).await);
    done(scene.sets(HERS, both("On leave.")).await);
    scene.org.loses("PUT /v1/me/avatar");
    scene.answers(&scene.cards(HERS)[0], "accepted").await;
    until("the agent to be told", async || {
        scene.told(HERS).await.contains("Not all of it was done")
    })
    .await;
    let (line, _) = scene.host.lines(HERS).await.pop().unwrap();
    assert!(line.ends_with("but not all of it was done."), "{line}");
    assert_eq!(scene.alice().1, "On leave.");
}
