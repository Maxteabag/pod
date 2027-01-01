//! The list of everything an organization has. It may be a long one: then it is read in parts, and
//! where that cannot be done, what happens there is heard all the same.

use std::time::Duration;

use super::*;

/// Where this Host asks for what is told by itself.
const STREAM: &str = "/v1/events";

impl Scene {
    /// Bob publishes more than any answer of a server's holds.
    fn bob_fills_it(&self) {
        let rows = "x".repeat(1_000_000);
        for number in 0..17 {
            let table = json!({
                "title": format!("Table {number}"), "content": "A table.", "scope": "org",
                "content_type": "text/markdown", "artifact_kind": "document",
                "payload": { "content": "A table.", "rows": rows },
            });
            self.org.publishes("usr-bob", table);
        }
    }

    /// A picture of bob's that this Host has fetched for its agent. Answers its artifact.
    pub(super) async fn has_a_picture(&self) -> String {
        let file = self.org.brings("usr-bob", "image/png", &png(b"of bob's"));
        let text = format!("![a](/v1/media/{file})");
        let id = self.org.publish("usr-bob", "org", "A picture", &text);
        let path = format!("/orgs/org-alpha/artifacts/{id}/media/{file}");
        let fetched = self
            .host
            .agent_asks(HERS, Method::GET, &path, Value::Null)
            .await;
        assert_eq!(
            (fetched.0, self.kept_in("media")),
            (200, vec![file]),
            "{fetched:?}"
        );
        id
    }

    async fn is_without_the_picture(&self) {
        until("the picture to be gone", async || {
            self.kept_in("media").is_empty()
        })
        .await;
    }
}

/// What happened before this Host listened is on no stream. It is on the list, however long that
/// is, and everything on it is there once.
#[tokio::test]
async fn a_long_list_is_read_in_parts() {
    for (name, rows) in [("listed-full", 200), ("listed-short", 3)] {
        let scene = Scene::new(name).await;
        scene.org.pages_of(rows);
        let id = scene.writes(HERS, "One.").await;
        let there = scene.shares(&id).await;
        let picture = scene.has_a_picture().await;
        scene.bob_fills_it();
        scene.org.revise("usr-bob", &there, "Two, by bob.");
        scene.org.shares("usr-bob", &picture, "private", &[]);
        scene.listens().await;
        scene.comes(&id, "Two, by bob.").await;
        scene.is_without_the_picture().await;

        let listed = scene.artifact(HERS, &["list"]).await;
        assert_eq!(listed.exit, 0, "{listed:?}");
        let mut names: Vec<&str> = listed.out["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["title"].as_str().unwrap())
            .collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), 18, "{names:?}");
        assert_eq!(listed.out["artifacts"].as_array().unwrap().len(), 18);
        // What she shares for the first time is looked for on that list too.
        let other = scene.writes(HERS, "Three.").await;
        scene.shares(&other).await;
        let pulled = scene.host.admin(HERS, &["org", "pull", "--all"]).await;
        assert_eq!(pulled.exit, 0, "{pulled:?}");
        assert_eq!(pulled.out["changed"].as_array().unwrap().len(), 19);
        assert_eq!(scene.org.asked("GET", STREAM), 1, "{name}");
    }
}

/// An older server tells it in one answer, and nobody reads one as long as this. What happens there
/// is heard, what is known here of its artifacts is looked at one by one, and whoever asks for
/// something that needs the list is told that it is the list.
#[tokio::test]
async fn what_happens_is_heard_where_the_list_cannot_be_read() {
    let scene = Scene::new("listed-not").await;
    scene.org.before_pages(true);
    let id = scene.writes(HERS, "One.").await;
    let there = scene.shares(&id).await;
    let picture = scene.has_a_picture().await;
    scene.bob_fills_it();
    scene.org.revise("usr-bob", &there, "Two, by bob.");
    scene.org.shares("usr-bob", &picture, "private", &[]);
    scene.listens().await;
    scene.comes(&id, "Two, by bob.").await;
    scene.is_without_the_picture().await;
    scene.org.revise("usr-bob", &there, "Three, by bob.");
    scene.comes(&id, "Three, by bob.").await;

    let other = scene.writes(HERS, "Hers.").await;
    let shared = scene
        .artifact("", &["share", &other, "--org", "org-alpha"])
        .await;
    assert_eq!(
        (shared.exit, &shared.out["org_sync"]["state"]),
        (1, &json!("sending")),
        "{shared:?}"
    );
    let note = shared.out["note"].as_str().unwrap();
    assert!(
        note.starts_with("Not sent yet.")
            && note.contains("The list")
            && !note.contains("can be reached"),
        "{note}"
    );
    let listed = scene.artifact(HERS, &["list"]).await;
    assert!(
        listed.exit == 1 && listed.err.contains("The list"),
        "{listed:?}"
    );
    // It does not begin anew over that again and again.
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(scene.org.asked("GET", STREAM), 1);
    assert!(!scene.org.knows("Hers."));

    // Once the server tells it in parts, what waited gets there.
    scene.org.before_pages(false);
    scene.org.cut();
    until("hers to be there", async || scene.org.knows("Hers.")).await;
}
