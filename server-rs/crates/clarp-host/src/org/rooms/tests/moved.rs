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
