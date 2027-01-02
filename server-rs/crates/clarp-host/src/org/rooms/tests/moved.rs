//! An agent that was moved to another computer works there from then on. In the chats of an
//! organization this computer says nothing in its name until it is back. Neither does it for one
//! that was put away.

use super::two::{CHAT, LATE, between_two, to};
use super::*;

/// How an agent is away from here.
#[derive(Debug, Clone, Copy)]
enum Away {
    Moved,
    Archived,
}

const BOTH: [Away; 2] = [Away::Moved, Away::Archived];

impl Scene {
    /// This agent goes away from here, or is back.
    async fn is_away(&self, session: &str, how: Away, away: bool) {
        let (path, asked) = match how {
            Away::Moved => {
                let to = json!({ "host": "another-host", "id": "another-server" });
                let to = away.then_some(to);
                (
                    "/agent-moved",
                    json!({ "session": session, "moved_to": to }),
                )
            }
            Away::Archived => (
                "/agent-archive",
                json!({ "session": session, "archived": away }),
            ),
        };
        done(self.host.asks(Method::POST, path, asked).await);
    }

    /// Waits until this agent's place in the chat has heard this message.
    async fn has_heard(&self, session: &str, said: &Value) {
        let agent_id = self.host.record(session).agent_id;
        until("its place to have heard it", async || {
            let seats = crate::org::rooms::seats(&self.host.app).await.unwrap();
            let mut its = seats.iter().filter(|seat| seat.agent_id == agent_id);
            its.any(|seat| seat.room_id == CHAT && json!(seat.memory.after_seq) == said["seq"])
        })
        .await;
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
async fn one_that_is_away_answers_nobody_here_until_it_is_back() {
    for how in BOTH {
        let scene = between_two(&format!("away-quiet-{how:?}")).await;
        let org = &scene.org;
        scene.answers(|_, _| says("On Monday."));
        for agent in [HERS, LATE] {
            scene.is_let_in(agent).await;
        }
        scene.is_away(HERS, how, true).await;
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

        // What was asked meanwhile stays unanswered here.
        scene.is_away(HERS, how, false).await;
        org.say(CHAT, to(&[HERS], "@agent-alice and where?"));
        until("its answer", async || scene.between(HERS).len() == 1).await;
        settled().await;
        assert_eq!((scene.between(HERS).len(), scene.read().len()), (1, 2));
    }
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
    scene.is_away(HERS, Away::Moved, true).await;
    org.answers(CHAT, HERS, true);
    org.answers(CHAT, LATE, true);
    until("the seat of the one that is here", async || {
        scene.seated_in(CHAT).await.contains(&LATE.to_owned())
    })
    .await;
    settled().await;
    assert_eq!(scene.seated_in(CHAT).await, [LATE]);

    scene.is_away(HERS, Away::Moved, false).await;
    until("its seat", async || scene.seated_in(CHAT).await.len() == 2).await;
}

#[tokio::test]
async fn what_it_was_asked_meanwhile_is_left_alone_also_where_the_chat_is_heard_anew() {
    for how in BOTH {
        let scene = between_two(&format!("away-anew-{how:?}")).await;
        let org = &scene.org;
        scene.answers(|_, _| says("On Monday."));
        scene.is_let_in(HERS).await;
        scene.is_away(HERS, how, true).await;
        let mut last = Value::Null;
        for asked in ["when is it?", "and where?", "are you there?"] {
            last = org.say(CHAT, to(&[HERS], &format!("@agent-alice {asked}")));
        }
        scene.has_heard(HERS, &last).await;
        scene.is_away(HERS, how, false).await;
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
}

#[tokio::test]
async fn a_stop_that_was_said_meanwhile_holds_once_it_is_back() {
    for how in BOTH {
        let scene = between_two(&format!("away-stop-{how:?}")).await;
        let org = &scene.org;
        scene.answers(|_, _| says("On Monday."));
        for agent in [HERS, LATE] {
            scene.is_let_in(agent).await;
        }
        scene.is_away(HERS, how, true).await;
        let stop = org.say(CHAT, to(&[], "/stop"));
        scene.has_heard(HERS, &stop).await;
        scene.is_away(HERS, how, false).await;
        let both = [HERS, LATE];
        org.say(CHAT, to(&both, "@agent-alice @agent-late when is it?"));
        settled().await;
        for agent in both {
            assert_eq!(scene.between(agent).len(), 0, "{agent}");
        }
    }
}

/// Each stream of a room begins at the seat that has heard least of it.
#[tokio::test]
async fn its_seat_goes_on_with_what_is_said_though_it_is_away() {
    for how in BOTH {
        let scene = between_two(&format!("away-after-{how:?}")).await;
        let org = &scene.org;
        for agent in [HERS, LATE] {
            scene.is_let_in(agent).await;
        }
        scene.is_away(HERS, how, true).await;
        let mut last = Value::Null;
        for word in 0..30 {
            last = org.say(CHAT, to(&[], &format!("word {word}")));
        }
        for agent in [HERS, LATE] {
            scene.has_heard(agent, &last).await;
        }
    }
}
