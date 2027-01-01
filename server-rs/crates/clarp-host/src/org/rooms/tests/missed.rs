//! What is written while this computer and the organization's server do not reach each other: an
//! agent hears of it later.

use super::two::{CHAT, LATE, between_two, to};
use super::*;
use crate::org::rooms::{Seat, keep, seats};

/// What somebody writes to an agent once it was let in is for it to answer, also where this
/// computer hears of the yes later than that was written.
#[tokio::test]
async fn an_agent_answers_what_was_written_to_it_before_its_computer_knew_of_the_yes() {
    for (case, history) in [("missed-yes-new", "new"), ("missed-yes-all", "all")] {
        let scene = between_two(case).await;
        let org = &scene.org;
        scene.answers(|_, _| says("On Monday."));
        org.say(
            CHAT,
            to(&[LATE], "@agent-late canary-before: are you here?"),
        );
        let (status, waits) = scene.opens(LATE, json!({ "user_id": "usr-bob" })).await;
        assert_eq!((status, &waits["room_id"]), (202, &json!(CHAT)), "{waits}");
        org.away(true);
        org.answers_with(CHAT, LATE, history);
        let asked = org.say(CHAT, to(&[LATE], "@agent-late when is it?"));
        org.away(false);
        until("its answer", async || !scene.between(LATE).is_empty()).await;
        // What was written before it asked to come in it reads, where it may, and answers not.
        settled().await;
        let said = scene.between(LATE);
        assert_eq!(said.len(), 1, "{case}: {said:?}");
        assert_eq!(said[0]["reply_to"], asked["id"], "{case}");
        let read = scene.read().remove(0).asked;
        assert_eq!(read.contains("canary-before"), history == "all", "{read}");
    }
}

/// The organization that a Host was started for may be known to it only some time after its start.
#[tokio::test]
async fn a_room_is_heard_once_its_organization_is() {
    let scene = Scene::new("missed-start").await;
    let org = &scene.org;
    org.room("room-later", &["usr-alice", "usr-bob"], &[]);
    scene.answers(|_, _| says("Here."));
    let seat = seats(&scene.host.app).await.unwrap().remove(0);
    let seat = Seat {
        room_id: "room-later".to_owned(),
        ..seat
    };
    keep(&scene.host.app, &seat).await.unwrap();
    crate::org::listener::start(&scene.host.app);
    org.say("room-later", from_bob("@agent-alice are you there?"));
    until("its answer", async || {
        org.said_by("room-later", HERS).len() == 1
    })
    .await;
}
