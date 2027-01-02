//! What the server makes of what it sees at the media server: who is in a call, who was cut off,
//! and who does not belong there. A word from the media server only has it look.
use super::*;
use org_core::now_ms;
use sfu::{signed, signed_now, SECRET};

const HOOK: &str = "/v1/calls/webhook";

fn news(event: &str, call: &str, who: &str, why: &str) -> String {
    json!({"event":event,"room":{"name":call},"createdAt":"1767225600",
        "participant":{"identity":who,"disconnectReason":why}})
    .to_string()
}

impl Scene {
    async fn hook(&self, body: &str, token: &str) -> Reply {
        let ask = self.org.ask("POST", HOOK, &Person::nobody());
        let ask = ask.header("content-type", "application/webhook+json");
        ask.header("authorization", token)
            .send(body.to_string())
            .await
    }

    /// How often the media server was asked who is in this call.
    fn asked(&self, call: &str) -> usize {
        let log = self.sfu.log.lock().unwrap();
        log.iter()
            .filter(|line| **line == format!("present {call}"))
            .count()
    }

    fn state_kept(&self, call: &str) -> Value {
        self.org
            .look(&format!("SELECT state FROM calls WHERE id = '{call}'"))
    }
}

#[tokio::test]
async fn a_word_from_the_media_server_has_this_one_look() {
    let s = Scene::new().await;
    let id = s.rings().await;
    s.act(&s.bob, &id, "answer", json!({})).await.is(200);
    s.sfu.enter(&id, &seat(&s.alice));
    s.sfu.enter(&id, &seat(&s.bob));
    let body = news("participant_joined", &id, &seat(&s.bob), "UNKNOWN_REASON");
    s.hook(&body, &signed_now(&body)).await.is(200);
    s.until("it is active", |s| s.state_kept(&id) == "active")
        .await;
}

#[tokio::test]
async fn a_word_that_is_not_from_the_media_server_does_nothing() {
    let s = Scene::new().await;
    let id = s.rings().await;
    s.act(&s.bob, &id, "answer", json!({})).await.is(200);
    s.sfu.enter(&id, &seat(&s.alice));
    s.sfu.enter(&id, &seat(&s.bob));
    let body = news("participant_joined", &id, &seat(&s.bob), "UNKNOWN_REASON");
    let other = body.replace("participant_joined", "participant_left");
    let good = signed_now(&body);
    let (said, _) = good.rsplit_once('.').unwrap();
    for (body, token) in [
        (&body, String::new()),
        (&body, "nonsense".to_string()),
        (
            &body,
            signed("another-secret-that-is-not-ours-01", &body, now_ms()),
        ),
        (&body, signed(SECRET, &body, now_ms() - 600_000)),
        (&other, good.clone()),
        (&body, format!("{said}.")),
        (&body, s.alice.token.clone()),
    ] {
        s.hook(body, &token).await.refused(401, "invalid_signature");
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(s.asked(&id), 0);
    assert_eq!(s.state(&id).await, "connecting");
}

#[tokio::test]
async fn what_a_word_says_is_not_taken_for_what_is() {
    let s = Scene::new().await;
    let id = s.rings().await;
    s.act(&s.bob, &id, "answer", json!({})).await.is(200);
    s.sfu.enter(&id, &seat(&s.alice));
    // An old one that somebody sends again says that bob is there. He is not.
    let body = news("participant_joined", &id, &seat(&s.bob), "UNKNOWN_REASON");
    for _ in 0..2 {
        s.hook(&body, &signed_now(&body)).await.is(200);
    }
    s.until("it looked", |s| s.asked(&id) == 2).await;
    let now = s.now(&id).await;
    assert_eq!(now["state"], "connecting");
    assert_eq!(now["people"][1]["connected"], false);
    // Of a room that is none of ours it is said for others who share the media server.
    let body = news("room_finished", "call_of_others", "", "");
    s.hook(&body, &signed_now(&body)).await.is(200);
    let body = news("room_started", "another-room", "", "");
    s.hook(&body, &signed_now(&body)).await.is(200);
    s.hook("{}", &signed_now("{}")).await.is(200);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let log = s.sfu.log.lock().unwrap().join("\n");
    assert!(
        !log.contains("others") && !log.contains("another-room"),
        "{log}"
    );
}

#[tokio::test]
async fn it_looks_by_itself_where_no_word_comes() {
    let s = Scene::new().await;
    let id = s.rings().await;
    s.act(&s.bob, &id, "answer", json!({})).await.is(200);
    s.sfu.enter(&id, &seat(&s.alice));
    s.sfu.enter(&id, &seat(&s.bob));
    s.later(5_000).await;
    assert_eq!(s.state(&id).await, "active");
    // Once everybody is there it looks less often.
    let asked = s.asked(&id);
    s.later(10_000).await;
    assert_eq!(s.asked(&id), asked);
    s.sfu.leave(&id, &seat(&s.bob));
    s.later(20_000).await;
    assert_eq!(s.now(&id).await["people"][1]["connected"], false);
    s.sfu.enter(&id, &seat(&s.bob));
    s.later(5_000).await;
    assert_eq!(s.now(&id).await["people"][1]["connected"], true);
}

#[tokio::test]
async fn a_call_that_cannot_be_read_holds_up_no_other() {
    let s = Scene::new().await;
    let strange = s.rings().await;
    s.cannot_be_read(&strange);
    let dave = s.org.join(&s.carol, "dave", json!({})).await;
    let room = open(&s.org, &s.carol, &dave).await;
    let call = json!({"media":"audio","client_nonce":"another"});
    let path = format!("/v1/rooms/{room}/calls");
    let made = s.org.post(&path, &s.carol, call).await.is(201);
    let other = text(&made["call"]["call_id"]);
    s.later(RING).await;
    assert_eq!(s.state_kept(&other), "missed");
    // Whether anything can be recorded concerns all that go on, and the recorder gets its answer.
    let full = json!({"wait_ms":0,"fault":"no_room"});
    s.scribe("", full).await.is(200);
    assert_eq!(s.state_kept(&strange), "ringing");
}

#[tokio::test]
async fn whoever_is_cut_off_has_half_a_minute_to_come_back() {
    let s = Scene::new().await;
    let id = s.talks().await;
    s.there(&id, &[&s.alice]).await;
    s.later(29_000).await;
    let now = s.now(&id).await;
    assert_eq!(now["state"], "active");
    assert_eq!(now["people"][1]["connected"], false);
    assert!(now["people"][1]["left_at"].is_i64());
    s.act(&s.bob, &id, "join", json!({})).await.is(200);
    s.there(&id, &[&s.alice, &s.bob]).await;
    s.later(29_000).await;
    let now = s.now(&id).await;
    assert_eq!(now["state"], "active");
    assert_eq!(now["people"][1]["left_at"], Value::Null);

    s.there(&id, &[&s.alice]).await;
    let left = s.now(&id).await["people"][1]["left_at"].as_i64().unwrap();
    s.later(30_000).await;
    let ended = s.now(&id).await;
    assert_eq!(ended["state"], "ended");
    assert_eq!(ended["end_reason"], "connection_lost");
    assert_eq!(ended["ended_at"].as_i64().unwrap(), left);
    s.until("the room is closed", |s| s.sfu.rooms().is_empty())
        .await;
}

#[tokio::test]
async fn somebody_whose_line_is_dead_was_gone_before_the_media_server_noticed() {
    let s = Scene::new().await;
    for (why, back) in [("CONNECTION_TIMEOUT", 17_500), ("CLIENT_INITIATED", 0)] {
        // Of his microphone it says that it is gone a moment before it says so of him, and then
        // this one has already looked.
        for looked in [false, true] {
            let id = s.talks().await;
            // They talked for long enough that it was in this call that he was cut off.
            s.pass(60_000);
            let at = now_ms();
            s.sfu.leave(&id, &seat(&s.bob));
            if looked {
                s.look(&id).await;
            }
            let body = news("participant_left", &id, &seat(&s.bob), why);
            let asked = s.asked(&id);
            s.hook(&body, &signed_now(&body)).await.is(200);
            s.until("it looked", |s| s.asked(&id) > asked).await;
            let gone = format!(
                "SELECT coalesce((SELECT left_at FROM call_people
                 WHERE call_id = '{id}' AND left_at IS NOT NULL), 0)"
            );
            s.until("he is gone since then", |s| {
                let later = s.org.look(&gone).as_i64().unwrap() - (at - back);
                (0..3_000).contains(&later)
            })
            .await;
            let left = s.now(&id).await["people"][1]["left_at"].as_i64().unwrap();
            let away = "SELECT json_group_array(start_ms) FROM call_absences WHERE end_ms IS NULL";
            assert_eq!(s.org.look(away), json!([left]), "{why} {looked}");
            s.later(30_000 - back).await;
            let ended = s.now(&id).await;
            assert_eq!(ended["end_reason"], "connection_lost", "{why} {looked}");
            s.pass(60_000);
        }
    }
}

#[tokio::test]
async fn whoever_does_not_belong_there_ends_the_call() {
    let s = Scene::new().await;
    for stranger in [
        seat(&s.carol),
        // bob is in it with another device of his.
        seat(&s.desktop),
        "Pod transcription".to_string(),
        "somebody".to_string(),
    ] {
        let id = s.talks().await;
        s.sfu.enter(&id, &stranger);
        s.look(&id).await;
        let ended = s.now(&id).await;
        assert_eq!(ended["state"], "ended", "{stranger}");
        assert_eq!(ended["end_reason"], "security");
        let removed = format!("remove {id} {stranger}");
        s.until("the stranger is out", |s| {
            s.sfu.log.lock().unwrap().contains(&removed)
        })
        .await;
        s.until("everybody is out", |s| s.sfu.rooms().is_empty())
            .await;
        s.pass(60_000);
    }
    let log = s.audited().await;
    let noted = log
        .iter()
        .filter(|entry| entry["action"] == "call.security");
    assert_eq!(noted.count(), 4);
}

#[tokio::test]
async fn whoever_only_calls_itself_the_recorder_is_put_out() {
    let s = Scene::new().await;
    let id = s.talks().await;
    for name in [format!("scribe:{id}:run"), "scribe:another:run".to_string()] {
        s.sfu.enter(&id, &name);
        s.look(&id).await;
        let there = s.sfu.room(&id).unwrap();
        assert_eq!(there, [seat(&s.alice), seat(&s.bob)]);
    }
    let now = s.now(&id).await;
    assert_eq!(now["state"], "active");
    assert_eq!(now["transcript_state"], "off");
}

#[tokio::test]
async fn an_answer_that_is_older_than_another_says_nothing_any_more() {
    let s = Scene::new().await;
    let id = s.talks().await;
    s.sfu.leave(&id, &seat(&s.alice));
    // Before the answer without her comes, somebody else has asked and seen her.
    let asked = org_core::now_ms() + 1_000;
    let asked = format!("UPDATE calls SET checked_at = {asked} WHERE id = '{id}'");
    let org = s.org.clone();
    s.sfu.meanwhile(move || org.sql(&asked));
    s.look(&id).await;
    assert_eq!(s.now(&id).await["people"][0]["connected"], true);
    s.look(&id).await;
    assert_eq!(s.now(&id).await["people"][0]["connected"], false);
}

#[tokio::test]
async fn a_media_server_that_forgot_the_call_gets_it_back() {
    let s = Scene::new().await;
    let id = s.talks().await;
    s.sfu.restart();
    s.look(&id).await;
    let now = s.now(&id).await;
    assert_eq!(now["state"], "active");
    assert_eq!(now["people"][0]["connected"], false);
    s.until("the room is there again", |s| s.sfu.room(&id).is_some())
        .await;
    s.there(&id, &[&s.alice, &s.bob]).await;
    s.later(60_000).await;
    assert_eq!(s.state(&id).await, "active");

    s.sfu.restart();
    s.look(&id).await;
    s.until("the room is there again", |s| s.sfu.room(&id).is_some())
        .await;
    s.there(&id, &[&s.alice]).await;
    s.later(30_000).await;
    let failed = s.now(&id).await;
    assert_eq!(failed["state"], "failed");
    assert_eq!(failed["end_reason"], "server_lost");
}

#[tokio::test]
async fn a_media_server_that_does_not_answer_ends_no_call() {
    let s = Scene::new().await;
    let id = s.talks().await;
    s.sfu.fail(true);
    s.later(120_000).await;
    assert_eq!(s.state(&id).await, "active");
    // What could not be closed is closed later.
    s.act(&s.alice, &id, "end", json!({})).await.is(200);
    s.later(60_000).await;
    assert_eq!(s.sfu.rooms(), [id]);
    s.sfu.fail(false);
    s.later(60_000).await;
    assert!(s.sfu.rooms().is_empty());
    let asked = s.sfu.log.lock().unwrap().len();
    s.later(60_000).await;
    assert_eq!(s.sfu.log.lock().unwrap().len(), asked, "it is closed once");
}
