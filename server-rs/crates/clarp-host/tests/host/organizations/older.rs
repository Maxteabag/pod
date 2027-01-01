//! Alice's computer goes back to the Host she had before this one, and comes to this one again
//! later. That program takes a shared artifact for hers alone. It sends what stands in it, and what
//! others made of it it neither shows nor keeps.
//!
//! Here it is played: what it writes is written for it. With that program itself it is the same.
//! Whoever runs that names it, with its `clarp-shim` beside it, and any from before contract 349
//! will do:
//!
//! `CLARP_TEST_OLDER_HOST=/path/to/clarp-host cargo test --test host -- --ignored organizations::older`

use std::path::Path;

use clarp_kernel::journal::kind;

use super::super::artifact_versions::png;
use super::super::bound_privacy::agent_id;
use super::*;

/// Her agents sleep once they have nothing to do, as most agents do most of the time.
const SLEEPS: &[(&str, &str)] = &[("CLARP_ACTIVE_IDLE_RETIRE_SECS", "1")];

/// What stands in one of them. Alice's agent changes the beginning, and Bob's the end.
fn text(first: &str, last: &str) -> String {
    format!("{first}\n\nIn between.\n\n{last}")
}

/// What her agent makes of each while the other Host is there.
fn later() -> String {
    text("Hers, later.", "The end.")
}

/// An artifact that both have: what it is called on her computer, and in the organization.
struct One {
    id: String,
    there: String,
}

impl Computer {
    /// This program goes on where its Host was ended, with the tools that come with it.
    fn goes_on_with(&mut self, program: &Path) {
        program.clone_into(&mut self.place.host);
        self.has_its_tools();
        self.starts();
    }

    /// Its owner changes what stands in an artifact, in the app.
    fn changes(&self, id: &str, content: &str) {
        let change = json!({ "payload_patch": { "content": content } });
        self.host().post(&format!("/artifacts/{id}"), change);
    }

    fn folder_of(&self, session: &str) -> PathBuf {
        let agents = self.place.root.join("data/agents");
        agents.join(agent_id(self.host(), session))
    }

    /// What is shown of this agent, once it sleeps: its Host lays that down beside its log, each
    /// kind of Host under a version of its own.
    fn laid_down(&self, session: &str, version: u64) -> Value {
        let left = self.folder_of(session).join("boot-view.json");
        let left = || -> Value {
            let left = std::fs::read(&left).unwrap_or_default();
            serde_json::from_slice(&left).unwrap_or_default()
        };
        wait_for("the agent to sleep", || left()["version"] == version);
        left()
    }
}

impl Together {
    /// A text of Alice's agent that the organization has too.
    fn shares_one(&self) -> One {
        let id = self.alice.writes("agent-alice", &text("One.", "The end."));
        let there = self.alice.shares("agent-alice", &id);
        One { id, there }
    }

    /// Bob's agent makes this of one that is at this revision.
    fn bob_makes(&self, one: &One, revision: u64, content: &str) {
        self.bob.reads("agent-bob", &one.there);
        self.bob
            .writes_into("agent-bob", &one.there, revision, content)
            .done();
    }

    /// The same of one that Alice has shared, which she has from there again.
    fn shares_one_with_bob(&self) -> One {
        let one = self.shares_one();
        self.bob_makes(&one, 1, &text("One.", "By bob."));
        self.alice.stands(&one.id, "live", 2);
        one
    }

    /// This stands there, and nothing else.
    fn has(&self, one: &One, revision: u64, content: &str) {
        let copy = self.alpha.artifact(&one.there).unwrap();
        assert_eq!(
            (&copy["revision"], &copy["content"]),
            (&json!(revision), &json!(content))
        );
    }

    /// Both have this, and have it as this revision.
    fn have(&self, one: &One, revision: u64, content: &str) {
        self.alice.stands(&one.id, "live", revision);
        assert_eq!(self.alice.text_of(&one.id), content);
        self.has(one, revision, content);
    }
}

/// What she shares when she goes back, each as it stands then.
struct Before {
    both: Together,
    /// Nobody else has changed it.
    alone: One,
    /// Bob has, and so will she.
    follows: One,
    /// Bob has, and that is all.
    rests: One,
    /// A change of hers is on its way, on top of his.
    waits: One,
    /// She sends it by hand, and has put something to what Bob wrote.
    held: One,
    /// Both changed the same line, and nobody has said which of the two stands.
    apart: One,
    /// It is being ended.
    ends: One,
    /// It is to be there for Bob alone, and is not there yet.
    begins: One,
    /// An agent of her own has this drawing, with a picture that only its first version shows.
    drawing: String,
    picture: String,
}

impl Before {
    /// Her Host is ended, and the organization's server can be reached again.
    fn new(name: &str) -> Self {
        let mut both = Together::new(name);
        let alone = both.shares_one();
        let [follows, rests, waits, held, apart, ends] =
            [(); 6].map(|()| both.shares_one_with_bob());

        let by_hand = ["artifact", "sync", &held.id, "--auto", "off"];
        both.alice.org(&by_hand).done();
        both.alice
            .changes(&held.id, &text("One.", "By bob, and alice."));
        both.alice.stands(&held.id, "sending", 2);

        both.alpha.away(true);
        both.alice
            .rewrites("agent-alice", &apart.id, &text("Hers.", "The end."));
        both.alice.stops();
        both.alpha.away(false);
        both.bob_makes(&apart, 2, &text("His.", "By bob."));
        both.alice.world = SLEEPS;
        both.alice.starts();
        both.alice.stands(&apart.id, "conflict", 2);

        both.alice.agent("agent-own", None);
        let [first, second] = ["first.png", "second.png"].map(|name| {
            let stored = both
                .alice
                .stores("agent-own", name, "image/png", &png(name));
            json!({ "url": stored["url"], "mime_type": "image/png", "file_name": name })
        });
        let drawing = both.alice.makes("agent-own", "file", &first);
        let second = second.to_string();
        let update = ["pod-agent-artifacts", "update", &drawing, "active", &second];
        both.alice.run("agent-own", &update).done();

        both.alpha.away(true);
        both.alice
            .rewrites("agent-alice", &waits.id, &text("Hers.", "The end."));
        both.alice.stands(&waits.id, "sending", 2);
        let begins = One {
            id: both.alice.writes("agent-alice", &text("One.", "The end.")),
            there: String::new(),
        };
        let for_bob = [
            "share",
            &begins.id,
            "--org",
            ALPHA,
            "--with",
            "usr-bob:view",
        ];
        let begun = both.alice.org(&[&["artifact"], &for_bob[..]].concat());
        assert_eq!(
            (begun.exit, &begun.out["org_sync"]["state"]),
            (1, &json!("sending")),
            "{begun:?}"
        );
        let ended = both.alice.org(&["artifact", "unshare", &ends.id]);
        assert_eq!(
            (ended.exit, &ended.out["org_sync"]["state"]),
            (1, &json!("stopping")),
            "{ended:?}"
        );
        Self {
            both,
            alone,
            follows,
            rests,
            waits,
            held,
            apart,
            ends,
            begins,
            drawing,
            picture: first["url"].as_str().unwrap().to_owned(),
        }
    }

    /// Nothing that Bob wrote was written over there, and nothing went there of what ends, or of
    /// what is not there yet.
    fn nothing_of_bobs_is_gone(&self) {
        for one in [
            &self.follows,
            &self.rests,
            &self.waits,
            &self.held,
            &self.ends,
        ] {
            self.both.has(one, 2, &text("One.", "By bob."));
        }
        self.both.has(&self.apart, 3, &text("His.", "By bob."));
        assert_eq!(self.both.alpha.artifacts().len(), 7);
    }

    /// She is back, with everything that Bob wrote and everything that she did.
    fn has_everything_again(mut self) {
        let turns = self.both.alice.given("turns").len();
        self.both
            .alice
            .goes_on_with(Path::new(env!("CARGO_BIN_EXE_clarp-host")));
        let (both, alice) = (&self.both, &self.both.alice);
        both.have(&self.alone, 3, &later());
        both.have(&self.rests, 2, &text("One.", "By bob."));
        let hers = text("Hers, later.", "By bob.");
        for one in [&self.follows, &self.waits] {
            both.have(one, 3, &hers);
        }
        // What she sends by hand waits for that.
        alice.stands(&self.held.id, "sending", 2);
        let more = text("Hers, later.", "By bob, and alice.");
        assert_eq!(alice.text_of(&self.held.id), more);
        both.has(&self.held, 2, &text("One.", "By bob."));
        alice.org(&["artifact", "sync", &self.held.id]).done();
        both.have(&self.held, 3, &more);
        // Which of the two stands is still hers to say.
        alice.stands(&self.apart.id, "conflict", 2);
        assert_eq!(alice.text_of(&self.apart.id), hers);
        both.has(&self.apart, 3, &text("His.", "By bob."));
        let over = ["artifact", "sync", &self.apart.id, "--over"];
        alice.org(&over).done();
        both.have(&self.apart, 4, &hers);
        // What she had ended ends, and she keeps what was made of it.
        wait_for("the end", || {
            alice.shown(&self.ends.id)["org_sync"].is_null()
        });
        assert!(both.alpha.artifact(&self.ends.there).is_none());
        assert_eq!(alice.text_of(&self.ends.id), hers);
        // What was not there yet is now, for him alone.
        alice.stands(&self.begins.id, "live", 1);
        let there = &alice.shown(&self.begins.id)["org_sync"]["org_artifact_id"];
        self.begins.there = there.as_str().unwrap().to_owned();
        both.have(&self.begins, 1, &later());
        let readers = both.alpha.shared(&self.begins.there);
        assert_eq!(readers["scope"], "private", "{readers}");
        let members = readers["members"].as_array().unwrap();
        assert!(
            members.len() == 1 && members[0]["user_id"] == "usr-bob",
            "{readers}"
        );

        // The drawing is as it was, and nobody had to be given a turn for any of it.
        let drawn = alice.history(&self.drawing);
        let numbers: Vec<Option<u64>> = drawn.iter().map(|row| row["revision"].as_u64()).collect();
        assert_eq!(numbers, [Some(2), Some(1)], "{drawn:?}");
        let (_, removed) = alice.host().ask("DELETE", &self.picture, None);
        let used = &removed["still_used_as"][0]["artifact_id"];
        assert_eq!(*used, *self.drawing, "{removed}");
        let kept = fetch(alice.host(), OWNER, "GET", &self.picture, &[], b"");
        assert_eq!(kept.body, png("first.png"));
        let given = alice.given("turns").split_off(turns);
        assert!(given.is_empty(), "{given:?}");
        assert!(alice.given("reads").is_empty());
    }
}

#[test]
#[ignore = "runs a Host from before this one: needs CLARP_TEST_OLDER_HOST"]
fn what_others_wrote_outlives_a_host_from_before_this_one() {
    let Some(older) = std::env::var_os("CLARP_TEST_OLDER_HOST").map(PathBuf::from) else {
        eprintln!("not run: CLARP_TEST_OLDER_HOST does not say which program to run");
        return;
    };
    let mut before = Before::new("older");
    before.both.alice.laid_down("agent-own", 3);
    before.both.alice.stops();
    before.both.alpha.away(false);
    before.both.alice.goes_on_with(&older);

    // It sends each that it takes for hers, as it starts. That gets there only where nobody else
    // has written anything.
    let (both, alice) = (&before.both, &before.both.alice);
    both.there(&before.alone.there, 2);
    for one in [&before.follows, &before.rests, &before.waits] {
        wait_for("that somebody else has changed it", || {
            let sync = &alice.shown(&one.id)["org_sync"];
            sync["conflict"]["org_revision"] == 2
        });
        // It has its agent told of each, in a turn of its own. One that was cut short by something
        // else to do would be taken up again by whichever Host is there then.
        let told = format!("Your artifact {} is shared", one.id);
        wait_for("the agent to be told", || {
            let turns = alice.given("turns");
            let mut asked = turns.iter().map(|turn| turn["asked"].to_string());
            asked.any(|asked| asked.contains(&told))
        });
    }
    wait_for("the last of these turns", || {
        alice.host().state("agent-alice") == "done"
    });
    for one in [
        &before.follows,
        &before.waits,
        &before.held,
        &before.apart,
        &before.ends,
        &before.begins,
        &before.alone,
    ] {
        alice.rewrites("agent-alice", &one.id, &later());
    }
    let sent = both.there(&before.alone.there, 3);
    assert_eq!(sent["content"], later());
    before.nothing_of_bobs_is_gone();

    alice.laid_down("agent-own", 2);
    before.both.alice.stops();
    before.has_everything_again();
}

#[test]
fn what_others_wrote_is_put_back_where_a_host_from_before_this_one_left_it_out() {
    let mut before = Before::new("older-played");
    let mut left = Value::Null;
    wait_for("the last of it to be laid down", || {
        left = before.both.alice.laid_down("agent-alice", 3);
        let mut artifacts = left["artifacts"].as_array().unwrap().iter();
        artifacts.any(|one| {
            one["artifact_id"] == *before.ends.id && one["org_sync"]["state"] == "stopping"
        })
    });
    let log = before.both.alice.folder_of("agent-alice").join("log.db");
    before.both.alice.stops();
    before.both.alpha.away(false);

    // It writes what it knows of an artifact, and that is less. What it was not to send by itself
    // it leaves linked as it was. Of the others it writes down how far it came.
    let log = rusqlite::Connection::open(log).unwrap();
    let writes = |one: &One, content: &str, link: Value| {
        let artifacts = left["artifacts"].as_array().unwrap();
        let this = |artifact: &&Value| artifact["artifact_id"] == *one.id;
        let mut artifact = artifacts.iter().find(this).unwrap().clone();
        let knows = artifact.as_object_mut().unwrap();
        for name in ["revision", "version_label", "there"] {
            knows.remove(name);
        }
        knows["payload"]["content"] = json!(content);
        if !link.is_null() {
            knows["org_sync"] = json!({
                "org_id": ALPHA, "org_artifact_id": one.there, "auto_push": true,
                "last_pushed_revision": link["sent"], "last_pushed_sha256": "of-before",
            });
            if link["there"].is_u64() {
                knows["org_sync"]["conflict"] = json!({ "org_revision": link["there"] });
            }
        }
        let record = json!({ "at_ms": 1, "artifact": artifact });
        let insert = "INSERT INTO item(seq, turn, kind, ts, key, codec, body)
                      SELECT MAX(seq) + 1, NULL, ?1, 1, ?2, 0, ?3 FROM item";
        let (key, body) = (format!("a-{}", one.id), record.to_string().into_bytes());
        log.execute(insert, rusqlite::params![kind::ARTIFACT, key, body])
            .unwrap();
    };
    for content in [text("One.", "The end."), later()] {
        before
            .both
            .alpha
            .revise("usr-alice", &before.alone.there, &content);
    }
    writes(&before.alone, &later(), json!({ "sent": 3 }));
    let refused = json!({ "sent": 1, "there": 2 });
    writes(&before.rests, &text("One.", "The end."), refused.clone());
    for one in [&before.follows, &before.waits] {
        writes(one, &later(), refused.clone());
    }
    for one in [&before.held, &before.apart, &before.ends, &before.begins] {
        writes(one, &later(), Value::Null);
    }
    drop(log);
    before.nothing_of_bobs_is_gone();
    before.has_everything_again();
}
