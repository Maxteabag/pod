//! That an agent is at work on an answer, as the server of its chat is told it.

use std::sync::mpsc;

use super::two::{CHAT, between_two, to};
use super::*;

/// Her agent in the chat, whose model thinks until it is let go on, and the id of its place there.
async fn thinks(scene: &Scene) -> (mpsc::Sender<()>, String) {
    let place = scene.org.lets_in(CHAT, "usr-alice", HERS);
    done(scene.sits_between(HERS).await);
    let (go, wait) = mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    scene.answers(move |_, _| {
        let _ = wait.lock().unwrap().recv_timeout(PATIENCE);
        says("On Monday.")
    });
    (go, place)
}

/// Whether these say that it is at work, and in the end that it is not.
fn end_once(signs: &[Value]) -> bool {
    let works = |sign: &Value| sign["working"] == true;
    signs.split_last().is_some_and(|(last, before)| {
        *last == json!({ "working": false }) && !before.is_empty() && before.iter().all(works)
    })
}

#[tokio::test]
async fn both_are_told_for_as_long_as_an_agent_is_at_work() {
    let scene = between_two("working-answers").await;
    let (go, place) = thinks(&scene).await;
    let signs = || scene.org.signs(&place);
    let began = scene.host.app.clock.now_ms();
    scene.org.say(CHAT, to(&[], "Nothing for an agent."));
    scene.org.say(CHAT, to(&[HERS], "@agent-alice when is it?"));
    // It is given again while the model thinks, and each time for half a minute from then.
    until("the sign to be given again", async || {
        scene.host.sets_its_clock();
        signs().len() >= 3
    })
    .await;
    let given = signs();
    let until_when = |sign: &Value| sign["until_ms"].as_i64().unwrap();
    assert!(
        given.iter().all(|sign| sign["working"] == true),
        "{given:?}"
    );
    assert!(until_when(&given[0]) >= began + 30_000, "{given:?}");
    assert!(until_when(&given[2]) > until_when(&given[0]), "{given:?}");
    assert!(until_when(&given[2]) <= scene.host.app.clock.now_ms() + 30_000);
    assert_eq!(scene.between(HERS).len(), 0);

    go.send(()).unwrap();
    until("the end of it", async || end_once(&signs())).await;
    assert_eq!(scene.between(HERS).len(), 1, "the answer comes first");
    let given = signs().len();
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    assert_eq!(
        signs().len(),
        given,
        "nothing is said of an agent that rests"
    );
}

/// It ends as soon as somebody halts the agent, whatever its model still does.
#[tokio::test]
async fn an_agent_that_is_halted_is_not_at_work() {
    let scene = between_two("working-halted").await;
    let (_held, place) = thinks(&scene).await;
    scene.org.say(CHAT, to(&[HERS], "@agent-alice when is it?"));
    until("the sign", async || !scene.org.signs(&place).is_empty()).await;
    scene.org.say(CHAT, to(&[], "/stop"));
    until("the end of it", async || end_once(&scene.org.signs(&place))).await;
    assert_eq!(scene.between(HERS).len(), 0);
}

/// A server that does not know the sign is not given it, and the agent answers all the same. What a
/// server can do is asked for once in a while: this one is from before from the start.
#[tokio::test]
async fn a_server_from_before_hears_nothing_of_it() {
    let scene = Scene::new("working-before").await;
    scene.org.before_signs();
    scene.org.chat(CHAT, ["usr-alice", "usr-bob"]);
    let (go, place) = thinks(&scene).await;
    go.send(()).unwrap();
    scene.org.say(CHAT, to(&[HERS], "@agent-alice when is it?"));
    until("its answer", async || scene.between(HERS).len() == 1).await;
    let path = format!("/v1/rooms/{CHAT}/agents/{place}/working");
    assert_eq!(scene.org.asked("POST", &path), 0);
}
