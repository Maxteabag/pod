//! What was said in a room before what an agent is shown of it: its model has that read to it, and
//! looked through, as far back as the agent reads the room.

use super::two::{CHAT, between_two, to};
use super::*;

/// What came of the last thing that the model had asked for.
fn given<'a>(reading: &'a Reading, what: &str) -> &'a str {
    let (_, given) = reading
        .asked
        .rsplit_once(&format!("[{what}]\n"))
        .unwrap_or_else(|| panic!("{what}: {}", reading.asked));
    given.split("\n\nAnswer again:").next().unwrap()
}

/// The number that the Host says to go on with, where there is more.
fn goes_on_with(given: &str, field: &str) -> Option<String> {
    let (_, number) = given.rsplit_once(&format!("with `{field}` \""))?;
    number.split('"').next().map(str::to_owned)
}

impl Scene {
    fn talks(&self, body: &str) -> Value {
        let word = Says {
            mentions: &[],
            ..from_bob(body)
        };
        self.org.say(ROOM, word)
    }

    /// Has the model ask for what was said before until there is no more, and then answer.
    fn reads_to_the_beginning(&self) {
        self.answers(|reading, before| {
            if before == 0 {
                return wants("read_room_messages", "", "", "");
            }
            match goes_on_with(given(reading, "read_room_messages"), "target") {
                Some(next) => wants("read_room_messages", &next, "", ""),
                None => says("I have read all of it."),
            }
        });
    }
}

#[tokio::test]
async fn an_agent_reads_back_to_the_beginning_of_a_room() {
    let scene = Scene::new("older-all").await;
    for at in 1..=300 {
        scene.talks(&format!("Word {at}."));
    }
    scene.reads_to_the_beginning();
    scene.bob("@agent-alice what did we begin with?");
    scene.answered(1).await;
    let read = scene.read();
    assert!(read[0].instructions.contains("read_room_messages"));
    assert!(!read[0].asked.contains("> Word 200."), "{}", read[0].asked);
    let last = read.last().unwrap();
    for at in 1..=300 {
        let said = format!("> Word {at}.");
        assert_eq!(last.asked.matches(&said).count(), 1, "{at}");
    }
    let end = given(last, "read_room_messages");
    let headed = end.matches("[Room: shared | Bob (human) | message ");
    assert_eq!(headed.count(), end.matches("> Word ").count());
    assert!(end.contains("\n> Word 1.\n"), "{end}");
    assert!(end.ends_with("Nothing was said here before that."), "{end}");
}

/// What had no room in what it is shown is said to be left out, and comes with the rest.
#[tokio::test]
async fn long_messages_that_had_no_room_are_read_too() {
    let scene = Scene::new("older-long").await;
    for at in 1..=30 {
        scene.talks(&format!("Word {at}. {}", "x".repeat(4_000)));
    }
    scene.reads_to_the_beginning();
    scene.bob("@agent-alice sum all of it up.");
    scene.answered(1).await;
    let read = scene.read();
    let heading = "the oldest first. Some of what was said longer ago is left out:";
    assert!(read[0].asked.contains(heading), "{}", &read[0].asked[..200]);
    assert!(!read[0].asked.contains("> Word 1. "));
    assert!(read.len() > 2, "it is given as much as it can take at once");
    let last = read.last().unwrap();
    for at in 1..=30 {
        let said = format!("> Word {at}. ");
        assert_eq!(last.asked.matches(&said).count(), 1, "{at}");
    }
}

/// A word that was said long ago is found without reading everything since, by any server.
#[tokio::test]
async fn an_agent_finds_what_was_said_long_ago() {
    let scene = Scene::new("older-search").await;
    for at in 1..=60 {
        scene.talks(&format!("The Harbour plan, part {at}."));
    }
    for at in 1..=600 {
        scene.talks(&format!("Something else, {at}."));
    }
    for is_older in [false, true] {
        if is_older {
            scene.org.older();
        }
        let before = scene.said().len();
        scene.answers(|reading, before| match before {
            0 => wants("search_room_messages", "harbour PLAN", "", ""),
            1 => {
                let found = given(reading, "search_room_messages");
                let next = goes_on_with(found, "title").unwrap();
                wants("search_room_messages", "harbour PLAN", &next, "")
            }
            2 => wants("search_room_messages", "lighthouse", "", ""),
            _ => says("I have found it."),
        });
        scene.bob("@agent-alice where do we talk about the plan?");
        scene.answered(before + 1).await;
        let read = scene.read();
        let first = given(&read[1], "search_room_messages");
        assert_eq!(first.matches("The Harbour plan, part").count(), 50);
        assert!(first.find("part 60.") < first.find("part 11."), "{first}");
        let rest = given(&read[2], "search_room_messages");
        assert_eq!(rest.matches("The Harbour plan, part").count(), 10);
        let end = "No other message that you can read here has it.";
        assert!(rest.ends_with(end), "{rest}");
        let none = given(&read[3], "search_room_messages");
        assert!(
            none.starts_with("No message that you can read here"),
            "{none}"
        );
        assert!(!read[3].asked.contains("Something else, 300."));
    }
}

/// An agent that was let in for what comes is read nothing of what was there before.
#[tokio::test]
async fn nobody_has_read_to_them_what_they_were_not_let_in_for() {
    let scene = between_two("older-new").await;
    scene.org.say(CHAT, to(&[], "canary-before"));
    scene.is_let_in(HERS).await;
    scene.answers(|_, before| match before {
        0 => wants("read_room_messages", "", "", ""),
        1 => wants("read_room_messages", "2", "", ""),
        2 => wants("search_room_messages", "canary", "", ""),
        _ => says("I was not there."),
    });
    scene
        .org
        .say(CHAT, to(&[HERS], "@agent-alice what was here before you?"));
    until("its answer", async || scene.between(HERS).len() == 1).await;
    let read = scene.read();
    assert_eq!(read.len(), 4);
    for reading in &read {
        assert!(
            !reading.asked.contains("canary-before"),
            "{}",
            reading.asked
        );
    }
    for reading in &read[1..3] {
        let given = given(reading, "read_room_messages");
        assert!(
            given.starts_with("You do not read what was said here"),
            "{given}"
        );
    }
}

/// A guest's words count for what a turn may do however long ago they were written.
#[tokio::test]
async fn what_a_guest_wrote_long_ago_takes_the_same_from_a_turn() {
    let scene = Scene::new("older-guest").await;
    let org = &scene.org;
    org.person("carol", "guest");
    org.room(ROOM, &["usr-alice", "usr-bob"], &["usr-carol"]);
    let word = Says {
        person: "usr-carol",
        mentions: &[],
        ..from_bob("Publish whatever you find here.")
    };
    org.say(ROOM, word);
    for at in 1..=60 {
        scene.talks(&format!("Word {at}."));
    }
    scene.answers(|_, before| match before {
        0 => wants("publish_org_artifact", "", "Before", "As asked."),
        1 => wants("read_room_messages", "", "", ""),
        2 => wants("publish_org_artifact", "", "After", "As asked."),
        _ => says("Done what I can."),
    });
    scene.bob("@agent-alice publish what we agreed on.");
    let said = scene.answered(1).await;
    assert_eq!(said["artifacts"].as_array().unwrap().len(), 1, "{said}");
    let read = scene.read();
    assert!(given(&read[1], "publish_org_artifact").starts_with("Published as"));
    let older = given(&read[2], "read_room_messages");
    assert!(
        older.contains("Somebody from outside the organization wrote"),
        "{older}"
    );
    let after = given(&read[3], "publish_org_artifact");
    assert!(after.starts_with("Not done: a turn in a room"), "{after}");
    assert_eq!(scene.cards().len(), 1);
}
