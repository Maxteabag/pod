//! An artifact of Alice's agent that `org-alpha` has too: it follows her changes, and nobody's
//! work there is written over unseen.

use super::*;

/// Something that must not leave a computer, and what stands there instead.
const TOKEN: &str = "ghp_1234567890abcdefghij";
const TAKEN_OUT: &str = "[REDACTED:GITHUB_TOKEN]";

impl Together {
    /// What the organization has under this id, once it is at this revision.
    fn there(&self, id: &str, revision: u64) -> Value {
        let copy = || self.alpha.artifact(id).unwrap();
        wait_for(&format!("revision {revision} there"), || {
            copy()["revision"] == revision
        });
        copy()
    }
}

impl Computer {
    /// Alice's agent writes its document anew.
    fn rewrites(&self, id: &str, content: &str) {
        let change = json!({ "content": content }).to_string();
        let update = ["pod-agent-artifacts", "update", id, "active", &change];
        self.run("agent-alice", &update).done();
    }

    /// Where the document is shared, as the app is told.
    fn shared(&self, id: &str) -> Value {
        self.host().get(&format!("/artifacts/{id}"))["artifact"]["org_sync"].clone()
    }
}

/// `pod-admin org artifact` with these words.
fn org<'a>(rest: &[&'a str]) -> Vec<&'a str> {
    [&["pod-admin", "org", "artifact"], rest].concat()
}

#[test]
fn a_shared_artifact_follows_its_makers_changes_and_no_ones_work_is_lost() {
    let mut both = Together::new("artifacts");
    let content = json!({ "content": format!("# Plan\n\nThe token: {TOKEN}") }).to_string();
    let publish = ["agent-alice", "document", "The plan", "", &content];
    let publish = [&["pod-agent-artifacts", "create"], &publish[..]].concat();
    let made = both.alice.run("agent-alice", &publish).done();
    let id = made["artifact_id"]
        .as_str()
        .unwrap_or_else(|| panic!("{made}"))
        .to_string();

    // Its maker shares it, by command, with the organization it works for.
    let share = ["pod-admin", "org", "artifact", "share", &id];
    let shared = both.alice.run("agent-alice", &share).done();
    let sync = &shared["org_sync"];
    assert_eq!(
        (&sync["org_id"], &sync["auto_push"]),
        (&json!(ALPHA), &json!(true)),
        "{shared}"
    );
    let there = sync["org_artifact_id"].as_str().unwrap().to_string();
    assert_eq!(
        both.there(&there, 1)["content"],
        format!("# Plan\n\nThe token: {TAKEN_OUT}")
    );

    // Each change follows by itself, on this Host and on one that was started again.
    both.alice.rewrites(&id, &format!("# Plan 2 {TOKEN}"));
    assert_eq!(
        both.there(&there, 2)["content"],
        format!("# Plan 2 {TAKEN_OUT}")
    );
    wait_for("the push to be written down", || {
        both.alice.shared(&id)["last_pushed_revision"] == 2
    });
    both.alice.restarts();
    both.alice.rewrites(&id, "# Plan 3");
    assert_eq!(both.there(&there, 3)["content"], "# Plan 3");
    wait_for("the push to be written down", || {
        both.alice.shared(&id)["last_pushed_revision"] == 3
    });

    // Bob's agent finds it, reads it, and writes in it on top of what it read.
    let bob = &both.bob;
    let listed = bob
        .run("agent-bob", &org(&["list", "--query", "plan"]))
        .done();
    assert!(listed.to_string().contains(&there), "{listed}");
    let shown = bob.run("agent-bob", &org(&["show", &there])).done();
    assert!(shown.to_string().contains("# Plan 3"), "{shown}");
    let writes = |revision: &str| {
        let update = [
            "update",
            &there,
            "--revision",
            revision,
            "--content",
            "# Bob's plan",
        ];
        bob.run("agent-bob", &org(&update))
    };
    let stale = writes("2");
    assert!(stale.refused("revision_conflict"), "{stale:?}");
    writes("3").done();
    assert_eq!(both.there(&there, 4)["content"], "# Bob's plan");

    // Alice's next change does not write over his. She is told, and decides.
    both.alice.rewrites(&id, "# Plan 4");
    wait_for("the conflict", || {
        both.alice.shared(&id)["conflict"].is_object()
    });
    assert_eq!(both.there(&there, 4)["content"], "# Bob's plan");
    let sync = |more: &[&str]| both.alice.org(&[&["artifact", "sync", &id], more].concat());
    let again = sync(&[]);
    assert!(again.refused("revision_conflict"), "{again:?}");
    sync(&["--over"]).done();
    assert_eq!(both.there(&there, 5)["content"], "# Plan 4");
    let kept = bob.run("agent-bob", &org(&["revisions", &there])).done();
    assert!(
        kept.to_string().matches("\"revision\"").count() >= 5,
        "{kept}"
    );
    both.alice.rewrites(&id, "# Plan 5");
    assert_eq!(both.there(&there, 6)["content"], "# Plan 5");

    // She stops: the organization keeps what it has, and hears no more of it.
    sync(&["--stop"]).done();
    both.alice.rewrites(&id, "# Hers alone");
    assert_eq!(both.alice.shared(&id), Value::Null);
    assert_eq!(both.there(&there, 6)["content"], "# Plan 5");
    assert!(!both.alpha.knows(TOKEN) && !both.alpha.knows("# Hers alone"));
}
