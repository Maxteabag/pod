//! What a model prints in a turn, and what becomes of a turn where that is no answer.

use super::*;

/// What a model prints that has no tool and wants one.
const CALL: &str = "\n<invoke name=\"none\">\n</invoke>\n";

#[tokio::test]
async fn a_model_whose_answer_cannot_be_read_is_asked_again() {
    let scene = Scene::new("rooms-unread").await;
    let publishes = |title: &str| in_json(&wants("publish_org_artifact", "", title, "Agreed."));
    let two = format!("{}\n\nOr:\n{}", publishes("One"), publishes("Another"));
    let twice = in_json(&says("On Friday."));
    let twice = format!("{CALL}```json\n{twice}\n```\n\nThe object alone:\n\n{twice}");
    scene.prints(move |_, before| match before {
        0 => CALL.to_string(),
        1 => two.clone(),
        _ => twice.clone(),
    });
    scene.bob("@agent-alice when is it?");
    assert_eq!(scene.answered(1).await["body"], "On Friday.");
    let read = scene.read();
    let told = read.iter().map(|one| {
        let told = one.asked.matches("your answer could not be read");
        told.count()
    });
    assert_eq!(told.collect::<Vec<_>>(), [0, 1, 2]);
    // Of the two things it may have meant, neither was done.
    let published = scene.org.received().into_iter();
    let mut published = published.filter(|one| one.method == "POST" && one.path == "/v1/artifacts");
    assert!(published.next().is_none());
}

#[tokio::test]
async fn a_model_that_never_answers_says_nothing_and_that_is_written_down() {
    let scene = Scene::new("rooms-never-read").await;
    scene.prints(|_, _| CALL.to_string());
    scene.bob("@agent-alice when is it?");
    let unread = (
        "failed".to_string(),
        "its answer could not be read".to_string(),
    );
    until("it to be written down", async || {
        scene.record().await.contains(&unread)
    })
    .await;
    assert_eq!(scene.read().len(), 6);
    scene.stays_at(0).await;
}

#[tokio::test]
async fn an_answer_that_cannot_be_read_uses_up_nothing_of_what_a_turn_may_have_done() {
    let scene = Scene::new("rooms-unread-often").await;
    // Each thing it wants done comes after as many answers as can be unread in a row.
    scene.prints(|_, before| match (before / 6, before % 6) {
        (3, 5) => in_json(&says("On Friday.")),
        (_, 5) => in_json(&wants("list_room_files", "", "", "")),
        _ => CALL.to_string(),
    });
    scene.bob("@agent-alice when is it?");
    assert_eq!(scene.answered(1).await["body"], "On Friday.");
    let read = scene.read();
    assert_eq!(read.len(), 24);
    assert_eq!(read[23].asked.matches("[list_room_files]").count(), 3);
}

/// The organization's server looks for a piece of text, not for each of its words, and not in what
/// is said in a recording. The model is told so, and how it finds what it did not find.
#[tokio::test]
async fn a_search_that_found_nothing_says_how_to_find_more() {
    let scene = Scene::new("rooms-search-again").await;
    let theirs = format!("room:{ROOM}");
    let org = &scene.org;
    let notes = org.publish("usr-bob", &theirs, "Notes for Friday", "By the harbour.");
    scene.answers(|_, before| match before {
        0 => wants("search_org_artifacts", "notes where we eat", "", ""),
        1 => wants("search_org_artifacts", "", "", ""),
        _ => says("By the harbour."),
    });
    scene.bob("@agent-alice where do we eat?");
    scene.answered(1).await;
    let read = scene.read();
    let (instructions, found_nothing) = (&read[0].instructions, &read[1].asked);
    for (told, part) in [
        (instructions, "one word finds more than several"),
        (instructions, "What is said in a recording or a film is not"),
        (found_nothing, "What is said in a recording or a film,"),
        (found_nothing, "with an empty `target` you are given all"),
    ] {
        assert!(told.contains(part), "{part}: {told}");
    }
    assert!(!found_nothing.contains(&notes), "{found_nothing}");
    assert!(read[2].asked.contains(&notes), "{}", read[2].asked);
}
