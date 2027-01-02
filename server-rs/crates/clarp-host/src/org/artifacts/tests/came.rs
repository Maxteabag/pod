//! What somebody sent its owner by a link, and they share with an organization. It is in no agent's
//! chat, and is kept together with the organization's as anything else is.

use clarp_kernel::artifacts::{FromOutside, New};

use super::*;
use crate::library;
use crate::org::artifacts::holders;

impl Scene {
    /// Something that came by a link. Answers its id.
    pub(super) async fn receives(&self, content: &str) -> String {
        let app = &self.host.app;
        let holder = app.fleet.ensure_received().await.unwrap().unwrap();
        let library = library::libraries::ensure_received(app, &holder.record.agent_id);
        assert!(library.await.is_ok());
        let id = format!("artifact-{}", crate::ids::hex(12));
        let came = New {
            artifact_id: id.clone(),
            library_id: Some(library::libraries::RECEIVED.to_owned()),
            kind: "document".to_owned(),
            title: "The plan".to_owned(),
            status: "ready".to_owned(),
            payload: Some(json!({ "content": content })),
            from_outside: Some(Box::new(FromOutside {
                name: "Carol".to_owned(),
                sent_at: 1,
                received_at: 2,
                page: None,
            })),
            ..New::default()
        };
        assert!(library::file_received(&holder, came).await.is_ok());
        id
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
