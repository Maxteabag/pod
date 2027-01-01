//! What an owner is told when an agent asks that others can read an artifact: which one it is, and
//! whom a yes lets in. What somebody has read cannot be taken back.

use super::*;

impl Scene {
    /// An agent asks for other readers. Answers the card that its owner is shown, and the words on
    /// it in both languages.
    async fn asks_for_readers(&self, id: &str, more: &[&str]) -> (Value, [String; 2]) {
        let line = [&["sharing", id, "--org", "org-alpha"], more].concat();
        let asked = self.artifact(HERS, &line).await;
        assert_eq!(
            (asked.exit, &asked.out["changed"]),
            (0, &json!(false)),
            "{asked:?}"
        );
        let card = self.cards(HERS).pop().unwrap();
        let said = &card["decision"]["said"];
        let words = ["en", "nb"].map(|language| {
            let part = |part: &str| said[part][language].as_str().unwrap().to_owned();
            ["title", "question", "context"].map(part).join("\n")
        });
        (card, words)
    }
}

/// One that its owner shared from another computer of theirs is called what it is called there. One
/// that nobody can name is not asked about.
#[tokio::test]
async fn a_card_says_which_artifact_it_is_about_also_where_that_is_not_on_this_computer() {
    let scene = Scene::new("readers-which").await;
    let there = scene.org.publish("usr-alice", "private", "Wages", "One.");
    let asks = ["--scope", "org", "--role", "view"];
    let (card, [en, nb]) = scene.asks_for_readers(&there, &asks).await;
    assert!(
        en.starts_with(
            "Change who can read “Wages”?\nagent-alice asks that “Wages” in Organization alpha is \
             for: everybody in Organization alpha (can read it)."
        ),
        "{en}"
    );
    assert!(
        nb.starts_with("Endre hvem som kan lese «Wages»?\nagent-alice ber om at «Wages» i "),
        "{nb}"
    );
    assert_eq!(card["decision"]["said"]["params"]["artifact"], "Wages");

    // It was changed by somebody else before the owner said yes, so nothing comes of that. They
    // are told of it by the same name.
    scene
        .org
        .shares("usr-alice", &there, "private", &[("usr-bob", "view")]);
    assert_eq!(scene.answers("", &card, "accepted").await, 200);
    let line = "You said yes to changing who can read “Wages”, but it was not done.";
    until("the line", async || {
        let lines = scene.host.lines(HERS).await;
        lines.iter().any(|(text, _)| text == line)
    })
    .await;

    let nameless = scene.org.publish("usr-alice", "private", " ", "One.");
    let line = ["sharing", &nameless, "--org", "org-alpha", "--scope", "org"];
    let asked = scene.artifact(HERS, &line).await;
    assert!(
        asked.exit == 1 && asked.err.contains("title_unknown"),
        "{asked:?}"
    );
    assert!(scene.cards(HERS).is_empty());
    assert_eq!(scene.org.shared(&nameless)["scope"], "private");
}

/// Anybody may call themselves what somebody else is called. The owner sees who it is by the
/// address each was let in by, and no agent does.
#[tokio::test]
async fn somebody_who_goes_by_the_name_of_another_is_told_apart() {
    let scene = Scene::new("readers-whom").await;
    scene.org.person("carol", "member");
    for person in ["usr-carol", "usr-bob"] {
        scene.org.called(person, "Carol");
    }
    let id = scene.writes(HERS, "One.").await;
    scene.shares(&id).await;
    for person in ["carol", "bob"] {
        let with = format!("usr-{person}:edit");
        let asks = ["--scope", "private", "--with", &with];
        let (card, [en, nb]) = scene.asks_for_readers(&id, &asks).await;
        let lets_in = format!("is for: “Carol” {person}@example.test (can read and change it).");
        assert!(en.contains(&lets_in), "{en}");
        let lets_in = format!("for: «Carol» {person}@example.test (kan lese og endre).");
        assert!(nb.contains(&lets_in), "{nb}");
        let one = format!("/artifacts/{}", card["artifact_id"].as_str().unwrap());
        for way in [
            one.as_str(),
            "/artifacts?type=decision",
            "/artifacts?search=asks+that",
            "/attention?decision_format=2",
        ] {
            let shown = scene.host.asks(Method::GET, way, Value::Null).await;
            let shown = done(shown).to_string();
            let address = format!("{person}@example.test");
            assert!(shown.contains(&address), "{way}: {shown}");
            let read = scene
                .host
                .agent_asks(HERS, Method::GET, way, Value::Null)
                .await;
            let read = done(read).to_string();
            assert!(read.contains(&format!("usr-{person} (")), "{way}: {read}");
            for theirs in ["example.test", "“Carol”", "«Carol»"] {
                assert!(!read.contains(theirs), "{way}: {read}");
            }
        }
        // Words that stand only on its owner's side find nothing for an agent.
        let search = format!("/artifacts?search={person}@example.test");
        let found = scene
            .host
            .agent_asks(HERS, Method::GET, &search, Value::Null)
            .await;
        assert_eq!(done(found)["artifacts"], json!([]));
        assert_eq!(scene.answers("", &card, "rejected").await, 200);
    }
    until("the agent to hear of it", async || {
        scene.host.told(HERS).await.contains("usr-bob")
    })
    .await;
    let told = scene.host.told(HERS).await;
    assert!(!told.contains("example.test"), "{told}");
}

/// Somebody else gave it another name there. The card calls it what its owner sees it called.
#[tokio::test]
async fn a_card_calls_an_artifact_what_its_owner_sees_it_called() {
    let scene = Scene::new("readers-renamed").await;
    let id = scene.writes(HERS, "One.").await;
    let there = scene.shares(&id).await;
    scene
        .org
        .changes("usr-bob", &there, json!({ "title": "Wages" }));
    scene.heard(&id);
    until("the new name", async || {
        scene.shown(&id).await["title"] == "Wages"
    })
    .await;
    let asks = ["--scope", "org", "--role", "view"];
    let (card, [en, nb]) = scene.asks_for_readers(&id, &asks).await;
    assert!(en.starts_with("Change who can read “Wages”?"), "{en}");
    assert!(nb.starts_with("Endre hvem som kan lese «Wages»?"), "{nb}");
    assert_eq!(scene.answers("", &card, "rejected").await, 200);

    let ends = scene.artifact(HERS, &["unshare", &id]).await;
    assert_eq!(ends.exit, 0, "{ends:?}");
    let card = scene.cards(HERS).pop().unwrap();
    assert_eq!(card["title"], "Stop sharing “Wages”?");
}
