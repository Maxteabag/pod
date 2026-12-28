#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;
use tokio::io::DuplexStream;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::Role;

const SHORT: Within = Within {
    quiet: Duration::from_millis(250),
    most: Duration::from_millis(700),
    ends: Duration::from_millis(250),
};

type End = WebSocketStream<DuplexStream>;

async fn pair() -> (End, End) {
    let (ours, theirs) = tokio::io::duplex(1 << 20);
    (
        WebSocketStream::from_raw_socket(ours, Role::Client, None).await,
        WebSocketStream::from_raw_socket(theirs, Role::Server, None).await,
    )
}

async fn says(voice: &mut End, said: Value) {
    let _ = voice.send(Message::Text(said.to_string().into())).await;
}

fn words(text: &str) -> Value {
    json!({ "type": "session.input_transcript.delta", "delta": text })
}

/// The next thing the voice was told that is no silence.
async fn told(voice: &mut End) -> Option<Value> {
    let silence = rules::silence();
    loop {
        let Message::Text(text) = voice.next().await?.ok()? else {
            return None;
        };
        let said: Value = serde_json::from_str(text.as_str()).unwrap();
        if said["audio"] != silence.as_str() {
            return Some(said);
        }
    }
}

async fn drained(voice: &mut End, left: Vec<String>) -> (Vec<String>, Duration) {
    let mut kept = Vec::new();
    let began = Instant::now();
    drain(voice, left, SHORT, |words| kept.push(words.to_string())).await;
    (kept, began.elapsed())
}

#[tokio::test]
async fn the_last_words_are_kept_once_and_in_order_before_the_voice_is_ended() {
    let (mut host, mut voice) = pair().await;
    let left = json!({ "type": "session.input_audio.append", "audio": "AQI=" });
    let sound = left.to_string();
    let stand_in = tokio::spawn(async move {
        // The sound that was left comes first; what it was understood as comes after it.
        assert_eq!(told(&mut voice).await.unwrap(), left);
        tokio::time::sleep(Duration::from_millis(100)).await;
        says(&mut voice, words("move the ")).await;
        says(
            &mut voice,
            json!({ "type": "session.output_transcript.delta", "delta": "Sure" }),
        )
        .await;
        says(&mut voice, json!({ "type": "session.delegation.created" })).await;
        says(&mut voice, words(" ")).await;
        says(&mut voice, words("test meeting")).await;
        // Nothing but the end is asked of it, and what it had left comes with that.
        assert_eq!(told(&mut voice).await.unwrap()["type"], "session.close");
        says(&mut voice, words(" to nine")).await;
        says(&mut voice, json!({ "type": "session.closed" })).await;
        voice
    });
    let (kept, _) = drained(&mut host, vec![sound]).await;
    assert_eq!(kept, ["move the ", "test meeting", " to nine"]);
    stand_in.await.unwrap();
}

#[tokio::test]
async fn a_voice_that_says_nothing_or_never_stops_holds_up_no_hangup() {
    let all = SHORT.most + SHORT.ends + Duration::from_millis(400);
    // Silent, and it never answers that it was ended.
    let (mut host, voice) = pair().await;
    let (kept, took) = drained(&mut host, Vec::new()).await;
    assert!(kept.is_empty());
    assert!(took >= SHORT.quiet && took < all, "{took:?}");
    drop(voice);
    // It goes on without end.
    let (mut host, mut voice) = pair().await;
    let endless = tokio::spawn(async move {
        loop {
            says(&mut voice, words("on ")).await;
            says(
                &mut voice,
                json!({ "type": "session.output_audio.delta", "delta": "AQI=" }),
            )
            .await;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    let (kept, took) = drained(&mut host, Vec::new()).await;
    assert!(!kept.is_empty());
    assert!(took < all, "{took:?}");
    endless.abort();
    // It is gone: nothing is waited for.
    let (mut host, voice) = pair().await;
    drop(voice);
    let (kept, took) = drained(&mut host, Vec::new()).await;
    assert!(kept.is_empty() && took < SHORT.quiet, "{took:?}");
}

#[test]
fn all_of_it_is_well_within_what_a_phone_waits() {
    assert!(WITHIN.most + WITHIN.ends < Duration::from_secs(4));
}
