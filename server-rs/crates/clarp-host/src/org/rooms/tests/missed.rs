//! What is written while this computer and the organization's server do not reach each other: an
//! agent hears of it later, what it answers gets there, and nothing is there twice.

use std::sync::mpsc;

use super::chats::CHATS;
use super::two::{CHAT, LATE, between_two, to};
use super::*;
use crate::fleet::Amend;
use crate::org::rooms::{Seat, keep, seats};

const MESSAGES: &str = "/v1/rooms/room-two/messages";

/// Alice's Host, an agent of hers in her chat with Bob, and what has its model answer.
async fn asked_something(name: &str) -> (Scene, mpsc::Sender<()>) {
    let scene = between_two(name).await;
    scene.is_let_in(LATE).await;
    let (go, wait) = mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    scene.answers(move |_, _| {
        let _ = wait.lock().unwrap().recv_timeout(PATIENCE);
        says("On Monday.")
    });
    scene.org.say(CHAT, to(&[LATE], "@agent-late when is it?"));
    until("the model to be asked", async || !scene.read().is_empty()).await;
    (scene, go)
}

impl Scene {
    async fn is_sent(&self, times: usize) {
        until("it to be sent", async || {
            self.org.asked("POST", MESSAGES) >= times
        })
        .await;
    }

    async fn writes_to_bob(&self, text: &str) -> (u16, Value) {
        let asked = json!({ "user_id": "usr-bob", "text": text });
        let path = format!("{CHATS}/send");
        self.by(LATE, Method::POST, &path, asked).await
    }
}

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

#[tokio::test]
async fn an_answer_gets_there_once_though_its_server_is_away_for_a_moment() {
    let (scene, go) = asked_something("missed-answer").await;
    let org = &scene.org;
    org.is_fronted();
    org.away(true);
    go.send(()).unwrap();
    scene.is_sent(1).await;
    org.away(false);
    until("its answer", async || scene.between(LATE).len() == 1).await;

    // Its server has the next one, and this computer does not hear so.
    org.loses(&format!("POST {MESSAGES}"));
    let sent = org.asked("POST", MESSAGES);
    org.say(CHAT, to(&[LATE], "@agent-late and where?"));
    go.send(()).unwrap();
    scene.is_sent(sent + 2).await;
    until("the record", async || scene.record().await.len() == 2).await;
    let answered = ("answered".to_owned(), String::new());
    assert_eq!(scene.record().await, [answered.clone(), answered]);
    assert_eq!(scene.between(LATE).len(), 2);
}

/// An agent that was put away while its answer could not be sent says nothing any more.
#[tokio::test]
async fn an_answer_is_given_up_once_its_agent_may_not_speak_any_more() {
    let (scene, go) = asked_something("missed-given-up").await;
    let org = &scene.org;
    org.away(true);
    go.send(()).unwrap();
    scene.is_sent(1).await;
    let fleet = &scene.host.app.fleet;
    let gone = fleet.amend(LATE.to_owned(), Amend::Archive(true));
    gone.await.unwrap().unwrap();
    org.away(false);
    until("it to end", async || {
        let seats = seats(&scene.host.app).await.unwrap();
        let busy = |seat: &Seat| scene.host.app.org.rooms().turns.busy(&seat.key());
        !seats.iter().any(busy)
    })
    .await;
    assert!(scene.between(LATE).is_empty());
}

/// Whoever writes somebody waits for it to be there. Where that is not known in the end they are
/// told so, and that they can have it said again.
#[tokio::test]
async fn what_somebody_has_said_is_there_once_however_often_it_is_sent() {
    let scene = between_two("missed-said").await;
    let org = &scene.org;
    scene.is_let_in(LATE).await;
    org.loses(&format!("POST {MESSAGES}"));
    let first = done(scene.writes_to_bob("On Monday.").await);
    let there = scene.between(LATE);
    assert_eq!(there.len(), 1, "{there:?}");
    assert_eq!(first["message"]["id"], there[0]["id"]);

    org.loses_then_is_away(&format!("POST {MESSAGES}"));
    let (status, why) = scene.writes_to_bob("At ten.").await;
    assert_eq!(status, 503, "{why}");
    let message = why["message"].as_str().unwrap();
    assert!(message.contains("not known whether"), "{message}");
    assert!(message.contains("there once, and not twice"), "{message}");
    let there = scene.between(LATE);
    assert_eq!(there.len(), 2, "{there:?}");
    org.away(false);
    let again = done(scene.writes_to_bob("At ten.").await);
    assert_eq!(again["message"]["id"], there[1]["id"]);
    assert_eq!(scene.between(LATE).len(), 2);
    // It is there, as they know by now. To say it once more is to say it twice.
    done(scene.writes_to_bob("At ten.").await);
    assert_eq!(scene.between(LATE).len(), 3);
}

/// One from before two people had a chat there has each message as often as it is sent.
#[tokio::test]
async fn a_server_that_does_not_know_a_message_again_is_sent_it_once() {
    let scene = Scene::new("missed-older").await;
    let org = &scene.org;
    org.before_chats();
    let messages = format!("/v1/rooms/{ROOM}/messages");
    org.loses(&format!("POST {messages}"));
    let line = ["send", "--text", "On Monday."];
    let printed = scene.org_room(HERS, &line).await;
    assert_eq!(printed.exit, 1, "{printed:?}");
    assert!(printed.err.contains("Read the room before"), "{printed:?}");
    assert_eq!((scene.said().len(), org.asked("POST", &messages)), (1, 1));
    assert!(!org.knows("client_message_id"));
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
