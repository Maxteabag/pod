//! An agent that was moved to another computer works there from then on. In the chats of an
//! organization this computer says nothing in its name until it is back.

use super::two::{CHAT, LATE, between_two, to};
use super::*;

impl Scene {
    /// This agent is moved to another computer, or is back from there.
    async fn is_away(&self, session: &str, away: bool) {
        let to = clarp_kernel::agent_moves::Target {
            host: "another-host".into(),
            id: "another-server".into(),
        };
        let member = self.host.app.member(session).unwrap();
        member.agent.set_move(away.then_some(to)).await.unwrap();
    }

    /// The chat is heard anew from the last that was heard of it, as after a sleep of this computer.
    async fn hears_anew(&self) {
        let events = format!("/v1/rooms/{CHAT}/events");
        let before = self.org.asked("GET", &events);
        self.org.cut();
        until("the stream to begin anew", async || {
            self.org.asked("GET", &events) > before
        })
        .await;
        settled().await;
    }
}

#[tokio::test]
async fn one_that_was_moved_away_answers_nobody_here_until_it_is_back() {
    let scene = between_two("moved-quiet").await;
    let org = &scene.org;
    scene.answers(|_, _| says("On Monday."));
    for agent in [HERS, LATE] {
        scene.is_let_in(agent).await;
    }
    scene.is_away(HERS, true).await;
    org.say(
        CHAT,
        to(&[HERS, LATE], "@agent-alice @agent-late when is it?"),
    );
    until("the answer of the one that is here", async || {
        scene.between(LATE).len() == 1
    })
    .await;
    settled().await;
    assert_eq!(scene.between(HERS).len(), 0);
    assert_eq!(scene.read().len(), 1, "its model was asked");

    // What was asked meanwhile was for the computer that it was on.
    scene.is_away(HERS, false).await;
    org.say(CHAT, to(&[HERS], "@agent-alice and where?"));
    until("its answer", async || scene.between(HERS).len() == 1).await;
    settled().await;
    assert_eq!((scene.between(HERS).len(), scene.read().len()), (1, 2));
}

/// It had asked to come into the chat before it was moved.
#[tokio::test]
async fn one_that_was_moved_away_sits_down_nowhere_here_until_it_is_back() {
    let scene = between_two("moved-asked").await;
    let org = &scene.org;
    for agent in [HERS, LATE] {
        let (status, said) = scene.opens(agent, json!({ "room_id": CHAT })).await;
        assert_eq!(status, 202, "{said}");
    }
    scene.is_away(HERS, true).await;
    org.answers(CHAT, HERS, true);
    org.answers(CHAT, LATE, true);
    until("the seat of the one that is here", async || {
        scene.seated_in(CHAT).await.contains(&LATE.to_owned())
    })
    .await;
    settled().await;
    assert_eq!(scene.seated_in(CHAT).await, [LATE]);

    // It is looked at with the next that is heard of that chat.
    scene.is_away(HERS, false).await;
    org.lets_in_from(CHAT, "usr-bob", "agent-bob", "host-bob", "all");
    until("its seat", async || scene.seated_in(CHAT).await.len() == 2).await;
}

#[tokio::test]
async fn what_it_was_asked_meanwhile_is_left_alone_also_where_the_chat_is_heard_anew() {
    let scene = between_two("moved-anew").await;
    let org = &scene.org;
    scene.answers(|_, _| says("On Monday."));
    scene.is_let_in(HERS).await;
    scene.is_away(HERS, true).await;
    for asked in ["when is it?", "and where?", "are you there?"] {
        org.say(CHAT, to(&[HERS], &format!("@agent-alice {asked}")));
    }
    settled().await;
    scene.is_away(HERS, false).await;
    scene.hears_anew().await;
    assert_eq!((scene.between(HERS).len(), scene.read().len()), (0, 0));

    let asked = org.say(CHAT, to(&[HERS], "@agent-alice and now?"));
    until("its answer", async || scene.between(HERS).len() == 1).await;
    settled().await;
    let said = scene.between(HERS);
    assert_eq!(
        (said.len(), &said[0]["reply_to"]),
        (1, &asked["id"]),
        "{said:?}"
    );
}

#[tokio::test]
async fn a_stop_that_was_said_meanwhile_holds_once_it_is_back() {
    let scene = between_two("moved-stop").await;
    let org = &scene.org;
    scene.answers(|_, _| says("On Monday."));
    for agent in [HERS, LATE] {
        scene.is_let_in(agent).await;
    }
    scene.is_away(HERS, true).await;
    org.say(CHAT, to(&[], "/stop"));
    settled().await;
    scene.is_away(HERS, false).await;
    let both = [HERS, LATE];
    org.say(CHAT, to(&both, "@agent-alice @agent-late when is it?"));
    settled().await;
    for agent in both {
        assert_eq!(scene.between(agent).len(), 0, "{agent}");
    }
}

/// Each stream of a room begins at the seat that has heard least of it.
#[tokio::test]
async fn its_seat_goes_on_with_what_is_said_though_it_is_away() {
    let scene = between_two("moved-after").await;
    let org = &scene.org;
    for agent in [HERS, LATE] {
        scene.is_let_in(agent).await;
    }
    scene.is_away(HERS, true).await;
    let mut last = Value::Null;
    for word in 0..30 {
        last = org.say(CHAT, to(&[], &format!("word {word}")))["seq"].clone();
    }
    until("both to have heard it", async || {
        let seats = crate::org::rooms::seats(&scene.host.app).await.unwrap();
        let mut there = seats.iter().filter(|seat| seat.room_id == CHAT);
        there.all(|seat| json!(seat.memory.after_seq) == last)
    })
    .await;
}
