//! What an agent writes into an artifact of somebody else's: it gets there once, also when the
//! server does not answer, and nothing of what anybody wrote is lost over it.

use super::reading::ROOM;
use super::*;

impl Scene {
    /// Bob publishes a text for everybody there, and this agent reads it.
    async fn reads_one_of_bobs(&self, session: &str, scope: &str, text: &str) -> String {
        let id = self.org.publish("usr-bob", scope, "The plan", text);
        let read = self.artifact(session, &["show", &id]).await;
        assert_eq!(
            (read.exit, &read.out["revision"]),
            (0, &json!(1)),
            "{read:?}"
        );
        id
    }

    /// The agent changes what it has read of it.
    async fn updates(&self, session: &str, id: &str, text: &str) -> Printed {
        let words = [
            "update",
            id,
            "--org",
            "org-alpha",
            "--revision",
            "1",
            "--content",
            text,
        ];
        self.artifact(session, &words).await
    }

    /// It does so while the server is away, and is told that it waits.
    async fn updates_too_early(&self, session: &str, id: &str, text: &str) {
        self.org.away(true);
        let said = self.updates(session, id, text).await;
        let sync = &said.out["org_sync"];
        let pending = &sync["pending"];
        assert_eq!(
            (said.exit, &said.out["sent"]),
            (1, &json!(false)),
            "{said:?}"
        );
        assert!(
            said.out["note"]
                .as_str()
                .unwrap()
                .starts_with("Not sent yet."),
            "{said:?}"
        );
        assert_eq!(
            (&sync["state"], &sync["failed"]),
            (&json!("sending"), &json!("unavailable"))
        );
        let by = format!("agent:{session}");
        assert_eq!(
            (&pending["author"], &pending["base_revision"]),
            (&json!(by), &json!(1))
        );
    }

    /// Nothing waits any more, and nothing else is kept of any.
    async fn is_through(&self) {
        until("nothing to wait", async || {
            self.kept_in("shared").is_empty()
        })
        .await;
    }

    /// What somebody is told of how what they wrote into it stands.
    async fn waits(&self, by: &str, id: &str) -> Value {
        let shown = self.artifact(by, &["show", id, "--org", "org-alpha"]).await;
        assert_eq!(shown.exit, 0, "{shown:?}");
        shown.out["org_sync"].clone()
    }

    /// The texts of this agent's own artifacts.
    async fn own_texts(&self, session: &str) -> Vec<String> {
        let path = format!("/artifacts?session={session}&full=1");
        let listed = done(self.host.asks(Method::GET, &path, Value::Null).await);
        let rows = listed["artifacts"].as_array().unwrap().iter();
        rows.map(|row| {
            row["payload"]["content"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        })
        .collect()
    }
}

#[tokio::test]
async fn a_change_waits_for_the_server_and_goes_together_with_what_others_made() {
    let scene = Scene::new("theirs-waits").await;
    let id = scene.reads_one_of_bobs(HERS, "org", "One.\n\nTwo.\n").await;
    // While the server answers there is nothing to wait for.
    let at_once = scene.org.publish("usr-bob", "org", "Another", "One.");
    let said = scene.updates(HERS, &at_once, "Hers.").await;
    assert_eq!(
        (said.exit, &said.out["artifact"]["revision"]),
        (0, &json!(2)),
        "{said:?}"
    );
    assert_eq!(said.out["artifact"]["updated_by_agent"], HERS);

    scene.updates_too_early(HERS, &id, "One.\n\nHers.\n").await;
    // It goes on writing, on top of the same revision: that is one change.
    scene
        .updates_too_early(HERS, &id, "One.\n\nHers, and more.\n")
        .await;
    scene.org.revise("usr-bob", &id, "Bob's.\n\nTwo.\n");
    let turns = scene.turns(HERS).await;
    scene.org.away(false);
    let copy = scene.there(&id, 3).await;
    assert_eq!(copy["content"], "Bob's.\n\nHers, and more.\n");
    assert_eq!(
        (&copy["updated_by"], &copy["updated_by_agent"]),
        (&json!("usr-alice"), &json!(HERS))
    );
    scene.is_through().await;
    assert_eq!(scene.org.revisions(&id).len(), 3);
    assert_eq!(scene.turns(HERS).await, turns);
}

/// Bob chose to leave in it how to reach him. That somebody here changes another line takes none
/// of that away, at once or later, and nothing new of the kind gets there with it.
#[tokio::test]
async fn how_to_reach_somebody_stays_where_it_stands_and_gets_nowhere_new() {
    let scene = Scene::new("theirs-contact").await;
    let text = |last: &str| format!("Ask bob@example.test, or call +1 202 555 0143.\n\n{last}");
    let hers = text(&format!("Or alice@example.test, with {KEY}."));
    let there = text(&format!("Or [REDACTED:EMAIL], with {TAKEN_OUT}."));
    for by in [HERS, ""] {
        let id = scene.reads_one_of_bobs(HERS, "org", &text("Two.")).await;
        let said = scene.updates(by, &id, &hers).await;
        assert_eq!(said.exit, 0, "{said:?}");
        assert_eq!(
            taken_out(&said.out["taken_out"]),
            (2, vec!["email_address", "github_token"])
        );
        assert_eq!(scene.org.artifact(&id).unwrap()["content"], there, "{by}");
        assert_eq!(scene.org.revisions(&id).len(), 2);
    }
    let id = scene.reads_one_of_bobs(HERS, "org", &text("Two.")).await;
    scene.updates_too_early(HERS, &id, &hers).await;
    scene.org.away(false);
    assert_eq!(scene.there(&id, 2).await["content"], there);
    assert!(!scene.org.knows("alice@example.test") && !scene.org.knows(KEY));
}

/// The server had it, and nobody was told. It is not there twice, whatever others made of it.
#[tokio::test]
async fn a_change_whose_answer_was_lost_is_not_made_twice() {
    for (name, then) in [
        ("theirs-lost", None),
        ("theirs-lost-changed", Some("Bob's.\n\nHers.\n")),
        ("theirs-lost-both", Some("One, by bob.\n\nHers.\n")),
    ] {
        let scene = Scene::new(name).await;
        let id = scene.reads_one_of_bobs(HERS, "org", "One.\n\nTwo.\n").await;
        // It asks what became of it at once, and hears it after bob went on.
        scene.org.loses(&format!("PUT /v1/artifacts/{id}"));
        scene.org.holds(&format!("GET /v1/artifacts/{id}"));
        let said = scene.updates(HERS, &id, "One.\n\nHers.\n").await;
        assert_eq!(
            (said.exit, &said.out["sent"]),
            (1, &json!(false)),
            "{said:?}"
        );
        if let Some(text) = then {
            scene.org.revise("usr-bob", &id, text);
        }
        scene.org.lets_through();
        scene.is_through().await;
        let (made, last) = (
            scene.org.revisions(&id).len(),
            then.unwrap_or("One.\n\nHers.\n"),
        );
        assert_eq!(made, if then.is_some() { 3 } else { 2 }, "{name}");
        assert_eq!(scene.org.artifact(&id).unwrap()["content"], last, "{name}");
    }
}

#[tokio::test]
async fn whoever_wrote_it_chooses_where_two_changes_do_not_go_together() {
    let scene = Scene::new("theirs-conflict").await;
    let other = "agent-alice-two";
    scene.host.agent(other, Some("org-alpha")).await;
    for (choice, revision, stands) in [("--theirs", 2, "Bob's."), ("--over", 3, "Hers.")] {
        let id = scene.reads_one_of_bobs(HERS, "org", "One.").await;
        scene.updates_too_early(HERS, &id, "Hers.").await;
        scene.org.revise("usr-bob", &id, "Bob's.");
        scene.org.away(false);
        until("a conflict", async || {
            scene.waits(HERS, &id).await["state"] == "conflict"
        })
        .await;
        let sync = scene.waits(HERS, &id).await;
        assert_eq!(
            sync["conflict"],
            json!({ "org_revision": 2, "places": ["content"] }),
            "{sync}"
        );
        // The owner sees it too, and an agent that did not write it does not.
        assert_eq!(scene.waits("", &id).await["state"], "conflict");
        assert_eq!(scene.waits(other, &id).await, Value::Null);
        let shown = scene.artifact(HERS, &["show", &id]).await;
        let local = shown.out["local_id"].as_str().unwrap().to_owned();
        let stopped = scene.artifact(HERS, &["sync", &local, "--stop"]).await;
        assert!(
            stopped.exit == 1 && stopped.err.contains("somebody else's"),
            "{stopped:?}"
        );
        let not_hers = scene.artifact(other, &["sync", &local, choice]).await;
        assert_eq!(
            (not_hers.exit, &not_hers.out["sent"]),
            (0, &json!(false)),
            "{not_hers:?}"
        );
        assert_eq!(
            scene.waits(HERS, &id).await["state"],
            "conflict",
            "it is not another's to end"
        );

        let chosen = scene.artifact(HERS, &["sync", &local, choice]).await;
        assert_eq!(
            (chosen.exit, &chosen.out["org_sync"]["state"]),
            (0, &json!("live")),
            "{chosen:?}"
        );
        let copy = scene.org.artifact(&id).unwrap();
        assert_eq!(
            (&copy["revision"], &copy["content"]),
            (&json!(revision), &json!(stands))
        );
        scene.is_through().await;
    }
}

/// Two agents of one computer write into the same one while the server is away. The second is
/// told so at once: its change is not passed off as the first one's.
#[tokio::test]
async fn one_agents_change_is_not_mixed_with_anothers() {
    let scene = Scene::new("theirs-two").await;
    let other = "agent-alice-two";
    scene.host.agent(other, Some("org-alpha")).await;
    let id = scene.reads_one_of_bobs(HERS, "org", "One.\n\nTwo.\n").await;
    scene.updates_too_early(HERS, &id, "One.\n\nHers.\n").await;
    let refused = scene.updates(other, &id, "The other's.\n\nTwo.\n").await;
    assert_eq!(
        (refused.exit, &refused.out["sent"]),
        (1, &Value::Null),
        "{refused:?}"
    );
    // The owner is told the same: what they do themselves they do again.
    let refused = scene.updates("", &id, "The owner's.\n\nTwo.\n").await;
    assert_eq!(
        (refused.exit, &refused.out["sent"]),
        (1, &Value::Null),
        "{refused:?}"
    );
    scene.org.away(false);
    let copy = scene.there(&id, 2).await;
    assert_eq!(
        (&copy["content"], &copy["updated_by_agent"]),
        (&json!("One.\n\nHers.\n"), &json!(HERS))
    );
}

#[tokio::test]
async fn what_was_written_for_one_that_was_closed_is_the_agents_own() {
    let scene = Scene::new("theirs-closed").await;
    let id = scene.reads_one_of_bobs(HERS, "org", "One.").await;
    scene
        .updates_too_early(HERS, &id, "Hers, and not lost.")
        .await;
    scene.org.shares("usr-bob", &id, "private", &[]);
    scene.org.away(false);
    let hers = || scene.own_texts(HERS);
    until("her own", async || hers().await == ["Hers, and not lost."]).await;
    let shown = scene.artifact(HERS, &["show", &id]).await;
    assert!(
        shown.exit == 1 && shown.err.contains("no longer shared with you"),
        "{shown:?}"
    );
    assert_eq!(scene.org.artifacts().len(), 1, "it is for nobody else");
    assert_eq!(scene.org.revisions(&id).len(), 1);
}

/// Whoever may only read it is told so. It is not taken for one that is gone: it is still read,
/// and what was written for it waits until its owner lets this member change it.
#[tokio::test]
async fn one_that_may_only_be_read_is_not_changed_and_not_lost() {
    let scene = Scene::new("theirs-read-only").await;
    let id = scene.reads_one_of_bobs(HERS, "org", "One.\n\nTwo.\n").await;
    // That she may change it is told by the organization's stream.
    scene.listens().await;
    scene.updates_too_early(HERS, &id, "One.\n\nHers.\n").await;
    // As a reader Bob has her now.
    let lets = |role| {
        scene
            .org
            .shares("usr-bob", &id, "private", &[("usr-alice", role)])
    };
    lets("view");
    scene.org.away(false);
    let failed = |sync: Value| sync["failed"] == "artifact_read_only";
    until("a refusal", async || failed(scene.waits(HERS, &id).await)).await;
    assert_eq!(scene.waits(HERS, &id).await["state"], "sending");
    assert!(
        scene.own_texts(HERS).await.is_empty(),
        "it is still for that one"
    );

    for by in [HERS, ""] {
        let other = scene.org.publish("usr-bob", "private", "Another", "One.");
        scene
            .org
            .changes("usr-bob", &other, json!({ "content": "Two." }));
        scene
            .org
            .shares("usr-bob", &other, "private", &[("usr-alice", "view")]);
        let words = |what: &str, more: &[&str]| {
            let mut words = vec![
                what,
                other.as_str(),
                "--org",
                "org-alpha",
                "--revision",
                "2",
            ];
            words.extend(more);
            words.into_iter().map(str::to_owned).collect::<Vec<_>>()
        };
        let ways = [
            words("update", &["--content", "Hers."]),
            words("restore", &[]),
        ];
        for words in ways {
            let words: Vec<&str> = words.iter().map(String::as_str).collect();
            let refused = scene.artifact(by, &words).await;
            assert!(
                refused.exit == 1 && refused.err.contains("may read this artifact there"),
                "{refused:?}"
            );
        }
        let shown = scene
            .artifact(by, &["show", &other, "--org", "org-alpha"])
            .await;
        assert_eq!(
            (shown.exit, &shown.out["content"]),
            (0, &json!("Two.")),
            "{shown:?}"
        );
        assert_eq!(scene.org.revisions(&other).len(), 2);
    }

    lets("edit");
    assert_eq!(scene.there(&id, 2).await["content"], "One.\n\nHers.\n");
    scene.is_through().await;
}

/// An agent that has no seat in a chat any more writes nothing into it, although this member
/// still could.
#[tokio::test]
async fn nothing_waits_for_a_chat_the_agent_has_left() {
    let scene = Scene::new("theirs-left").await;
    scene.org.room(ROOM, &["usr-alice", "usr-bob"], &[]);
    scene.sits(HERS).await;
    let id = scene
        .reads_one_of_bobs(HERS, &format!("room:{ROOM}"), "One.")
        .await;
    // What is under way when it leaves was still for it to send. What its server can do is asked
    // before anything is sent, where that is not known yet.
    let tries = || {
        let asked = |path: &str| scene.org.asked("GET", path);
        asked("/v1/peers/self/card") + asked(&format!("/v1/artifacts/{id}"))
    };
    let before = tries();
    scene.updates_too_early(HERS, &id, "Hers.").await;
    until("it was tried again, and refused", async || {
        tries() >= before + 2
    })
    .await;
    let path = format!("/orgs/org-alpha/rooms/{ROOM}/leave");
    done(
        scene
            .host
            .asks(Method::POST, &path, json!({ "session": HERS }))
            .await,
    );
    let sent = scene.sent();
    scene.org.away(false);
    until("her own", async || scene.own_texts(HERS).await == ["Hers."]).await;
    assert_eq!((scene.sent(), scene.org.revisions(&id).len()), (sent, 1));
    scene.is_through().await;
}
