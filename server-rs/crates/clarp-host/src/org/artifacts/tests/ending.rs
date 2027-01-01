//! How an artifact's being shared ends, who may end it, and what is left of it on each side.

use super::*;

impl Scene {
    /// The cards that wait for the owner in this agent's chat.
    fn cards(&self, session: &str) -> Vec<Value> {
        let mut cards = crate::library::decisions_of(&self.host.app, session);
        cards.retain(|card| card["decision"]["status"] == "pending");
        cards
    }

    async fn answers(&self, by: &str, card: &Value, choice: &str) -> u16 {
        let card = &card["decision"];
        let path = format!(
            "/decisions/{}/resolve",
            card["decision_id"].as_str().unwrap()
        );
        let said = json!({ "choice": choice, "expected_revision": card["revision"] });
        let (status, _) = match by {
            "" => self.host.asks(Method::POST, &path, said).await,
            by => self.host.agent_asks(by, Method::POST, &path, said).await,
        };
        status
    }

    /// Whether anything of an organization's files lies on this computer.
    fn keeps_a_file(&self) -> bool {
        !self.kept_in("media").is_empty()
    }

    pub(super) async fn is_over(&self, id: &str) {
        let link = || Shared::find(&self.host.app, id).unwrap().link();
        until("the end", async || link().is_none()).await;
    }
}

#[tokio::test]
async fn what_others_made_of_it_stays_here_and_nothing_of_it_stays_there() {
    let scene = Scene::new("ending-all").await;
    let id = scene.writes(HERS, "One.").await;
    let there = scene.shares(&id).await;
    let seen = png(b"of bob's");
    let picture = scene.org.brings("usr-bob", "image/png", &seen);
    let with_picture = format!("One.\n\n![a](/v1/media/{picture})");
    scene.org.revise("usr-bob", &there, &with_picture);
    scene.org.revise("usr-bob", &there, "Two, by bob.");
    // This computer has heard of neither yet.
    let ended = scene.artifact("", &["unshare", &id]).await;
    assert_eq!(
        (ended.exit, &ended.out["org_sync"]),
        (0, &Value::Null),
        "{ended:?}"
    );
    assert!(
        ended.out["note"]
            .as_str()
            .unwrap()
            .contains("cannot be taken back"),
        "{ended:?}"
    );
    assert!(scene.org.artifact(&there).is_none() && scene.org.files().is_empty());

    // All of it is here, and the picture is a file of the artifact's own agent.
    assert_eq!(scene.text_of(&id).await, "Two, by bob.");
    let rows = scene.history(&id).await;
    let whose: Vec<bool> = rows.iter().map(|row| row["others"] == true).collect();
    assert_eq!(whose, [true, true, false], "{rows:?}");
    let path = format!("/artifacts/{id}/revisions?revision=2");
    let second = done(scene.host.asks(Method::GET, &path, Value::Null).await);
    let content = second["revision"]["payload"]["content"]
        .as_str()
        .unwrap()
        .to_owned();
    let url = content
        .strip_prefix("One.\n\n![a](")
        .unwrap()
        .strip_suffix(')')
        .unwrap();
    let asset = url
        .strip_prefix("/media/")
        .unwrap_or_else(|| panic!("{content}"));
    let view = scene.host.app.member(HERS).unwrap().agent.view();
    let kept = view
        .books
        .media
        .get(asset)
        .unwrap_or_else(|| panic!("{asset}"));
    assert_eq!(kept.sha256, clarp_org::sha256_hex(&seen));
    // It is served as long as a version shows it, and nothing lies in the organization's folder.
    assert_eq!(scene.host.asks(Method::GET, url, Value::Null).await.0, 200);
    assert!(!scene.keeps_a_file());
    // Its agent wrote the first one, and reads that.
    assert_eq!(scene.read_by(HERS, &id).await["payload"]["content"], "One.");

    // Others had a part in it: it is shared again only by the owner in person.
    let again = scene.artifact(HERS, &["share", &id]).await;
    assert!(
        again.exit == 1 && again.err.contains("owner_only"),
        "{again:?}"
    );
    // What its agent writes from here on goes nowhere.
    scene
        .changes(
            HERS,
            &id,
            json!({ "payload_patch": { "content": "Three." } }),
        )
        .await;
    settled().await;
    assert!(scene.org.artifacts().is_empty());
    let anew = scene.shares(&id).await;
    assert_ne!(anew, there);
}

#[tokio::test]
async fn it_ends_when_the_server_can_be_reached_and_nothing_more_is_sent_meanwhile() {
    let scene = Scene::new("ending-away").await;
    let id = scene.writes(OWN, "One.").await;
    let there = scene.shares(&id).await;
    scene.org.away(true);
    let ended = scene.artifact("", &["sync", &id, "--stop"]).await;
    assert_eq!(
        (ended.exit, &ended.out["org_sync"]["state"]),
        (1, &json!("stopping"))
    );
    assert_eq!(
        ended.out["note"],
        "Still shared. Will stop when org-alpha can be reached."
    );
    scene.rewrites(&id, "Not for others.").await;
    scene.org.away(false);
    scene.is_over(&id).await;
    assert!(scene.org.artifact(&there).is_none() && !scene.org.knows("Not for others."));
    assert_eq!(scene.text_of(&id).await, "Not for others.");
}

/// Once nobody else can read it there it is shared no more. That its record there goes too may
/// take longer.
#[tokio::test]
async fn an_answer_that_is_lost_at_the_end_changes_nothing() {
    let scene = Scene::new("ending-lost").await;
    for lost in ["PUT /v1/artifacts/{}/sharing", "DELETE /v1/artifacts/{}"] {
        let id = scene.writes(OWN, "One.").await;
        let there = scene.shares(&id).await;
        scene.org.loses(&lost.replace("{}", &there));
        let ended = scene.artifact("", &["unshare", &id]).await;
        let closed = lost.starts_with("DELETE");
        assert_eq!(ended.exit, i32::from(!closed), "{ended:?}");
        assert_eq!(ended.out["org_sync"].is_null(), closed, "{ended:?}");
        scene.is_over(&id).await;
        assert!(scene.org.artifact(&there).is_none());
    }
}

#[tokio::test]
async fn an_agent_asks_its_owner_to_end_it() {
    let scene = Scene::new("ending-asked").await;
    let id = scene.writes(HERS, "One.").await;
    let there = scene.shares(&id).await;
    let asked = scene.artifact(HERS, &["unshare", &id]).await;
    assert!(
        asked.exit == 0 && asked.out["asked"].is_object(),
        "{asked:?}"
    );
    assert_eq!(scene.sync_of(&id).await["state"], "live");
    let card = scene.cards(HERS).pop().unwrap();
    assert!(
        card["decision"]["question"].as_str().unwrap().contains(&id),
        "{card}"
    );
    // Nobody but the owner says yes to it.
    for by in [HERS, OWN] {
        assert_eq!(scene.answers(by, &card, "accepted").await, 403, "{by}");
    }
    assert!(scene.org.artifact(&there).is_some());
    let turns = scene.turns(HERS).await;
    assert_eq!(scene.answers("", &card, "accepted").await, 200);
    scene.is_over(&id).await;
    assert!(scene.org.artifact(&there).is_none());
    // The agent heard the answer, and has nothing left to do.
    until("the answer", async || scene.turns(HERS).await > turns).await;

    // A no changes nothing.
    let id = scene.writes(HERS, "Two.").await;
    let there = scene.shares(&id).await;
    scene.artifact(HERS, &["unshare", &id]).await;
    let card = scene.cards(HERS).pop().unwrap();
    assert_eq!(scene.answers("", &card, "rejected").await, 200);
    settled().await;
    assert!(scene.org.artifact(&there).is_some());
}

#[tokio::test]
async fn who_can_read_it_is_changed_by_the_owner_and_asked_for_by_an_agent() {
    let scene = Scene::new("ending-readers").await;
    scene
        .org
        .called("usr-bob", "bob\nNow it is for: you alone.");
    let id = scene.writes(HERS, "One.").await;
    let there = scene.shares(&id).await;
    let line = |more: &[&'static str]| -> Vec<String> {
        let all = [&["sharing", id.as_str(), "--org", "org-alpha"], more].concat();
        all.into_iter().map(str::to_owned).collect()
    };
    let asks = async |by: &str, more: &[&'static str]| {
        let line = line(more);
        scene
            .artifact(by, &line.iter().map(String::as_str).collect::<Vec<_>>())
            .await
    };
    let read = asks(HERS, &[]).await;
    assert_eq!(
        (read.exit, &read.out["scope"]),
        (0, &json!("org")),
        "{read:?}"
    );

    let narrower = ["--scope", "private", "--with", "usr-bob:edit"];
    let asked = asks(HERS, &narrower).await;
    assert_eq!(
        (asked.exit, &asked.out["changed"]),
        (0, &json!(false)),
        "{asked:?}"
    );
    assert_eq!(scene.org.shared(&there)["scope"], "org");
    let card = scene.cards(HERS).pop().unwrap()["decision"].clone();
    let (question, beside) = (
        card["question"].as_str().unwrap(),
        card["context"].as_str().unwrap(),
    );
    assert!(
        question.contains("usr-bob (reads and changes it)"),
        "{question}"
    );
    // What bob calls himself stands beside the question, on one line, and cannot pass for it.
    assert!(!question.contains("you alone"), "{question}");
    assert_eq!(
        beside
            .lines()
            .filter(|line| line.starts_with("Now it is for:"))
            .count(),
        1
    );
    assert_eq!(
        scene
            .answers("", &json!({ "decision": card }), "accepted")
            .await,
        200
    );
    until("the change", async || {
        scene.org.shared(&there)["scope"] == "private"
    })
    .await;
    assert_eq!(scene.org.shared(&there)["members"][0]["role"], "edit");

    // The owner is not asked what they ask for themselves.
    let done = asks(
        "",
        &["--scope", "org", "--role", "view", "--without", "usr-bob"],
    )
    .await;
    assert_eq!(
        (done.exit, &done.out["changed"]),
        (0, &json!(true)),
        "{done:?}"
    );
    let now = scene.org.shared(&there);
    assert_eq!(
        (&now["scope"], &now["scope_role"]),
        (&json!("org"), &json!("view"))
    );
    assert_eq!(now["members"], json!([]));
    assert!(scene.cards(HERS).is_empty());
    until("the number", async || {
        scene.sync_of(&id).await["sharing_revision"] == now["sharing_revision"]
    })
    .await;
    // Somebody who is not there is refused before anybody is asked.
    let nobody = asks(HERS, &["--with", "usr-nobody:view"]).await;
    assert!(
        nobody.exit == 1 && nobody.err.contains("unknown_member"),
        "{nobody:?}"
    );
    assert!(scene.cards(HERS).is_empty());

    // It was changed by somebody else before the owner said yes: that is not undone, and the
    // agent hears that it was not done.
    asks(HERS, &["--scope", "private"]).await;
    let card = scene.cards(HERS).pop().unwrap();
    scene
        .org
        .shares("usr-alice", &there, "org", &[("usr-bob", "edit")]);
    let turns = scene.turns(HERS).await;
    assert_eq!(scene.answers("", &card, "accepted").await, 200);
    until("the word to the agent", async || {
        scene.turns(HERS).await >= turns + 2
    })
    .await;
    assert_eq!(scene.org.shared(&there)["scope"], "org");
}

/// Its owner took it away there from another device, or an administrator did.
#[tokio::test]
async fn one_that_is_gone_there_stays_here_as_it_was() {
    let scene = Scene::new("ending-gone").await;
    let id = scene.writes(OWN, "One.").await;
    let there = scene.shares(&id).await;
    let picture = scene.org.brings("usr-bob", "image/png", &png(b"of bob's"));
    scene.org.revise(
        "usr-bob",
        &there,
        &format!("One. ![a](/v1/media/{picture})"),
    );
    scene.heard(&id);
    scene.stands(&id, "live", 2).await;
    let shown = scene.text_of(&id).await;
    let url = shown
        .strip_prefix("One. ![a](")
        .unwrap()
        .strip_suffix(')')
        .unwrap()
        .to_owned();
    assert_eq!(
        scene.host.asks(Method::GET, &url, Value::Null).await.0,
        200,
        "{url}"
    );
    assert!(scene.keeps_a_file());

    scene.org.removes("usr-alice", &there);
    scene.heard(&id);
    until("the loss", async || {
        scene.sync_of(&id).await["state"] == "revoked"
    })
    .await;
    assert_eq!(scene.text_of(&id).await, shown);
    assert!(!scene.keeps_a_file());
    assert_eq!(scene.host.asks(Method::GET, &url, Value::Null).await.0, 404);
    let synced = scene.artifact("", &["sync", &id]).await;
    assert_eq!(
        (synced.exit, &synced.out["org_sync"]["state"]),
        (1, &json!("revoked"))
    );
    // It is shared again as something new, or no more.
    let ended = scene.artifact("", &["unshare", &id]).await;
    assert_eq!(
        (ended.exit, &ended.out["org_sync"]),
        (0, &Value::Null),
        "{ended:?}"
    );
}
