//! A podcast of Alice's agent that the organization has too: every file of it plays on Bob's
//! computer, its next version is the same podcast, and the one before can be had back with all
//! that belonged to it.

use super::super::artifact_versions::{png, wav};
use super::artifacts::{org, text};
use super::*;

const SOUND: &str = "audio/x-wav";

/// What one version of it is made of.
pub(super) struct Edition {
    nth: u8,
    whole: Vec<u8>,
    cover: Vec<u8>,
    /// The recording and the picture of each part.
    parts: Vec<(Vec<u8>, Vec<u8>)>,
}

impl Edition {
    pub(super) fn new(nth: u8) -> Self {
        let picture = |of: &str| png(&format!("{of} of edition {nth}"));
        let part = |at: u8| (wav(1, nth * 10 + at), picture(&format!("part {at}")));
        Self {
            nth,
            whole: wav(3, nth * 10),
            cover: picture("cover"),
            parts: (1..=3).map(part).collect(),
        }
    }

    pub(super) fn label(&self) -> String {
        format!("v{}", self.nth)
    }

    pub(super) fn act(&self) -> String {
        format!("Act {}", self.nth)
    }

    /// Every file it plays or shows.
    pub(super) fn files(&self) -> Vec<Vec<u8>> {
        let parts = self
            .parts
            .iter()
            .flat_map(|(sound, picture)| [sound, picture]);
        sorted(
            [&self.whole, &self.cover]
                .into_iter()
                .chain(parts)
                .cloned()
                .collect(),
        )
    }

    /// Its parts under a heading, as Alice's agent writes them down, with their files published.
    fn chapters(&self, alice: &Computer) -> Value {
        let stored = |name: String, mime: &str, bytes: &[u8]| {
            alice.stores("agent-alice", &name, mime, bytes)["url"].clone()
        };
        let part = |(at, (sound, picture)): (usize, &(Vec<u8>, Vec<u8>))| {
            json!({
                "title": format!("Part {at}"), "start_ms": 0, "duration_ms": 1_000,
                "url": stored(format!("part-{at}.wav"), SOUND, sound),
                "thumbnail_url": stored(format!("part-{at}.png"), "image/png", picture),
            })
        };
        let parts: Vec<Value> = self.parts.iter().enumerate().map(part).collect();
        json!([{ "title": self.act(), "children": parts }])
    }

    /// Alice's agent publishes it, as something new.
    pub(super) fn is_published(&self, alice: &Computer, transcript: &str) -> String {
        let whole = alice.stores("agent-alice", "talk.wav", SOUND, &self.whole);
        let cover = alice.stores("agent-alice", "cover.png", "image/png", &self.cover);
        let payload = json!({
            "url": whole["url"], "mime_type": SOUND, "file_name": "talk.wav",
            "thumbnail_url": cover["url"], "chapters": self.chapters(alice),
            "transcript": transcript,
        });
        let (payload, label) = (payload.to_string(), self.label());
        let what = [
            "agent-alice",
            "audio",
            "The talk",
            "In three parts",
            &payload,
        ];
        let create = [
            &["pod-agent-artifacts", "create"],
            &what[..],
            &["--version-label", &label],
        ];
        text(&alice.run("agent-alice", &create.concat()).done()["artifact_id"])
    }

    /// Alice's agent publishes it as the next version of what has this id.
    pub(super) fn is_published_as(&self, alice: &Computer, id: &str) -> Value {
        let folder = alice.place.root.join("work");
        let file = |name: &str, bytes: &[u8]| {
            let path = folder.join(name);
            std::fs::write(&path, bytes).unwrap();
            path.to_str().unwrap().to_owned()
        };
        let whole = file("again.wav", &self.whole);
        let cover = file("again.png", &self.cover);
        let chapters = file("chapters.json", self.chapters(alice).to_string().as_bytes());
        let publish = [
            "pod-agent-artifacts",
            "publish-version",
            id,
            "--file",
            &whole,
            "--cover",
            &cover,
            "--chapters",
            &chapters,
            "--version-label",
            &self.label(),
        ];
        alice.run("agent-alice", &publish).done()
    }
}

/// Files in an order that does not depend on where each one was found.
fn sorted(mut files: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
    files.sort();
    files
}

impl Computer {
    /// Every file a payload names by an address of this computer's Host, as an app fetches it: a
    /// piece, as a player asks for it, and all of it.
    pub(super) fn opens(&self, payload: &Value) -> Vec<Vec<u8>> {
        let mut found = Vec::new();
        self.opens_into(payload, &mut found);
        sorted(found)
    }

    fn opens_into(&self, value: &Value, found: &mut Vec<Vec<u8>>) {
        match value {
            Value::String(path) if ["/media/", "/orgs/"].iter().any(|at| path.starts_with(at)) => {
                let gets =
                    |asked: &[(&str, &str)]| fetch(self.host(), OWNER, "GET", path, asked, b"");
                let (piece, whole) = (gets(&[("Range", "bytes=1-4")]), gets(&[]));
                assert_eq!(
                    (piece.status, whole.status),
                    (206, 200),
                    "{path}: {}",
                    whole.text()
                );
                assert_eq!(piece.body, whole.body[1..=4], "{path}");
                found.push(whole.body);
            }
            Value::Array(items) => items.iter().for_each(|item| self.opens_into(item, found)),
            Value::Object(fields) => fields
                .values()
                .for_each(|item| self.opens_into(item, found)),
            _ => {}
        }
    }

    /// One of the organization's as this person's app shows it, as it is or as it was.
    fn sees(&self, there: &str, which: &str) -> Value {
        self.host()
            .get(&format!("/orgs/{ALPHA}/artifacts/{there}{which}"))
    }

    /// What this agent is told is new in it.
    fn pulls(&self, session: &str, there: &str) -> Value {
        let pull = ["pod-admin", "org", "pull", "--artifact", there];
        self.run(session, &pull).done()["changed"][0].clone()
    }
}

impl Together {
    /// The revision the organization is at is this edition. Both computers show it whole.
    fn both_play(&self, (id, there): (&str, &str), revision: u64, edition: &Edition) {
        let copy = self.there(there, revision);
        assert_eq!(copy["version_label"], edition.label());
        self.alice.stands(id, "live", revision);
        let shown = [
            (&self.alice, self.alice.shown(id)),
            (&self.bob, self.bob.sees(there, "")),
        ];
        for (computer, shown) in shown {
            assert_eq!(
                (&shown["title"], &shown["version_label"]),
                (&json!("The talk"), &json!(edition.label()))
            );
            let payload = &shown["payload"];
            assert_eq!(
                payload["chapters"].as_array().unwrap().len(),
                3,
                "{payload}"
            );
            assert_eq!(
                payload["chapter_sections"][0]["title"],
                edition.act(),
                "{payload}"
            );
            assert!(
                computer.opens(payload) == edition.files(),
                "revision {revision}: {payload}"
            );
        }
    }
}

#[test]
fn a_new_version_of_a_podcast_is_the_same_podcast_and_the_one_before_comes_back_whole() {
    let mut both = Together::new("podcast");
    let (first, second) = (Edition::new(1), Edition::new(2));
    let id = first.is_published(&both.alice, "We meet on Friday.");
    let there = both.alice.shares("agent-alice", &id);
    let talk = (id.as_str(), there.as_str());
    both.both_play(talk, 1, &first);
    assert_eq!(
        both.bob.sees(&there, "")["payload"]["transcript"],
        "We meet on Friday."
    );
    let new = both.bob.pulls("agent-bob", &there);
    assert_eq!(
        (&new["change"], &new["revision"]),
        (&json!("new"), &json!(1)),
        "{new}"
    );

    // The next one, with the command an agent has for that. On both computers it is what it was
    // called before, and nobody sends a link again.
    let done = second.is_published_as(&both.alice, &id);
    assert_eq!(
        (&done["changed"], &done["transcript_dropped"]),
        (&json!(true), &json!(true)),
        "{done}"
    );
    both.both_play(talk, 2, &second);
    assert_eq!(both.bob.sees(&there, "")["payload"].get("transcript"), None);
    let next = both.bob.pulls("agent-bob", &there);
    assert_eq!(
        (&next["before"], &next["revision"]),
        (&json!(1), &json!(2)),
        "{next}"
    );
    assert_eq!(next["local_id"], new["local_id"]);
    assert_eq!(both.alpha.artifacts().len(), 1);

    // An agent has its files where it works.
    let folder = both.bob.place.root.join("work/talk");
    let saves = [
        "download",
        &there,
        "--all",
        "--output",
        folder.to_str().unwrap(),
    ];
    let saved = both.bob.run("agent-bob", &org(&saves)).done();
    let saved = saved["files"].as_array().unwrap().iter();
    let saved = saved.map(|file| std::fs::read(text(&file["path"])).unwrap());
    assert!(sorted(saved.collect()) == second.files());

    // Its maker has the first one back, and then Bob's agent the second.
    let back = ["pod-agent-artifacts", "restore", &id, "--revision", "1"];
    both.alice.run("agent-alice", &back).done();
    both.both_play(talk, 3, &first);
    assert_eq!(
        both.bob.sees(&there, "")["payload"]["transcript"],
        "We meet on Friday."
    );
    both.bob
        .run("agent-bob", &org(&["restore", &there, "--revision", "2"]))
        .done();
    both.both_play(talk, 4, &second);
    let copy = both.there(&there, 4);
    assert_eq!(
        (&copy["restored_from"], &copy["updated_by_agent"]),
        (&json!(2), &json!("agent-bob"))
    );

    // Alice tidies up her gallery, and both Hosts are started again. Every version still has all
    // that belongs to it, for both.
    let gallery = both
        .alice
        .host()
        .get("/media?session=agent-alice&limit=100");
    let pictures = gallery["assets"].as_array().unwrap().iter();
    let pictures: Vec<&Value> = pictures.map(|picture| &picture["asset_id"]).collect();
    assert_eq!(pictures.len(), 8, "{gallery}");
    both.alice
        .host()
        .post("/media/delete", json!({ "asset_ids": pictures }));
    both.alice.restarts();
    both.bob.restarts();
    let rows = both.alice.history(&id);
    let told = both.bob.sees(&there, "/revisions")["revisions"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!((rows.len(), told.len()), (4, 4), "{rows:?}");
    for (hers, his) in rows.iter().zip(&told) {
        let label = &hers["version_label"];
        assert_eq!(
            (label, &hers["org_revision"]),
            (&his["version_label"], &his["revision"])
        );
        let edition = if *label == "v1" { &first } else { &second };
        let of_hers = format!("/artifacts/{id}/revisions?revision={}", hers["revision"]);
        let hers = both.alice.host().get(&of_hers)["revision"]["payload"].clone();
        assert!(both.alice.opens(&hers) == edition.files(), "{hers}");
        let his = both
            .bob
            .sees(&there, &format!("?revision={}", his["revision"]))["payload"]
            .clone();
        assert!(both.bob.opens(&his) == edition.files(), "{his}");
    }

    // No name that only Alice's computer knows was ever told to anybody.
    let sent: Vec<_> = both
        .alpha
        .received()
        .into_iter()
        .map(|one| one.body)
        .collect();
    for name in ["\"/media/", "clarp-media://", "asset_", id.as_str()] {
        assert!(sent.iter().all(|body| !body.contains(name)), "{name}");
    }
    both.nobody_was_woken();
}

#[test]
fn of_two_new_recordings_made_apart_the_later_one_shows_and_both_are_kept() {
    let both = Together::new("podcast-apart");
    let alice = &both.alice;
    let file = alice.stores("agent-alice", "one.wav", SOUND, &wav(1, 1));
    let payload = json!({ "url": file["url"], "mime_type": SOUND, "file_name": "one.wav" });
    let id = alice.makes("agent-alice", "audio", &payload);
    let there = alice.shares("agent-alice", &id);
    // Bob brings one in the organization's app.
    let brings = |sound: &[u8]| {
        let media_id = both.alpha.brings("usr-bob", SOUND, sound);
        let payload = json!({ "url": format!("/v1/media/{media_id}"), "mime_type": SOUND,
                              "file_name": "his.wav", "duration_ms": 3_000 });
        let change = json!({ "media_id": media_id, "content_type": SOUND, "payload": payload });
        both.alpha.changes("usr-bob", &there, change);
    };

    // He does it while Alice's Host cannot reach the organization, and her agent has made one too.
    both.alpha.away(true);
    let hers = alice.place.root.join("work/hers.wav");
    std::fs::write(&hers, wav(2, 2)).unwrap();
    let publish = [
        "pod-agent-artifacts",
        "publish-version",
        &id,
        "--file",
        hers.to_str().unwrap(),
    ];
    alice.run("agent-alice", &publish).done();
    brings(&wav(3, 3));
    both.alpha.away(false);
    both.there(&there, 3);
    alice.stands(&id, "live", 3);
    let plays = |revision: u64, sound: Vec<u8>| {
        let rows = alice.history(&id);
        let row = rows
            .iter()
            .find(|row| row["org_revision"] == revision)
            .unwrap();
        let path = format!("/artifacts/{id}/revisions?revision={}", row["revision"]);
        let payload = &alice.host().get(&path)["revision"]["payload"];
        assert!(
            alice.opens(payload) == [sound.clone()],
            "{revision}: {payload}"
        );
        let payload = &both.bob.sees(&there, &format!("?revision={revision}"))["payload"];
        assert!(both.bob.opens(payload) == [sound], "{revision}: {payload}");
    };
    assert!(alice.opens(&alice.shown(&id)["payload"]) == [wav(2, 2)]);
    for (revision, sound) in [(1, wav(1, 1)), (2, wav(3, 3)), (3, wav(2, 2))] {
        plays(revision, sound);
    }

    // The next one of his is the later one, and plays under the name it has on her computer.
    brings(&wav(4, 4));
    alice.stands(&id, "live", 4);
    assert!(alice.opens(&alice.shown(&id)["payload"]) == [wav(4, 4)]);
    plays(3, wav(2, 2));
    both.nobody_was_woken();
}

#[test]
fn a_file_that_does_not_come_whole_is_not_saved() {
    let both = Together::new("podcast-broken");
    let media_id = both.alpha.brings("usr-alice", SOUND, &wav(1, 1));
    let made = json!({
        "title": "The talk", "artifact_kind": "audio", "scope": "org", "content_type": SOUND,
        "media_id": media_id, "payload": { "url": format!("/v1/media/{media_id}") },
    });
    let there = text(&both.alpha.publishes("usr-alice", made)["id"]);
    let folder = both.bob.place.root.join("work/saved");
    std::fs::create_dir(&folder).unwrap();
    let output = folder.join("talk.wav");
    let saves = org(&["download", &there, "--output", output.to_str().unwrap()]);
    for broken in [Broken::CutOff, Broken::Other, Broken::Endless] {
        both.alpha.breaks(&media_id, Some(broken));
        let came = both.bob.run("agent-bob", &saves);
        assert_ne!(came.exit, 0, "{came:?}");
        assert_eq!(files_under(&folder), 0, "{came:?}");
    }
    both.alpha.breaks(&media_id, None);
    let saved = both.bob.run("agent-bob", &saves).done();
    assert_eq!(
        saved["files"][0]["sha256"],
        clarp_org::sha256_hex(&wav(1, 1)),
        "{saved}"
    );
    assert!(std::fs::read(&output).unwrap() == wav(1, 1));
}
