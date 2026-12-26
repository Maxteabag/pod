use super::*;
use crate::edge::Principal;
use crate::pairing::Scope;
use axum::Extension;
use axum::extract::{Query, State};
use axum::response::IntoResponse as _;
use clarp_kernel::oracle::threads::{PAST, THREADS};

async fn read(app: &App, device: &str, asked: &[(&str, &str)]) -> Result<Value, u16> {
    let principal = Principal::Device {
        device_id: device.into(),
        scope: Scope::Full,
    };
    let asked = asked
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect();
    let answer =
        crate::oracle::memory::transcript(State(app.clone()), Extension(principal), Query(asked))
            .await
            .into_response();
    if !answer.status().is_success() {
        return Err(answer.status().as_u16());
    }
    let body = axum::body::to_bytes(answer.into_body(), usize::MAX).await;
    Ok(serde_json::from_slice(&body.unwrap()).unwrap())
}

/// One call says `words`, each a turn of its own, and ends.
async fn talk(app: &App, token: &str, words: std::ops::Range<usize>) {
    let mut call = call_for("delegate_to_agent", "worker");
    call.token = token.into();
    let (mut session, _comes) = open(app, &call).await;
    for word in words {
        let (kind, now) = (
            if word % 2 == 0 { "input" } else { "output" },
            session.now(),
        );
        let event = json!({"type":format!("session.{kind}_transcript.delta"),
            "event_id":format!("{token}-{word}"),"delta":format!("word {word}")});
        session.machine.voice(&event, &mut session.said, now);
        assert!(session.keeps().await);
    }
}

#[tokio::test]
async fn every_word_of_a_thread_is_read_again_after_the_host_restarts() {
    let place = crate::unkept::at_the_port::place("oracle-whole-transcript");
    {
        let app = place.app().await;
        talk(&app, "first", 0..40).await;
        // Each word is written once as it leaves, and the thread itself stays bounded.
        assert_eq!(app.fleet.kept_all(PAST).await.unwrap().len(), 10);
    }
    {
        let app = place.app().await;
        talk(&app, "second", 40..75).await;
    }
    let app = place.app().await;
    let threads = app.fleet.kept_all(THREADS).await.unwrap();
    let kept: Value = serde_json::from_slice(&threads[0].1).unwrap();
    assert_eq!(kept["state"]["fragments"].as_array().unwrap().len(), 30);
    let listed = read(&app, "phone", &[]).await.unwrap();
    assert_eq!(listed["threads"][0]["message_count"], 75);
    let id = listed["threads"][0]["thread_id"].as_str().unwrap();
    let last = read(&app, "phone", &[("thread_id", id), ("limit", "50")]).await;
    let last = last.unwrap();
    assert_eq!(last["next_before"], 25);
    let first = read(&app, "phone", &[("thread_id", id), ("before", "25")]).await;
    let first = first.unwrap();
    assert_eq!(first["next_before"], Value::Null);
    let rows = [&first, &last].map(|page| page["messages"].as_array().unwrap().clone());
    for (at, row) in rows.concat().iter().enumerate() {
        let role = if at % 2 == 0 { "user" } else { "assistant" };
        assert_eq!((&row["index"], &row["role"]), (&json!(at), &json!(role)));
        assert_eq!(row["text"], format!("word {at}"));
    }
    assert_eq!(rows.concat().len(), 75);
    // Another phone sees neither that there is a thread nor what was said in it.
    assert_eq!(
        read(&app, "other", &[]).await.unwrap()["threads"],
        json!([])
    );
    assert_eq!(read(&app, "other", &[("thread_id", id)]).await, Err(404));
    assert_eq!(read(&app, "phone", &[("limit", "many")]).await, Err(400));
}
