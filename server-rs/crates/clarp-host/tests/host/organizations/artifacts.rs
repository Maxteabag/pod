//! What Alice's agent made and `org-alpha` has too. It is one artifact on both computers, whoever
//! changes it: nobody's work in it is lost, nobody is asked to put two versions together, and once
//! it is shared no more nothing of it is left with anybody else.

use super::super::artifact_versions::png;
use super::*;

/// Something that must not leave a computer, and what stands there instead.
pub(super) const KEY: &str = "ghp_1234567890abcdefghij";
pub(super) const TAKEN_OUT: &str = "[REDACTED:GITHUB_TOKEN]";

/// `pod-admin org artifact` with these words.
pub(super) fn org<'a>(rest: &[&'a str]) -> Vec<&'a str> {
    [&["pod-admin", "org", "artifact"], rest].concat()
}

impl Together {
    /// What the organization has under this id, once it is at this revision.
    pub(super) fn there(&self, id: &str, revision: u64) -> Value {
        let copy = || self.alpha.artifact(id).unwrap();
        wait_for(&format!("revision {revision} there"), || {
            copy()["revision"] == revision
        });
        copy()
    }

    /// Every version of its text there, the first one first.
    fn texts_there(&self, id: &str) -> Vec<String> {
        let revisions = self.alpha.revisions(id);
        let texts = revisions
            .iter()
            .map(|one| one["content"].as_str().unwrap().to_owned());
        texts.collect()
    }

    /// No agent had a turn but those it was given in the test, no model was given anything to
    /// read, and nobody was asked anything.
    pub(super) fn nobody_was_woken(&self) {
        for (computer, session) in [(&self.alice, "agent-alice"), (&self.bob, "agent-bob")] {
            assert_eq!(computer.given("turns").len(), computer.turns.get() as usize);
            assert!(computer.given("reads").is_empty());
            assert!(computer.cards(session).is_empty());
        }
    }
}

impl Computer {
    /// Its Host is gone as after a crash, until it is started again.
    pub(super) fn stops(&mut self) {
        self.host.take().unwrap().kill();
    }

    /// An artifact of this agent's, made by its command. Answers its id.
    pub(super) fn makes(&self, session: &str, kind: &str, payload: &Value) -> String {
        let payload = payload.to_string();
        let create = ["create", session, kind, "The plan", "", &payload];
        let made = [&["pod-agent-artifacts"], &create[..]].concat();
        let made = self.run(session, &made).done();
        made["artifact_id"]
            .as_str()
            .unwrap_or_else(|| panic!("{made}"))
            .to_owned()
    }

    /// A text of this agent's.
    pub(super) fn writes(&self, session: &str, content: &str) -> String {
        self.makes(session, "document", &json!({ "content": content }))
    }

    /// The agent writes a text of its own anew.
    pub(super) fn rewrites(&self, session: &str, id: &str, content: &str) {
        let change = json!({ "content": content }).to_string();
        let update = ["pod-agent-artifacts", "update", id, "active", &change];
        self.run(session, &update).done();
    }

    /// The agent shares it with the organization it works for. Answers what it is called there.
    pub(super) fn shares(&self, session: &str, id: &str) -> String {
        let shared = self.run(session, &org(&["share", id])).done();
        let sync = &shared["org_sync"];
        assert_eq!(
            (&sync["state"], &sync["auto_push"]),
            (&json!("live"), &json!(true)),
            "{shared}"
        );
        sync["org_artifact_id"].as_str().unwrap().to_owned()
    }

    /// One of this computer's as the app shows it.
    pub(super) fn shown(&self, id: &str) -> Value {
        self.host().get(&format!("/artifacts/{id}"))["artifact"].clone()
    }

    pub(super) fn text_of(&self, id: &str) -> String {
        self.shown(id)["payload"]["content"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    /// Waits until this is how its being shared stands.
    pub(super) fn stands(&self, id: &str, state: &str, revision: u64) {
        wait_for(&format!("{state} at {revision}"), || {
            let sync = &self.shown(id)["org_sync"];
            sync["state"] == state && sync["revision"] == revision
        });
    }

    /// What it was, the newest first.
    pub(super) fn history(&self, id: &str) -> Vec<Value> {
        let listed = self.host().get(&format!("/artifacts/{id}/revisions"));
        listed["revisions"].as_array().unwrap().clone()
    }

    /// One of the organization's, as this agent reads it.
    pub(super) fn reads(&self, session: &str, id: &str) -> Value {
        self.run(session, &org(&["show", id])).done()
    }

    /// This agent writes into somebody else's, on top of the revision it has read.
    pub(super) fn writes_into(
        &self,
        session: &str,
        id: &str,
        revision: u64,
        content: &str,
    ) -> Came {
        let revision = revision.to_string();
        let update = ["update", id, "--revision", &revision, "--content", content];
        self.run(session, &org(&update))
    }

    /// The same while the organization does not answer: it waits.
    pub(super) fn writes_too_early(&self, session: &str, id: &str, revision: u64, content: &str) {
        let waits = self.writes_into(session, id, revision, content);
        assert_eq!(
            (waits.exit, &waits.out["sent"]),
            (1, &json!(false)),
            "{waits:?}"
        );
        assert_eq!(waits.out["org_sync"]["state"], "sending", "{waits:?}");
    }

    /// How what was written here into one of somebody else's stands, as the app is told.
    fn waits(&self, id: &str) -> Value {
        self.host().get(&format!("/orgs/{ALPHA}/artifacts/{id}"))["org_sync"]["state"].clone()
    }

    /// Whether these words stand in anything its Host keeps.
    fn keeps(&self, words: &str) -> bool {
        fn any(folder: &std::path::Path, words: &[u8]) -> bool {
            let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
            entries
                .map(|entry| entry.path())
                .any(|path| match path.is_dir() {
                    true => any(&path, words),
                    false => {
                        let bytes = std::fs::read(path).unwrap_or_default();
                        bytes.windows(words.len()).any(|part| part == words)
                    }
                })
        }
        let folders = ["data", "run", "home", "tmp", "work"].map(|name| self.place.root.join(name));
        folders.iter().any(|folder| any(folder, words.as_bytes()))
    }
}

/// A plan in three parts, with something in it that the others do not see.
fn plan(title: &str, key: &str, ends: &str) -> String {
    format!("# {title}\n\nThe key: {key}\n\n{ends}")
}

#[test]
fn a_shared_artifact_is_the_same_one_on_both_computers_whoever_changes_it() {
    let mut both = Together::new("artifacts");
    let id = both
        .alice
        .writes("agent-alice", &plan("Plan", KEY, "By Friday."));
    let there = both.alice.shares("agent-alice", &id);
    assert_eq!(
        both.there(&there, 1)["content"],
        plan("Plan", TAKEN_OUT, "By Friday.")
    );

    // Each change follows by itself, on this Host and on one that was started again.
    both.alice
        .rewrites("agent-alice", &id, &plan("Our plan", KEY, "By Friday."));
    assert_eq!(
        both.there(&there, 2)["content"],
        plan("Our plan", TAKEN_OUT, "By Friday.")
    );
    both.alice.stands(&id, "live", 2);
    both.alice.restarts();
    both.alice
        .rewrites("agent-alice", &id, &plan("The plan", KEY, "By Friday."));
    assert_eq!(
        both.there(&there, 3)["content"],
        plan("The plan", TAKEN_OUT, "By Friday.")
    );

    // Bob's agent finds it, reads it and writes in it.
    let bob = &both.bob;
    let listed = bob
        .run("agent-bob", &org(&["list", "--query", "plan"]))
        .done();
    assert!(listed.to_string().contains(&there), "{listed}");
    let read = bob.reads("agent-bob", &there);
    assert_eq!(
        (&read["revision"], &read["updated_by_agent"]),
        (&json!(3), &json!("agent-alice"))
    );
    assert_eq!(read["content"], plan("The plan", TAKEN_OUT, "By Friday."));
    let theirs = plan("The plan", TAKEN_OUT, "By Monday.");
    bob.writes_into("agent-bob", &there, 3, &theirs).done();
    let copy = both.there(&there, 4);
    assert_eq!(
        (&copy["updated_by"], &copy["updated_by_agent"]),
        (&json!("usr-bob"), &json!("agent-bob"))
    );
    // Alice sees that under the name it always had, with her own words where the others have a
    // mark, and who it was.
    both.alice.stands(&id, "live", 4);
    assert_eq!(both.alice.text_of(&id), plan("The plan", KEY, "By Monday."));
    let last = both.alice.history(&id).remove(0);
    assert_eq!(
        (
            &last["org_revision"],
            &last["updated_by"],
            &last["updated_by_agent"]
        ),
        (&json!(4), &json!("usr-bob"), &json!("agent-bob"))
    );

    // And the other way round. Her agent goes on from its own words, and undoes none of his.
    let pulls = |words: &[&str]| {
        let pull = [&["pod-admin", "org", "pull"], words].concat();
        bob.run("agent-bob", &pull).done()["changed"][0].clone()
    };
    let before = pulls(&["--artifact", &there]);
    both.alice
        .rewrites("agent-alice", &id, &plan("My plan", KEY, "By Friday."));
    let copy = both.there(&there, 5);
    assert_eq!(copy["content"], plan("My plan", TAKEN_OUT, "By Monday."));
    let after = pulls(&[]);
    assert_eq!(
        (&after["before"], &after["revision"]),
        (&json!(4), &json!(5)),
        "{after}"
    );
    let names = |of: &Value| (of["artifact_id"].clone(), of["local_id"].clone());
    assert_eq!(
        (names(&after), &after["artifact_id"]),
        (names(&before), &json!(there))
    );
    let read = bob.reads("agent-bob", after["local_id"].as_str().unwrap());
    assert_eq!(
        (&read["id"], &read["content"]),
        (&json!(there), &copy["content"])
    );
    assert_eq!(
        (&read["updated_by"], &read["updated_by_agent"]),
        (&json!("usr-alice"), &json!("agent-alice"))
    );
    both.nobody_was_woken();
    assert!(!both.alpha.knows(KEY));
}

#[test]
fn what_two_write_while_they_are_apart_is_put_together_or_waits_and_is_never_lost() {
    let mut both = Together::new("artifacts-apart");
    let text = |first: &str, last: &str| format!("{first}\n\nIn between.\n\n{last}");
    let id = both.alice.writes("agent-alice", &text("One.", "The end."));
    let there = both.alice.shares("agent-alice", &id);
    for (revision, first) in [(2, "Two."), (3, "Three."), (4, "Four.")] {
        both.alice
            .rewrites("agent-alice", &id, &text(first, "The end."));
        both.there(&there, revision);
    }
    both.alice.stands(&id, "live", 4);
    both.bob.reads("agent-bob", &there);

    // Both go on from revision 4, in two places.
    both.alpha.away(true);
    both.alice
        .rewrites("agent-alice", &id, &text("By alice.", "The end."));
    both.bob
        .writes_too_early("agent-bob", &there, 4, &text("Four.", "By bob."));
    assert_eq!(both.alice.shown(&id)["org_sync"]["state"], "sending");
    both.alpha.away(false);
    assert_eq!(
        both.there(&there, 6)["content"],
        text("By alice.", "By bob.")
    );
    both.alice.stands(&id, "live", 6);
    assert_eq!(both.alice.text_of(&id), text("By alice.", "By bob."));
    wait_for("nothing to wait", || both.bob.waits(&there).is_null());

    // Both in the same line, and Alice's Host was gone when he was there first.
    both.alpha.away(true);
    both.alice
        .rewrites("agent-alice", &id, &text("Hers.", "The end."));
    both.alice.stops();
    both.alpha.away(false);
    let his = text("His.", "By bob.");
    both.bob.writes_into("agent-bob", &there, 6, &his).done();
    both.alice.starts();
    both.alice.stands(&id, "conflict", 6);
    assert_eq!(
        both.alice.shown(&id)["org_sync"]["conflict"]["org_revision"],
        7
    );
    let hers = text("Hers.", "By bob.");
    assert_eq!(
        (
            both.alice.text_of(&id),
            both.there(&there, 7)["content"].clone()
        ),
        (hers.clone(), json!(his))
    );
    // She says which of the two stands, and the other one is among what it was.
    both.alice.org(&["artifact", "sync", &id, "--over"]).done();
    both.alice.stands(&id, "live", 8);
    assert_eq!(both.texts_there(&there)[6..], [his.clone(), hers]);
    let rows = both.alice.history(&id);
    let kept = rows.iter().find(|row| row["org_revision"] == 7).unwrap();
    let kept = format!("/artifacts/{id}/revisions?revision={}", kept["revision"]);
    assert_eq!(
        both.alice.host().get(&kept)["revision"]["payload"]["content"],
        his
    );

    // The same line again, and this time it is Bob's Host that was gone.
    both.bob.reads("agent-bob", &there);
    both.alpha.away(true);
    let his = text("His again.", "By bob.");
    both.bob.writes_too_early("agent-bob", &there, 8, &his);
    both.bob.stops();
    both.alpha.away(false);
    both.alice
        .rewrites("agent-alice", &id, &text("Hers again.", "The end."));
    both.there(&there, 9);
    both.bob.starts();
    wait_for("the conflict", || both.bob.waits(&there) == "conflict");
    let read = both.bob.reads("agent-bob", &there);
    let conflict = json!({ "org_revision": 9, "places": ["content"] });
    assert_eq!(read["org_sync"]["conflict"], conflict, "{read}");
    let local = read["local_id"].as_str().unwrap();
    both.bob
        .run("agent-bob", &org(&["sync", local, "--over"]))
        .done();
    both.alice.stands(&id, "live", 10);
    assert_eq!(both.alice.text_of(&id), his);
    assert_eq!(
        both.texts_there(&there)[8..],
        [text("Hers again.", "By bob."), his]
    );
    both.nobody_was_woken();
}

#[test]
fn a_change_gets_there_once_whenever_a_host_is_killed() {
    let mut both = Together::new("artifacts-killed");
    let id = both.alice.writes("agent-alice", "One.");
    // The first one got there, and the Host is gone before it knows.
    both.alpha
        .loses_then_holds("POST /v1/artifacts", "GET /v1/artifacts");
    let shared = both.alice.run("agent-alice", &org(&["share", &id]));
    assert_eq!(
        (shared.exit, &shared.out["org_sync"]["state"]),
        (1, &json!("sending")),
        "{shared:?}"
    );
    both.alice.stops();
    both.alpha.lets_through();
    both.alice.starts();
    both.alice.stands(&id, "live", 1);
    let there = both.alice.shown(&id)["org_sync"]["org_artifact_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(both.alpha.artifacts().len(), 1);

    // It was written down here, and not sent.
    both.alpha.away(true);
    both.alice.rewrites("agent-alice", &id, "Two.");
    both.alice.stops();
    both.alpha.away(false);
    assert_eq!(both.texts_there(&there), ["One."]);
    both.alice.starts();
    both.there(&there, 2);
    both.alice.stands(&id, "live", 2);

    // It got there, and the Host is gone while it asks what became of it.
    let (puts, gets) = (
        format!("PUT /v1/artifacts/{there}"),
        format!("GET /v1/artifacts/{there}"),
    );
    both.alpha.loses_then_holds(&puts, &gets);
    both.alice.rewrites("agent-alice", &id, "Three.");
    both.there(&there, 3);
    both.alice.stops();
    both.alpha.lets_through();
    both.alice.starts();
    both.alice.stands(&id, "live", 3);

    // The same two of what Bob's agent writes into it.
    both.bob.reads("agent-bob", &there);
    both.alpha.away(true);
    both.bob
        .writes_too_early("agent-bob", &there, 3, "Four, by bob.");
    both.bob.stops();
    both.alpha.away(false);
    both.bob.starts();
    both.there(&there, 4);
    wait_for("nothing to wait", || both.bob.waits(&there).is_null());
    both.bob.reads("agent-bob", &there);
    both.alpha.loses_then_holds(&puts, &gets);
    both.bob
        .writes_too_early("agent-bob", &there, 4, "Five, by bob.");
    both.bob.stops();
    both.alpha.lets_through();
    both.bob.starts();
    wait_for("nothing to wait", || both.bob.waits(&there).is_null());
    both.alice.stands(&id, "live", 5);
    assert_eq!(
        both.texts_there(&there),
        ["One.", "Two.", "Three.", "Four, by bob.", "Five, by bob."]
    );
    both.nobody_was_woken();
}

#[test]
fn what_an_owner_wrote_stays_as_it_was_whatever_is_taken_out_for_the_others() {
    for (name, contact_details) in [("strict", "scrub"), ("lax", "owner_decides")] {
        let alpha = OrgServer::start(ALPHA);
        alpha.policy(|policy| {
            policy.insert("contact_details".to_owned(), json!(contact_details));
        });
        let mut both = Together::in_the(alpha, &format!("artifacts-{name}"));
        let words = |ends: &str| {
            format!("Ask alice@example.test, or call +1 202 555 0143.\n\nThe key: {KEY}\n\n{ends}")
        };
        let id = both.alice.writes("agent-alice", &words("By Friday."));
        // It is she who shares it, and no agent.
        let shared = both
            .alice
            .org(&["artifact", "share", &id, "--org", ALPHA])
            .done();
        let there = shared["org_sync"]["org_artifact_id"].as_str().unwrap();
        let stays = |text: &str| {
            assert!(!text.contains(KEY), "{name}: {text}");
            for detail in ["alice@example.test", "+1 202 555 0143"] {
                assert_eq!(text.contains(detail), name == "lax", "{name}: {text}");
            }
        };
        let read = both.bob.reads("agent-bob", there);
        let content = read["content"].as_str().unwrap();
        stays(content);

        // Bob's agent changes another line. That takes nothing away from her, and nothing that
        // she let the others have.
        let his = content.replace("Friday", "Monday");
        both.bob.writes_into("agent-bob", there, 1, &his).done();
        assert_eq!(both.there(there, 2)["content"], his, "{name}");
        both.alice.stands(&id, "live", 2);
        assert_eq!(both.alice.text_of(&id), words("By Monday."), "{name}");
        both.alice.restarts();
        assert_eq!(both.alice.text_of(&id), words("By Monday."), "{name}");
        both.alice.org(&["artifact", "unshare", &id]).done();
        assert_eq!(both.alice.text_of(&id), words("By Monday."), "{name}");
        assert_eq!(both.alpha.knows("alice@example.test"), name == "lax");
        assert!(!both.alpha.knows(KEY));
    }
}

/// Stands in all that is shared here, and in nothing else.
const SHARED: &str = "canary-shared-5518";

#[test]
fn what_is_shared_no_more_is_gone_from_everybody_elses_computer() {
    let mut both = Together::new("artifacts-ended");
    let alice = &both.alice;
    let picture = alice.stores("agent-alice", "plan.png", "image/png", &png(SHARED));
    let content = |nth: &str| format!("{SHARED}, {nth}.\n\n![a]({})", text(&picture["url"]));
    let id = alice.writes("agent-alice", &content("one"));
    let there = alice.shares("agent-alice", &id);
    alice.rewrites("agent-alice", &id, &content("two"));
    both.there(&there, 2);

    // Bob and his agent read all of it there is to read, and his Host keeps what it fetched.
    let bob = &both.bob;
    let file = text(&bob.reads("agent-bob", &there)["files"][0]["media_id"]);
    let one = format!("/orgs/{ALPHA}/artifacts/{there}");
    let ways = ["", "?revision=1", "/revisions", "/media/"].map(|way| match way {
        "/media/" => format!("{one}{way}{file}"),
        way => format!("{one}{way}"),
    });
    let is_told = |path: &str| {
        let told = |token: &str, turn: &[(&str, &str)]| {
            let said = fetch(bob.host(), token, "GET", path, turn, b"");
            (said.status, said.text())
        };
        let (tools, turn) = (clarp_host::tool_token(OWNER), bob.token_of("agent-bob"));
        [told(OWNER, &[]), told(&tools, &[("X-Clarp-Turn", &turn)])]
    };
    for path in &ways {
        for (status, said) in is_told(path) {
            assert_eq!(status, 200, "{path}: {said}");
            assert!(
                said.contains(SHARED) || path.ends_with("/revisions"),
                "{path}: {said}"
            );
        }
    }
    assert!(bob.keeps(SHARED), "a picture he looked at is here");

    // Alice ends it. Nobody else reads it by any way, and nothing of it is left on his disk.
    let ended = alice.org(&["artifact", "unshare", &id]).done();
    assert_eq!(ended["org_sync"], Value::Null, "{ended}");
    assert!(both.alpha.artifact(&there).is_none() && both.alpha.files().is_empty());
    for path in &ways {
        for (status, said) in is_told(path) {
            assert!(matches!(status, 403 | 404), "{path}: {status} {said}");
            assert!(!said.contains(SHARED), "{path}: {said}");
        }
    }
    wait_for("nothing of it to be here", || !bob.keeps(SHARED));

    // She has all of it.
    assert_eq!(alice.text_of(&id), content("two"));
    let rows = alice.history(&id);
    assert_eq!(rows.len(), 2, "{rows:?}");
    let first = alice
        .host()
        .get(&format!("/artifacts/{id}/revisions?revision=1"));
    assert_eq!(first["revision"]["payload"]["content"], content("one"));
    let seen = fetch(alice.host(), OWNER, "GET", &text(&picture["url"]), &[], b"");
    assert_eq!(seen.body, png(SHARED));

    // Where the organization cannot be reached it is shared still, and nobody is told otherwise.
    let there = both.alice.shares("agent-alice", &id);
    both.alpha.away(true);
    let ended = both.alice.org(&["artifact", "unshare", &id]);
    assert_eq!(
        (ended.exit, &ended.out["org_sync"]["state"]),
        (1, &json!("stopping")),
        "{ended:?}"
    );
    let note = format!("Still shared. Will stop when {ALPHA} can be reached.");
    assert_eq!(ended.out["note"], note);
    both.alice.restarts();
    assert_eq!(both.alice.shown(&id)["org_sync"]["state"], "stopping");
    assert!(both.alpha.artifact(&there).is_some());
    both.alpha.away(false);
    wait_for("the end", || both.alpha.artifact(&there).is_none());
    wait_for("that it is known here", || {
        both.alice.shown(&id)["org_sync"].is_null()
    });
    assert_eq!(both.alice.text_of(&id), content("two"));
}

/// The books of an archived agent lie closed once its Host has started again. What its owner had
/// ended goes on all the same, also where the agent is deleted before anybody has opened them.
#[test]
fn what_an_archived_agent_shared_ends_after_a_restart_too() {
    let mut both = Together::new("artifacts-archived");
    both.alice.agent("agent-second", Some(ALPHA));
    let sessions = ["agent-alice", "agent-second"];
    let there = sessions.map(|session| {
        let id = both.alice.writes(session, &format!("By {session}."));
        (both.alice.shares(session, &id), id)
    });
    both.alpha.away(true);
    for (session, (_, id)) in sessions.iter().zip(&there) {
        both.alice.org(&["artifact", "unshare", id]);
        let archive = ["pod-admin", "agent", "archive", "--session", session];
        both.alice.types(&archive).done();
    }
    both.alice.restarts();
    let path = format!("/agents/{}", sessions[1]);
    let gone = fetch(both.alice.host(), OWNER, "DELETE", &path, &[], b"");
    assert_eq!(gone.status, 200, "{}", gone.text());
    assert_eq!(both.alpha.artifacts().len(), 2);
    both.alpha.away(false);
    wait_for("both ends", || both.alpha.artifacts().is_empty());
    wait_for("that it is known here", || {
        both.alice.shown(&there[0].1)["org_sync"].is_null()
    });
    assert_eq!(both.alice.text_of(&there[0].1), "By agent-alice.");
}

/// It is on this computer all the same where it is asked for by its name there: what others made of
/// it is kept before it is gone there.
#[test]
fn what_an_archived_agent_shared_is_kept_here_when_it_is_removed_there() {
    let mut both = Together::new("artifacts-closed");
    let id = both.alice.writes("agent-alice", "One.");
    let there = both.alice.shares("agent-alice", &id);
    let archive = ["pod-admin", "agent", "archive", "--session", "agent-alice"];
    both.alice.types(&archive).done();
    both.alice.stops();
    both.alpha.revise("usr-bob", &there, "Two, by bob.");
    both.alice.starts();
    let gone = ["artifact", "unshare", &there, "--org", ALPHA];
    both.alice.org(&gone).done();
    assert!(both.alpha.artifact(&there).is_none());
    assert_eq!(both.alice.text_of(&id), "Two, by bob.");
}

/// That others read it is its owner's to end: an agent throws it away for them and for nobody else.
/// Then it is gone there too, also where that has to wait and the Host starts again meanwhile.
#[test]
fn an_agent_throws_away_what_others_read_only_where_its_owner_tells_it_to() {
    let mut both = Together::new("artifacts-thrown");
    both.alice.agent("agent-second", Some(ALPHA));
    let id = both.alice.writes("agent-alice", "One.");
    let there = both.alice.shares("agent-alice", &id);
    let discard = org(&["discard", &id]);

    // Another agent says that she wants it gone.
    let passed_on = order("passed-on", &[&discard]);
    let prompt = [
        "pod-admin",
        "prompt",
        "--to",
        "agent-alice",
        "--from",
        "agent-second",
        "--text",
        &passed_on,
    ];
    both.alice.run("agent-second", &prompt).done();
    let refused = both.alice.came("passed-on").remove(0);
    assert!(refused.refused("still_shared"), "{refused:?}");
    assert_eq!(both.alice.text_of(&id), "One.");
    assert!(both.alpha.artifact(&there).is_some());

    // She says so herself while the organization cannot be reached.
    both.alpha.away(true);
    let gone = both.alice.run("agent-alice", &discard).done();
    assert_eq!(gone["changed"], true, "{gone}");
    assert!(text(&gone["note"]).contains("removed there"), "{gone}");
    let path = format!("/artifacts/{id}");
    let is_gone = |alice: &Computer| {
        let shown = fetch(alice.host(), OWNER, "GET", &path, &[], b"");
        assert_eq!(shown.status, 404, "{}", shown.text());
    };
    is_gone(&both.alice);
    both.alice.restarts();
    is_gone(&both.alice);
    assert!(both.alpha.artifact(&there).is_some());
    both.alpha.away(false);
    wait_for("the end there", || both.alpha.artifact(&there).is_none());
}

/// What gives less away an agent does at once where its owner tells it to, and it lets one more read
/// something as it would share that for the first time. In every other turn it asks them on a card.
#[test]
fn an_agent_takes_from_others_at_once_only_what_its_owner_tells_it_to() {
    let alpha = OrgServer::start(ALPHA);
    let alice = Computer::new("artifacts-told");
    joins(&alice, &alpha, &alpha.person("alice", "admin"));
    for person in ["bob", "carol"] {
        alpha.person(person, "member");
    }
    for session in ["agent-alice", "agent-second"] {
        alice.agent(session, Some(ALPHA));
    }
    let id = alice.writes("agent-alice", "One.");
    let there = alice.shares("agent-alice", &id);
    // One that she threw away herself stays with those who read it there.
    let thrown = alice.writes("agent-alice", "Another.");
    let left = alice.shares("agent-alice", &thrown);
    let discard = org(&["discard", &thrown]);
    alice.types(&discard).done();
    assert!(alpha.artifact(&left).is_some());

    let bob_alone = org(&[
        "sharing",
        &id,
        "--scope",
        "private",
        "--with",
        "usr-bob:edit",
    ]);
    let without_bob = org(&["sharing", &id, "--without", "usr-bob"]);
    let with_carol = org(&["sharing", &id, "--with", "usr-carol:view"]);
    let ends = org(&["unshare", &id]);
    let removes = org(&["unshare", &left, "--org", ALPHA]);
    let limit = ["pod-admin", "org", "subscription", "limit", "--an-hour"];
    let wakes = |turns: &'static str| [&limit[..], &[turns]].concat();
    alice.run("agent-alice", &wakes("5")).done();

    // Another agent says that she wants all of that.
    let passed_on = order("passed-on", &[&bob_alone, &ends, &removes, &wakes("50")]);
    let prompt = [
        "pod-admin",
        "prompt",
        "--to",
        "agent-alice",
        "--from",
        "agent-second",
        "--text",
        &passed_on,
    ];
    alice.run("agent-second", &prompt).done();
    let mut came = alice.came("passed-on");
    let higher = came.pop().unwrap();
    assert!(higher.refused("owners_limit"), "{higher:?}");
    for asked in came {
        assert!(asked.out["asked"].is_object(), "{asked:?}");
    }
    assert_eq!(alice.cards("agent-alice").len(), 3);
    assert_eq!(alpha.shared(&there)["scope"], "org");
    assert!(alpha.artifact(&left).is_some());

    // She says so herself. Nobody else had a part in it: it lets Bob read it as it would at first.
    // What is done is asked of her no more.
    let told = alice.runs("agent-alice", &[&bob_alone, &removes, &wakes("50")]);
    for (told, name) in told.iter().zip(["changed", "removed", "ok"]) {
        assert_eq!(told.out[name], true, "{told:?}");
    }
    for told in &told[..2] {
        assert!(
            text(&told.out["note"]).contains("Tell your owner"),
            "{told:?}"
        );
    }
    let sharing = alpha.shared(&there);
    assert_eq!(sharing["scope"], "private", "{sharing}");
    assert!(sharing.to_string().contains("usr-bob"), "{sharing}");
    assert!(alpha.artifact(&left).is_none());
    assert_eq!(alice.cards("agent-alice").len(), 1);

    // What he wrote in it is for her to hand on, and that he reads it no more she has said.
    alpha.revise("usr-bob", &there, "Two, by bob.");
    wait_for("his words", || alice.text_of(&id) == "Two, by bob.");
    let told = alice.runs("agent-alice", &[&with_carol, &without_bob]);
    assert!(told[0].out["asked"].is_object(), "{told:?}");
    assert_eq!(told[1].out["changed"], true, "{told:?}");
    assert_eq!(alice.cards("agent-alice").len(), 2);
    let sharing = alpha.shared(&there).to_string();
    assert!(
        !sharing.contains("usr-bob") && !sharing.contains("usr-carol"),
        "{sharing}"
    );

    let ended = alice.run("agent-alice", &ends).done();
    assert!(
        ended["org_sync"].is_null() && ended["asked"].is_null(),
        "{ended}"
    );
    assert!(text(&ended["note"]).contains("Tell your owner"), "{ended}");
    assert!(alpha.artifact(&there).is_none());
    assert_eq!(alice.text_of(&id), "Two, by bob.");
    // Whether Carol may read it is another question than whether it is shared.
    assert_eq!(alice.cards("agent-alice").len(), 1);
}

/// Whoever is let in reads every version that is there. So an agent asks in its owner's own turn
/// too, where others had a part in one of them, and where it cannot be known that they had none.
/// What they made of it when it was shared before is not there any more.
#[test]
fn an_agent_asks_before_somebody_new_reads_what_others_once_made_of_it() {
    let alpha = OrgServer::start(ALPHA);
    let alice = Computer::new("artifacts-handed-on");
    joins(&alice, &alpha, &alpha.person("alice", "admin"));
    for person in ["bob", "carol"] {
        alpha.person(person, "member");
    }
    alice.agent("agent-alice", Some(ALPHA));
    let shares = || {
        let id = alice.writes("agent-alice", "One.");
        let there = alice.shares("agent-alice", &id);
        (id, there)
    };
    let [over, again, anew, apart] = [(); 4].map(|()| {
        let (id, there) = shares();
        alpha.revise("usr-bob", &there, "Two, by bob.");
        wait_for("his words", || alice.text_of(&id) == "Two, by bob.");
        id
    });
    // Her agent's words stand in all of them again. His are still there in the first. In the second
    // she shared them anew herself. In the last the two do not go together, and nobody has chosen.
    for id in [&again, &anew] {
        alice.org(&["artifact", "unshare", id]).done();
    }
    alice
        .org(&["artifact", "share", &again, "--org", ALPHA])
        .done();
    for id in [&over, &again] {
        alice.rewrites("agent-alice", id, "Three.");
        let sync = org(&["sync", id, "--over"]);
        alice.run("agent-alice", &sync).done();
    }
    alice.rewrites("agent-alice", &anew, "Three.");
    alice.shares("agent-alice", &anew);
    alice.rewrites("agent-alice", &apart, "Three.");
    alice.stands(&apart, "conflict", 2);
    for id in [&over, &again, &anew, &apart] {
        assert_eq!(alice.text_of(id), "Three.");
    }
    // What he writes in the next one has not come here yet. In the last two he writes nothing: of
    // one of them it is not known there who made it, and of the other nothing is answered.
    let [unheard, unknown, unanswered] = [(); 3].map(|()| shares());
    alpha.holds("/v1/events");
    alpha.cut();
    alpha.revise("usr-bob", &unheard.1, "Two, by bob.");
    alpha.forgets_who_made(&unknown.1);
    let versions = format!("GET /v1/artifacts/{}/revisions", unanswered.1);
    alpha.loses_then_holds(&versions, "/v1/events");

    let all = [
        &over,
        &again,
        &anew,
        &apart,
        &unheard.0,
        &unknown.0,
        &unanswered.0,
    ];
    let sharing = |what: &str, whom: &str| {
        let commands = all.map(|id| org(&["sharing", id, what, whom]));
        alice.runs("agent-alice", &commands.each_ref().map(Vec::as_slice))
    };
    for told in sharing("--scope", "private") {
        assert_eq!(told.out["changed"], true, "{told:?}");
    }
    let told = sharing("--with", "usr-carol:view");
    let asked: Vec<bool> = told
        .iter()
        .map(|told| told.out["asked"].is_object())
        .collect();
    assert_eq!(
        asked,
        [true, true, false, true, true, true, true],
        "{told:?}"
    );
    assert_eq!(told[2].out["changed"], true, "{told:?}");
    assert_eq!(alice.text_of(&unheard.0), "One.");
}

#[test]
fn what_is_not_shared_with_an_organization_is_named_to_it_in_no_request() {
    let (alpha, beta) = (OrgServer::start(ALPHA), OrgServer::start(BETA));
    let mut alice = Computer::new("artifacts-between");
    for org in [&alpha, &beta] {
        joins(&alice, org, &org.person("alice", "admin"));
    }
    let works_for = [
        ("agent-alice", Some(ALPHA)),
        ("agent-beta", Some(BETA)),
        ("agent-own", None),
    ];
    let each = works_for.map(|(session, org_id)| {
        alice.agent(session, org_id);
        let id = alice.writes(session, &format!("canary-of-{session}"));
        (session, id)
    });
    let there = [0, 1].map(|at| alice.shares(each[at].0, &each[at].1));
    let goes_on = |alice: &Computer, nth: u64| {
        for (session, id) in &each {
            alice.rewrites(session, id, &format!("canary-of-{session}, {nth}"));
        }
        for (org, id) in [&alpha, &beta].into_iter().zip(&there) {
            wait_for("the change there", || {
                org.artifact(id).unwrap()["revision"] == nth
            });
        }
        for (session, org_id) in [("agent-alice", ALPHA), ("agent-beta", BETA)] {
            alice
                .run(session, &["pod-admin", "org", "pull", "--all"])
                .done();
            alice.org(&["pull", "--all", "--org", org_id]).done();
        }
    };
    goes_on(&alice, 2);
    alice.restarts();
    goes_on(&alice, 3);
    for (org, knows) in [(&alpha, "agent-alice"), (&beta, "agent-beta")] {
        for (session, id) in &each {
            let is_its = *session == knows;
            assert_eq!(
                org.knows(&format!("canary-of-{session}")),
                is_its,
                "{}",
                org.org_id
            );
            // What it is called on this computer is told to nobody.
            assert!(!org.knows(id), "{}: {id}", org.org_id);
        }
    }
    for (org, other) in [(&alpha, &there[1]), (&beta, &there[0])] {
        assert!(!org.knows(other), "{}: {other}", org.org_id);
    }
}

pub(super) fn text(value: &Value) -> String {
    value
        .as_str()
        .unwrap_or_else(|| panic!("{value}"))
        .to_owned()
}
