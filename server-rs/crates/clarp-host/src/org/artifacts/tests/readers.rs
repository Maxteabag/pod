//! What an owner is told when an agent asks that others can read an artifact: which one it is, and
//! whom a yes lets in. What somebody has read cannot be taken back.

use clarp_kernel::artifacts::decisions::ByName;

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

    /// What the apps were told when this card was asked. A phone is told the same.
    fn notified(&self, card: &Value) -> Value {
        let (told, _) = self.host.app.hub.subscribe(None);
        let told = told.iter().map(|event| serde_json::from_str(&event.json));
        let asked = &card["decision"]["decision_id"];
        let mut told = told.map(Result::<Value, _>::unwrap);
        told.find(|event| event["type"] == "user-notification" && event["decision_id"] == *asked)
            .unwrap()
    }

    /// The same as it is kept with the card, for a phone that hears of it later.
    fn kept_by_name(&self, card: &Value) -> Option<ByName> {
        let view = self.host.app.member(HERS).unwrap().agent.view();
        let asked = card["decision"]["decision_id"].as_str().unwrap();
        let card = view.books.artifacts.of_decision(asked).unwrap();
        card.decision.as_ref().unwrap().told_by_name()
    }

    /// What was asked with this card, as an app has it with the message that told the agent of the
    /// answer.
    async fn stays_with_the_answer(&self, card: &Value) -> Value {
        let asked = card["decision"]["decision_id"].as_str().unwrap();
        let told = format!("u-decision-{asked}");
        let row = async || {
            let log = self.host.log(HERS).await;
            log.into_iter().find(|row| row["id"] == *told)
        };
        until("the agent to be told of the answer", async || {
            row().await.is_some()
        })
        .await;
        let row = row().await.unwrap();
        assert!(row["text"].as_str().unwrap().contains("usr-"), "{row}");
        row["said"].clone()
    }
}

/// It names nobody, and tells how nobody is reached.
fn goes_by_the_ids(read: &Value) {
    let read = read.to_string();
    for theirs in ["example.test", "“", "«"] {
        assert!(!read.contains(theirs), "{read}");
    }
    assert!(read.contains("usr-bob (reads and changes it)"), "{read}");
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

/// A notification goes through the service of a phone's maker: it names people, and never tells how
/// somebody is reached. Nobody is named there by a name that two of them have.
#[tokio::test]
async fn a_notification_names_people_and_tells_no_address() {
    let scene = Scene::new("readers-notified").await;
    for (person, name) in [("carol", "Carol"), ("dave", "carol"), ("erin", "Erin")] {
        scene.org.person(person, "member");
        scene.org.called(&format!("usr-{person}"), name);
    }
    let id = scene.writes(HERS, "One.").await;
    scene.shares(&id).await;
    for (person, called) in [("carol", "a colleague"), ("erin", "“Erin”")] {
        let with = format!("usr-{person}:edit");
        let asks = ["--scope", "private", "--with", &with];
        let (card, [en, _]) = scene.asks_for_readers(&id, &asks).await;
        assert!(en.contains(&format!("{person}@example.test")), "{en}");
        let told = scene.notified(&card);
        let asked = told["preview"].as_str().unwrap();
        let whom = format!(" is for: {called} (can read and change it).");
        assert!(asked.ends_with(&whom), "{told}");
        assert!(!told.to_string().contains("example.test"), "{told}");
        // Who that is for sure stands on the card alone, so nobody says yes without opening it.
        let answers = (&told["options"], &told["response_type"]);
        assert_eq!(answers, (&Value::Null, &json!("")), "{told}");
        let kept = scene.kept_by_name(&card).unwrap();
        assert_eq!(kept.question.en, asked);
        assert!(!card.to_string().contains("by_name"), "{card}");
        assert_eq!(scene.answers("", &card, "rejected").await, 200);
        let stays = scene.stays_with_the_answer(&card).await;
        assert_eq!(stays["question"]["en"], asked);
        let said = &card["decision"]["said"];
        assert_eq!(
            (&stays["title"], &stays["key"]),
            (&said["title"], &said["key"])
        );
        assert!(!stays.to_string().contains("example.test"), "{stays}");
    }

    // One that says there all that its card asks is answered there.
    let ends = scene.artifact(HERS, &["unshare", &id]).await;
    assert_eq!(ends.exit, 0, "{ends:?}");
    let told = scene.notified(&scene.cards(HERS).pop().unwrap());
    let answers = told["options"].as_array().unwrap().iter();
    let answers: Vec<&Value> = answers.map(|answer| &answer["label"]).collect();
    assert_eq!(answers, ["Stop sharing", "Keep sharing"], "{told}");
}

/// Whoever does something with a card is answered with the card as they read it: its owner with the
/// names and addresses, and an agent with the ids.
#[tokio::test]
async fn what_is_done_with_a_card_is_answered_by_who_did_it() {
    let scene = Scene::new("readers-answered").await;
    let id = scene.writes(HERS, "One.").await;
    scene.shares(&id).await;
    let asks = ["--scope", "private", "--with", "usr-bob:edit"];
    let (card, _) = scene.asks_for_readers(&id, &asks).await;
    let asked = card["decision"]["decision_id"].as_str().unwrap();
    let artifact = card["artifact_id"].as_str().unwrap();
    let mut revision = String::new();
    for (act, body) in [
        (
            format!("/decisions/{asked}/snooze"),
            json!({ "duration_secs": 60 }),
        ),
        (
            format!("/artifacts/{artifact}/pin"),
            json!({ "pinned": true }),
        ),
    ] {
        let said = scene.host.asks(Method::POST, &act, body.clone()).await;
        let said = done(said)["artifact"].to_string();
        assert!(said.contains("“Bob” bob@example.test"), "{act}: {said}");
        let said = scene.host.agent_asks(HERS, Method::POST, &act, body).await;
        let said = &done(said)["artifact"];
        goes_by_the_ids(said);
        revision = said["decision"]["revision"].to_string();
    }
    // Another agent that works there may say no for them, and one of the owner's alone may not.
    let no = r#"{"choice": "rejected"}"#;
    let another = scene.host.agent("agent-alice-two", Some("org-alpha")).await;
    let on_behalf = async |agent: &str| {
        let line = ["answer-on-behalf", agent, asked, &revision, no];
        scene.host.tool(agent, "pod-agent-artifacts", &line).await
    };
    let refused = on_behalf(OWN).await;
    assert_eq!(refused.exit, 77, "{refused:?}");
    let said = on_behalf(&another.session).await;
    assert_eq!(said.exit, 0, "{said:?}");
    goes_by_the_ids(&said.out);

    let (card, _) = scene.asks_for_readers(&id, &asks).await;
    let asked = card["decision"]["decision_id"].as_str().unwrap();
    let line = ["withdraw", HERS, asked];
    let said = scene.host.tool(HERS, "pod-agent-artifacts", &line).await;
    assert_eq!(said.exit, 0, "{said:?}");
    goes_by_the_ids(&said.out);
}

/// The command agents read cards with answers its owner, who types it, with what an app shows them.
#[tokio::test]
async fn the_artifact_tool_names_people_to_its_owner_alone() {
    let scene = Scene::new("readers-typed").await;
    let id = scene.writes(HERS, "One.").await;
    scene.shares(&id).await;
    let asks = ["--scope", "private", "--with", "usr-bob:edit"];
    scene.asks_for_readers(&id, &asks).await;
    for line in [&["attention", "--session", HERS][..], &["list", HERS]] {
        let typed = scene.host.tool("", "pod-agent-artifacts", line).await;
        assert!(typed.said.contains("“Bob” bob@example.test"), "{typed:?}");
        let read = scene.host.tool(HERS, "pod-agent-artifacts", line).await;
        assert_eq!((typed.exit, read.exit), (0, 0), "{read:?}");
        goes_by_the_ids(&read.out);
    }
}
