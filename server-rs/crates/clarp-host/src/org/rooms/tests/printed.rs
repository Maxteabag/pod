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
