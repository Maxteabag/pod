//! What others made of an artifact that cannot be saved here when its being shared ends. Its owner
//! hears what is in the way, can do without it, and has everything else.

use std::collections::{BTreeMap, HashSet};

use super::*;
use crate::org::artifacts::incoming;
use crate::org::testing::Broken;

const LOST: &str = "did not come whole";
const NO_ROOM: &str = "could not be kept";
/// To do without what is missing.
const WITHOUT: [&str; 2] = ["unshare", "--without-missing"];

impl Scene {
    /// One of this agent's that bob put two pictures into, of which the first does not come.
    /// Answers what the artifact is called here and there, and that picture.
    pub(super) async fn with_a_lost_picture(&self, session: &str) -> (String, String, String) {
        let id = self.writes(session, "One.").await;
        let there = self.shares(&id).await;
        let brings = |tag: &[u8]| self.org.brings("usr-bob", "image/png", &png(tag));
        let (lost, other) = (brings(b"lost"), brings(b"other"));
        let text = format!("![a](/v1/media/{lost}) ![b](/v1/media/{other})");
        self.org.revise("usr-bob", &there, &text);
        self.org.breaks(&lost, Some(Broken::Other));
        (id, there, lost)
    }

    /// No file of the organization's can be written here until what is answered is removed.
    fn has_no_room(&self) -> std::path::PathBuf {
        let files = self.host.app.org.folder("org-alpha").unwrap().join("media");
        let _ = std::fs::remove_dir_all(&files);
        std::fs::write(&files, b"in the way").unwrap();
        files
    }

    /// Whether it is there still, and for its owner alone.
    pub(super) fn is_read_by_nobody(&self, there: &str) -> bool {
        self.org.artifact(there).is_some() && self.org.shared(there)["scope"] == "private"
    }

    /// `pod-admin org artifact` with these words about one of them, by this agent or by the owner
    /// (`""`), and the note that came with the answer.
    pub(super) async fn told(&self, by: &str, words: &[&str], id: &str) -> (Printed, String) {
        let words = [&words[..1], &[id], &words[1..]].concat();
        let said = self.artifact(by, &words).await;
        let note = said.out["note"].as_str().unwrap_or_default().to_owned();
        (said, note)
    }

    /// What stands in each version of one that others had a part in, from the last one back.
    async fn by_others(&self, id: &str) -> Vec<Value> {
        let mut said = Vec::new();
        for row in self.history(id).await {
            if row["others"] == true {
                let path = format!("/artifacts/{id}/revisions?revision={}", row["revision"]);
                let read = done(self.host.asks(Method::GET, &path, Value::Null).await);
                said.push(read["revision"]["payload"]["content"].clone());
            }
        }
        said
    }

    /// How each address that stands in its text is answered.
    pub(super) async fn opened_from(&self, id: &str) -> Vec<u16> {
        let text = self.text_of(id).await;
        let mut answered = Vec::new();
        for from in text.split("](").skip(1) {
            let url = from.split(')').next().unwrap();
            answered.push(self.host.asks(Method::GET, url, Value::Null).await.0);
        }
        answered
    }

    /// Waits until the owner was told in this agent's chat what of one is not here. Answers what
    /// they read, and what the agent does.
    async fn is_told_what_is_missing(&self, session: &str) -> [String; 2] {
        let card = || async {
            let told = self.told_of(session).await;
            let of_it = |card: &Value| card["reference_id"].as_str().unwrap().ends_with(":missing");
            told.into_iter().find(of_it)
        };
        until("the word of what is missing", async || {
            card().await.is_some()
        })
        .await;
        let card = card().await.unwrap();
        let id = card["artifact_id"].as_str().unwrap();
        let read = self.read_by(session, id).await;
        [card["payload"].to_string(), read["payload"].to_string()]
    }
}

/// Whichever way they ask, they read what is in the way and how they do without it.
#[tokio::test]
async fn its_owner_does_without_what_never_comes() {
    let scene = Scene::new("unsaved-without").await;
    let (id, there, _) = scene.with_a_lost_picture(OWN).await;
    let way_out = format!("pod-admin org artifact unshare {id} --without-missing");
    for words in [&["unshare"][..], &["sync"], &["sync", "--stop"]] {
        let (said, note) = scene.told("", words, &id).await;
        assert!(
            said.exit == 0
                && said.out["org_sync"].is_null()
                && note.contains(LOST)
                && note.contains(&way_out),
            "{words:?}: {said:?}"
        );
        assert!(scene.is_read_by_nobody(&there));
        // What can be had is here already.
        assert_eq!(scene.opened_from(&id).await[1], 200);
    }
    // An app shows no such note. They find it in the chat, by its name, and the agent there has the
    // command.
    let (told, words) = scene.is_told(OWN).await;
    assert!(
        words.contains(LOST)
            && words.starts_with("“The plan” is not removed from Organization alpha yet")
            && !words.contains("org-alpha")
            && !words.contains("pod-admin"),
        "{words}"
    );
    let read = scene.read_by(OWN, &told).await.to_string();
    assert!(read.contains(&way_out) && !read.contains(LOST), "{read}");
    // There is nothing to be sent or chosen any more, and a late choice gives nothing up.
    for words in [
        &["sync", "--theirs"][..],
        &["sync", "--over"],
        &["sync", "--auto", "on"],
    ] {
        let (said, _) = scene.told("", words, &id).await;
        assert!(
            said.exit == 1
                && said.err.contains("not_shared")
                && said.err.contains("Nobody else can read"),
            "{said:?}"
        );
        assert!(scene.is_read_by_nobody(&there), "{words:?}");
    }

    let (said, note) = scene.told("", &WITHOUT, &id).await;
    assert!(
        said.exit == 0
            && said.out["org_sync"].is_null()
            && note.contains("one file could not be saved here"),
        "{said:?}"
    );
    assert!(scene.org.artifact(&there).is_none() && !scene.keeps_a_file());
    assert_eq!(scene.opened_from(&id).await, [404, 200]);
    let [words, _] = scene.is_told_what_is_missing(OWN).await;
    assert!(words.contains("one file could not be saved"), "{words}");
    // It is an artifact like any other again, once it does not show that file any more.
    scene.rewrites(&id, "Two.").await;
    let anew = scene.shares(&id).await;
    assert_ne!(anew, there);
}

/// What they do without is gone for good, so a moment's trouble is not enough for that.
#[tokio::test]
async fn what_fails_once_is_not_done_without() {
    let scene = Scene::new("unsaved-twice").await;
    let (id, there, lost) = scene.with_a_lost_picture(OWN).await;
    scene.told("", &["unshare"], &id).await;
    scene.org.breaks(&lost, None);
    scene.org.loses(&format!("GET /v1/media/{lost}"));
    let (said, note) = scene.told("", &WITHOUT, &id).await;
    assert!(
        said.exit == 0 && !note.contains("could not be saved"),
        "{said:?}"
    );
    assert!(scene.org.artifact(&there).is_none());
    assert_eq!(scene.opened_from(&id).await, [200, 200]);
}

/// This computer has no room for them now. That says nothing of whether they can be had: nothing is
/// given up for it, whatever its owner says, nobody offers that, and all of it is here once there is
/// room.
#[tokio::test]
async fn what_there_is_no_room_for_is_not_done_without() {
    let scene = Scene::new("unsaved-room").await;
    let id = scene.writes(OWN, "One.").await;
    let there = scene.shares(&id).await;
    let brings = |tag: &str| {
        scene
            .org
            .brings("usr-bob", "image/png", &png(tag.as_bytes()))
    };
    let all = ["one", "two", "three"].map(|tag| format!("![a](/v1/media/{})", brings(tag)));
    scene.org.revise("usr-bob", &there, &all.join(" "));
    let in_the_way = scene.has_no_room();
    for words in [&["unshare"][..], &["sync"], &WITHOUT] {
        let (said, note) = scene.told("", words, &id).await;
        assert!(
            said.exit == 0 && note.contains(NO_ROOM) && !note.contains(WITHOUT[1]),
            "{words:?}: {said:?}"
        );
        assert!(scene.is_read_by_nobody(&there), "{words:?}");
    }
    let (told, words) = scene.is_told(OWN).await;
    assert!(
        words.contains(NO_ROOM) && !words.contains("without what"),
        "{words}"
    );
    let read = scene.read_by(OWN, &told).await.to_string();
    assert!(!read.contains(WITHOUT[1]), "{read}");
    // Nor is it shared anew over what still lies there.
    let anew = scene
        .artifact("", &["share", &id, "--org", "org-alpha"])
        .await;
    assert!(
        anew.exit == 1 && anew.err.contains(NO_ROOM) && !anew.err.contains(WITHOUT[1]),
        "{anew:?}"
    );

    std::fs::remove_file(&in_the_way).unwrap();
    scene.heard(&id);
    scene.is_over(&id).await;
    assert!(scene.org.artifact(&there).is_none());
    assert_eq!(scene.opened_from(&id).await, [200, 200, 200]);
}

/// They heard that there was no room, and then there is. What they can do without is another thing.
#[tokio::test]
async fn what_is_lost_is_told_also_after_a_lack_of_room() {
    let scene = Scene::new("unsaved-both").await;
    let (id, there, _) = scene.with_a_lost_picture(OWN).await;
    let in_the_way = scene.has_no_room();
    scene.told("", &["unshare"], &id).await;
    let (_, words) = scene.is_told(OWN).await;
    assert!(words.contains(NO_ROOM), "{words}");
    std::fs::remove_file(&in_the_way).unwrap();
    scene.heard(&id);
    let both = async || scene.told_of(OWN).await.len() == 2;
    until("the other word", both).await;
    settled().await;
    let all = scene.told_of(OWN).await;
    let words = all.iter().map(|card| card["payload"]["content"].as_str());
    let lost = words.filter(|words| {
        words.is_some_and(|words| words.contains(LOST) && words.contains("without what cannot"))
    });
    assert_eq!((all.len(), lost.count()), (2, 1), "{all:?}");
    assert!(scene.is_read_by_nobody(&there));
}

/// An agent may have it tried again. To do without something is its owner's to say.
#[tokio::test]
async fn an_agent_asks_its_owner_to_do_without_it() {
    let scene = Scene::new("unsaved-asked").await;
    let (id, there, _) = scene.with_a_lost_picture(HERS).await;
    scene.told("", &["unshare"], &id).await;
    let (tried, note) = scene.told(HERS, &["sync"], &id).await;
    assert!(tried.exit == 0 && note.contains(LOST), "{tried:?}");
    assert!(scene.cards(HERS).is_empty());
    let asks = async || {
        let (asked, _) = scene.told(HERS, &WITHOUT, &id).await;
        assert!(
            asked.exit == 0 && asked.out["asked"].is_object(),
            "{asked:?}"
        );
        scene.cards(HERS).pop().unwrap()
    };
    let card = asks().await;
    let said = &card["decision"]["said"];
    assert_eq!(
        (&said["key"], &card["title"], &said["title"]["nb"]),
        (
            &json!("org.ask.do_without"),
            &json!("Do without what is missing of “The plan”?"),
            &json!("Klare deg uten det som mangler av «The plan»?")
        )
    );
    assert!(
        !card["decision"].to_string().contains("org-alpha"),
        "{card}"
    );
    for by in [HERS, OWN] {
        assert_eq!(scene.answers(by, &card, "accepted").await, 403, "{by}");
    }
    assert!(scene.is_read_by_nobody(&there));
    // It was opened again from another device meanwhile. They were asked about no such one.
    scene.org.shares("usr-alice", &there, "org", &[]);
    scene.heard(&id);
    scene.stands(&id, "live", 2).await;
    assert_eq!(scene.answers("", &card, "accepted").await, 200);
    settled().await;
    assert_eq!(scene.org.shared(&there)["scope"], "org");
    scene.stands(&id, "live", 2).await;

    scene.told("", &["unshare"], &id).await;
    let card = asks().await;
    assert_eq!(scene.answers("", &card, "accepted").await, 200);
    scene.is_over(&id).await;
    assert!(scene.org.artifact(&there).is_none());
    // Nobody reads an answer to a yes. What is missing is the owner's to read.
    let [words, read] = scene.is_told_what_is_missing(HERS).await;
    assert!(words.contains("one file could not be saved"), "{words}");
    assert!(
        read.contains("could not be saved") && !read.contains("one file"),
        "{read}"
    );
}

/// Said of one that others still read. From its owner it is all of the end at once. From an agent it
/// is a card about the end alone: nothing is known to be missing yet.
#[tokio::test]
async fn its_owner_may_do_without_from_the_start() {
    let scene = Scene::new("unsaved-at-once").await;
    let (id, there, _) = scene.with_a_lost_picture(HERS).await;
    let (asked, _) = scene.told(HERS, &WITHOUT, &id).await;
    assert!(
        asked.exit == 0 && asked.out["asked"].is_object(),
        "{asked:?}"
    );
    let card = scene.cards(HERS).pop().unwrap();
    assert_eq!(card["decision"]["said"]["key"], "org.ask.end_sharing");
    assert_eq!(scene.org.shared(&there)["scope"], "org");

    // It goes with an end, and is none by itself.
    let path = format!("/artifacts/{id}/org-sync");
    let alone = json!({ "without_missing": true });
    let (status, said) = scene.host.asks(Method::POST, &path, alone).await;
    assert_eq!(
        (status, &said["error"]),
        (400, &json!("invalid_request")),
        "{said}"
    );
    assert_eq!(scene.org.shared(&there)["scope"], "org");

    let (said, note) = scene.told("", &WITHOUT, &id).await;
    assert!(
        said.exit == 0
            && said.out["org_sync"].is_null()
            && note.contains("one file could not be saved here"),
        "{said:?}"
    );
    assert!(scene.org.artifact(&there).is_none());
    assert_eq!(scene.opened_from(&id).await, [404, 200]);
}

/// The owner said yes on a card, and reads no answer to that. So they are told what is left, once,
/// and it is done by itself as soon as it can be.
#[tokio::test]
async fn after_a_yes_its_owner_hears_what_is_left() {
    let scene = Scene::new("unsaved-yes").await;
    let (id, there, lost) = scene.with_a_lost_picture(HERS).await;
    scene.told(HERS, &["unshare"], &id).await;
    let card = scene.cards(HERS).pop().unwrap();
    assert_eq!(scene.answers("", &card, "accepted").await, 200);
    let (told, words) = scene.is_told(HERS).await;
    assert!(
        words.contains("still to be saved here") && words.contains(LOST),
        "{words}"
    );
    let read = scene.read_by(HERS, &told).await.to_string();
    assert!(read.contains(&id) && !read.contains(LOST), "{read}");
    assert!(scene.is_read_by_nobody(&there));

    let tried = || scene.org.asked("GET", &format!("/v1/media/{lost}"));
    let before = tried();
    until("another try", async || tried() > before).await;
    scene.is_told(HERS).await;
    scene.org.breaks(&lost, None);
    scene.heard(&id);
    scene.is_over(&id).await;
    assert!(scene.org.artifact(&there).is_none());
    assert_eq!(scene.opened_from(&id).await, [200, 200]);
    // Nothing is missing, so there is nothing more to tell.
    settled().await;
    scene.is_told(HERS).await;
}

/// Its server was away when it was ended, so that they read only that it will be. Once it is, they
/// hear what of it does not come. That the server is away is no news by itself.
#[tokio::test]
async fn an_end_that_waited_tells_what_does_not_come() {
    let scene = Scene::new("unsaved-later").await;
    let (id, there, _) = scene.with_a_lost_picture(OWN).await;
    scene.org.away(true);
    let (ended, _) = scene.told("", &["unshare"], &id).await;
    assert_eq!(ended.out["org_sync"]["state"], "stopping", "{ended:?}");
    scene.heard(&id);
    settled().await;
    assert!(scene.told_of(OWN).await.is_empty());
    scene.org.away(false);
    let (_, words) = scene.is_told(OWN).await;
    assert!(words.contains(LOST), "{words}");
    assert!(scene.is_read_by_nobody(&there) && scene.sync_of(&id).await.is_null());
}

/// Its owner opened it again from another device. It says so here, whatever does not come.
#[tokio::test]
async fn one_that_was_opened_again_is_said_to_be_shared() {
    let scene = Scene::new("unsaved-again").await;
    let (id, there, lost) = scene.with_a_lost_picture(OWN).await;
    scene.told("", &["unshare"], &id).await;
    scene.org.shares("usr-alice", &there, "org", &[]);
    scene.heard(&id);
    scene.stands(&id, "live", 2).await;
    // Nothing of it was changed here, so nothing goes there. What is written from now on does.
    settled().await;
    assert_eq!(scene.org.artifact(&there).unwrap()["revision"], 2);
    let text = scene.text_of(&id).await;
    scene.rewrites(&id, &format!("{text} Three.")).await;
    let now = scene.there(&there, 3).await;
    let content = now["content"].as_str().unwrap();
    assert!(
        content.starts_with(&format!("![a](/v1/media/{lost})")) && content.ends_with(" Three."),
        "{content}"
    );
    assert!(scene.org.files().len() == 2, "no picture went there twice");
}

/// A whole version of his lies in a file that does not come. It holds back no other.
#[tokio::test]
async fn a_version_that_does_not_come_holds_back_no_other() {
    let scene = Scene::new("unsaved-version").await;
    let id = scene.writes(OWN, "One.").await;
    let there = scene.shares(&id).await;
    let file = scene
        .org
        .brings("usr-bob", "text/markdown", b"Two, by bob.");
    let in_a_file = json!({ "content": "", "media_id": file, "content_type": "text/markdown" });
    scene.org.changes("usr-bob", &there, in_a_file);
    scene.org.breaks(&file, Some(Broken::CutOff));
    let in_words = json!({ "content": "Three, by bob.", "media_id": null });
    scene.org.changes("usr-bob", &there, in_words);

    let (ended, note) = scene.told("", &["unshare"], &id).await;
    assert!(ended.exit == 0 && note.contains(LOST), "{ended:?}");
    assert!(scene.is_read_by_nobody(&there));
    let (ended, note) = scene.told("", &WITHOUT, &id).await;
    assert!(
        note.contains("one version could not be saved here") && !note.contains("a chat"),
        "{ended:?}"
    );
    assert!(scene.org.artifact(&there).is_none());
    assert_eq!(scene.text_of(&id).await, "One.");
    assert_eq!(scene.by_others(&id).await, ["Three, by bob."]);
}

/// What others made is known only to its server, where an older Host wrote over it. One that the
/// server does not tell of holds the end back, until its owner does without it.
#[tokio::test]
async fn a_version_that_its_server_does_not_tell_of_is_not_passed_over() {
    let scene = Scene::new("unsaved-untold").await;
    let written_over = async || {
        let it = scene.shared_before("Three.", "One.").await;
        scene.org.revise("usr-bob", &it.1, "Two, by bob.");
        scene.org.revise("usr-alice", &it.1, "Three.");
        let last = json!({ "last_pushed_revision": 3 });
        scene.finds_it_shared(&it, last).await;
        scene.stands(&it.0, "live", 3).await;
        it
    };
    let (id, there) = written_over().await;
    let (other, other_there) = written_over().await;
    scene.org.tells_versions_from(2);
    for (id, there) in [(&id, &there), (&other, &other_there)] {
        let (ended, note) = scene.told("", &["unshare"], id).await;
        assert!(
            ended.exit == 0 && note.contains("cannot be read"),
            "{ended:?}"
        );
        assert!(scene.is_read_by_nobody(there));
    }
    // What it does tell of is here all the same.
    let (ended, note) = scene.told("", &WITHOUT, &other).await;
    assert!(
        note.contains("one version could not be saved here"),
        "{ended:?}"
    );
    assert!(scene.org.artifact(&other_there).is_none());
    assert_eq!(scene.by_others(&other).await, ["Two, by bob."]);
    assert_eq!(scene.text_of(&other).await, "Three.");

    scene.org.tells_versions_from(0);
    scene.heard(&id);
    scene.is_over(&id).await;
    assert!(scene.org.artifact(&there).is_none());
    assert_eq!(scene.by_others(&id).await, ["Two, by bob.", "One."]);
    assert_eq!(scene.text_of(&id).await, "Three.");
}

#[test]
fn how_many_versions_are_not_told_of_is_known_whatever_number_the_last_one_has() {
    let known = HashSet::from([1, 2, 9]);
    let listed = BTreeMap::from([(2, Value::Null), (4, Value::Null)]);
    let untold = |latest| incoming::untold(latest, &known, &listed);
    assert_eq!([0, 1, 4, 9].map(untold), [0, 0, 1, 5]);
    assert_eq!(untold(u64::MAX), usize::MAX - 4);
}

/// This computer belongs to the organization no more: what lies there stays there, and its owner
/// reads that.
#[tokio::test]
async fn what_is_left_stays_there_where_the_organization_is_left() {
    let scene = Scene::new("unsaved-left").await;
    let (id, there, _) = scene.with_a_lost_picture(OWN).await;
    scene.told("", &["unshare"], &id).await;
    let left = scene
        .host
        .asks(Method::DELETE, "/orgs/org-alpha", Value::Null);
    done(left.await);
    let way_out = format!("pod-admin org artifact unshare {id} --without-missing");
    let (said, note) = scene.told("", &["sync"], &id).await;
    assert!(
        said.out["org_sync"].is_null() && note.contains(&way_out),
        "{said:?}"
    );
    let (said, note) = scene.told("", &WITHOUT, &id).await;
    assert!(
        said.exit == 0
            && note.contains("one file could not be saved here")
            && note.contains("A copy of it stays there, for you alone"),
        "{said:?}"
    );
    scene.is_over(&id).await;
    assert!(scene.is_read_by_nobody(&there));
}
