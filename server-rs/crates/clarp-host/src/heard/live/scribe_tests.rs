//! `/transcribe/live` with ElevenLabs Scribe v3 Live, and the fallback between live engines,
//! against stand-in sockets on this machine.

use std::sync::Arc;
use std::time::Duration;

use clarp_heard::{GEMINI_TRANSCRIBE_LIVE, SCRIBE_V3_LIVE};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

use super::*;
use crate::line::{Heard, Line, Told};

type Stand = tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>;

/// What a stand-in Scribe was asked: the address it was opened at, its key, and every message.
#[derive(Default)]
struct Asked {
    uri: String,
    key: String,
    said: Vec<Value>,
}

/// A stand-in that takes one socket, records its address and its `xi-api-key`, and hands the
/// socket to `answer`.
#[allow(clippy::result_large_err)]
async fn stand_in<F, Fut>(answer: F) -> (String, Arc<Mutex<Asked>>)
where
    F: FnOnce(Stand, Arc<Mutex<Asked>>) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!(
        "ws://{}/v1/speech-to-text/realtime",
        listener.local_addr().unwrap()
    );
    let asked = Arc::new(Mutex::new(Asked::default()));
    let keep = asked.clone();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let seen = keep.clone();
        let socket = tokio_tungstenite::accept_hdr_async(stream, move |req: &Request, resp| {
            let mut seen = seen.try_lock().unwrap();
            seen.uri = req.uri().to_string();
            let key = req.headers().get("xi-api-key");
            seen.key = key.and_then(|k| k.to_str().ok()).unwrap_or("").to_string();
            Ok::<Response, _>(resp)
        })
        .await
        .unwrap();
        answer(socket, keep).await;
    });
    (address, asked)
}

async fn say(socket: &mut Stand, value: Value) {
    socket
        .send(WsMessage::Text(value.to_string().into()))
        .await
        .unwrap();
}

/// The next message the client sent, recorded.
async fn heard(socket: &mut Stand, asked: &Arc<Mutex<Asked>>) -> Option<Value> {
    loop {
        match socket.next().await? {
            Ok(WsMessage::Text(text)) => {
                let value: Value = serde_json::from_str(text.as_str()).unwrap();
                asked.lock().await.said.push(value.clone());
                return Some(value);
            }
            Ok(WsMessage::Close(_)) | Err(_) => return None,
            Ok(_) => {}
        }
    }
}

/// A Scribe that opens after `delay`, says a partial and a commit for the first audio, and
/// commits "Ask Koko." for the client's `commit: true`.
async fn scribe(delay: Duration) -> (String, Arc<Mutex<Asked>>) {
    stand_in(move |mut socket, asked| async move {
        tokio::time::sleep(delay).await;
        say(
            &mut socket,
            json!({"message_type": "session_started", "session_id": "s1"}),
        )
        .await;
        let mut first = true;
        while let Some(said) = heard(&mut socket, &asked).await {
            if said["commit"] == true {
                say(
                    &mut socket,
                    json!({"message_type": "partial_transcript", "text": "ask"}),
                )
                .await;
                say(
                    &mut socket,
                    json!({"message_type": "committed_transcript", "text": "Ask Koko."}),
                )
                .await;
            } else if first {
                first = false;
                say(
                    &mut socket,
                    json!({"message_type": "partial_transcript", "text": "hello"}),
                )
                .await;
                say(
                    &mut socket,
                    json!({"message_type": "committed_transcript", "text": "Hello there."}),
                )
                .await;
            }
        }
    })
    .await
}

fn hooks(gemini_url: String, scribe_url: String, engines: Vec<&'static str>) -> LiveHooks {
    LiveHooks {
        gemini_url,
        scribe_url,
        engines: Box::new(move || engines.clone()),
        api_key: Box::new(|provider| Some(format!("{provider}-key"))),
        is_local_only: Box::new(|_| false),
        vocabulary: Box::new(|engine, session, _, _| {
            Box::pin(async move {
                let terms = [engine, "Koko", session.as_str(), "Ringerikskraft"];
                Listening {
                    terms: terms.iter().map(|t| (*t).to_string()).collect(),
                    run: 0,
                }
            })
        }),
        finish_run: Box::new(|_, _, _| Box::pin(async {})),
        start_timeout: Duration::from_secs(5),
        handshake_timeout: Duration::from_secs(5),
        post_eof_wait: Duration::from_secs(3),
    }
}

async fn next_json(told: &mut tokio::sync::mpsc::Receiver<Told>) -> Value {
    match tokio::time::timeout(Duration::from_secs(5), told.recv()).await {
        Ok(Some(Told::Text(text))) => serde_json::from_str(&text).unwrap(),
        other => panic!("expected a text frame, got {other:?}"),
    }
}

/// Starts a stream for the chat `session`, and sends audio and `end` at once, before `ready`.
fn start_early(carrier: &crate::line::Carrier, session: &str, rate: u32) {
    let start = json!({"type": "start", "sample_rate": rate, "session": session,
                       "transcription_id": "job-7"});
    carrier.heard.said(Heard::Text(start.to_string())).unwrap();
    carrier.heard.said(Heard::Bytes(vec![1, 2, 3, 4])).unwrap();
    let end = json!({"type": "end"}).to_string();
    carrier.heard.said(Heard::Text(end)).unwrap();
}

#[tokio::test]
async fn scribe_hears_audio_sent_before_ready_and_its_commits_make_the_final() {
    let (address, asked) = scribe(Duration::from_millis(150)).await;
    let (line, mut carrier) = Line::new();
    let task = tokio::spawn(serve_live(
        line,
        hooks(String::new(), address, vec![SCRIBE_V3_LIVE]),
    ));
    start_early(&carrier, "Koko", 16_000);

    let ready = next_json(&mut carrier.told).await;
    assert_eq!(ready["type"], "ready");
    assert_eq!(ready["engine"], SCRIBE_V3_LIVE);
    let mut told = Vec::new();
    loop {
        let message = next_json(&mut carrier.told).await;
        let last = message["type"] == "final";
        told.push(message);
        if last {
            break;
        }
    }
    let kinds: Vec<&str> = told.iter().map(|m| m["type"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["interim", "segment", "interim", "segment", "final"]);
    assert_eq!(told[2]["text"], "Hello there. ask");
    assert_eq!(told[3]["full_text"], "Hello there. Ask Koko.");
    let last = told.last().unwrap();
    assert_eq!(last["text"], "Hello there. Ask Koko.");
    assert_eq!(last["engine"], SCRIBE_V3_LIVE);
    assert_eq!(last["transcription_id"], "job-7");
    assert!(matches!(carrier.told.recv().await, Some(Told::Close(..))));
    task.await.unwrap();

    let asked = asked.lock().await;
    assert_eq!(asked.key, "elevenlabs-key");
    assert_eq!(
        asked.uri,
        "/v1/speech-to-text/realtime?model_id=scribe_v3_live&audio_format=pcm_16000\
         &commit_strategy=vad&keyterms=elevenlabs%3Ascribe_v3_live&keyterms=Koko\
         &keyterms=Ringerikskraft"
    );
    // The audio and the end the client sent before `ready` went on, in their order.
    assert_eq!(
        asked.said,
        vec![
            json!({"message_type": "input_audio_chunk", "audio_base_64": "AQIDBA==",
                   "commit": false, "sample_rate": 16000}),
            json!({"message_type": "input_audio_chunk", "audio_base_64": "",
                   "commit": true, "sample_rate": 16000}),
        ]
    );
}

#[tokio::test]
async fn a_gemini_closed_for_quota_during_setup_falls_back_to_scribe_with_the_early_audio() {
    let (gemini, _) = stand_in(|mut socket, _| async move {
        let _setup = socket.next().await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        let quota = CloseFrame {
            code: CloseCode::Error,
            reason: "You exceeded your current quota".into(),
        };
        let _ = socket.close(Some(quota)).await;
    })
    .await;
    let (address, asked) = scribe(Duration::ZERO).await;
    let (line, mut carrier) = Line::new();
    let engines = vec![GEMINI_TRANSCRIBE_LIVE, SCRIBE_V3_LIVE];
    let task = tokio::spawn(serve_live(line, hooks(gemini, address, engines)));
    start_early(&carrier, "", 16_000);

    let ready = next_json(&mut carrier.told).await;
    assert_eq!(ready["engine"], SCRIBE_V3_LIVE, "{ready}");
    let final_text = loop {
        let message = next_json(&mut carrier.told).await;
        if message["type"] == "final" {
            break message["text"].clone();
        }
    };
    assert_eq!(final_text, "Hello there. Ask Koko.");
    task.await.unwrap();
    let asked = asked.lock().await;
    assert_eq!(asked.said[0]["audio_base_64"], "AQIDBA==");
    assert_eq!(asked.said[1]["commit"], true);
}

#[tokio::test]
async fn a_scribe_that_refuses_falls_back_to_gemini_and_the_last_refusal_is_told() {
    let refusing = || {
        stand_in(|mut socket, _| async move {
            say(
                &mut socket,
                json!({"message_type": "quota_exceeded", "error": "no credits"}),
            )
            .await;
            let _ = socket.next().await;
        })
    };
    // Scribe first, Gemini unreachable: the client hears why Gemini, the last, failed.
    let (address, _) = refusing().await;
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let nowhere = format!("ws://{}/bidi", closed.local_addr().unwrap());
    drop(closed);
    let (line, mut carrier) = Line::new();
    let engines = vec![SCRIBE_V3_LIVE, GEMINI_TRANSCRIBE_LIVE];
    let task = tokio::spawn(serve_live(line, hooks(nowhere, address, engines)));
    start_early(&carrier, "", 16_000);
    let error = next_json(&mut carrier.told).await;
    assert_eq!(error["type"], "error");
    assert_eq!(error["code"], "upstream_connect_failed", "{error}");
    task.await.unwrap();

    // Scribe alone: its refusal is told, by its kind and never with what came with it.
    let (address, _) = refusing().await;
    let (line, mut carrier) = Line::new();
    let task = tokio::spawn(serve_live(
        line,
        hooks(String::new(), address, vec![SCRIBE_V3_LIVE]),
    ));
    start_early(&carrier, "", 16_000);
    let error = next_json(&mut carrier.told).await;
    assert_eq!(error["code"], "upstream_setup_failed");
    assert_eq!(
        error["message"],
        "ElevenLabs Scribe Live rejected setup (quota_exceeded)"
    );
    task.await.unwrap();
}

#[tokio::test]
async fn no_key_and_a_rate_scribe_does_not_take_are_told() {
    let (line, mut carrier) = Line::new();
    let mut no_scribe = hooks(String::new(), String::new(), vec![SCRIBE_V3_LIVE]);
    no_scribe.api_key = Box::new(|_| None);
    let task = tokio::spawn(serve_live(line, no_scribe));
    start_early(&carrier, "", 16_000);
    let error = next_json(&mut carrier.told).await;
    assert_eq!(error["code"], "missing_api_key");
    task.await.unwrap();

    let (line, mut carrier) = Line::new();
    let task = tokio::spawn(serve_live(
        line,
        hooks(String::new(), String::new(), vec![]),
    ));
    start_early(&carrier, "", 16_000);
    let error = next_json(&mut carrier.told).await;
    assert_eq!(error["code"], "missing_api_key");
    task.await.unwrap();

    let (line, mut carrier) = Line::new();
    let task = tokio::spawn(serve_live(
        line,
        hooks(String::new(), String::new(), vec![SCRIBE_V3_LIVE]),
    ));
    start_early(&carrier, "", 11_025);
    let error = next_json(&mut carrier.told).await;
    assert_eq!(error["code"], "unsupported_sample_rate");
    task.await.unwrap();
}

#[test]
fn scribe_is_given_the_chats_compiled_words_first_within_its_budget() {
    let directory = crate::fleet::Directory::default();
    let compiled: Vec<String> = (0..120).map(|n| format!("Term{n}")).collect();
    let words = words::for_stream(&directory, "", &compiled.join(", "));
    let words = clarp_speech::scribe_live::keyterms(&words);
    assert_eq!(words.len(), 100);
    assert_eq!(words[..2], ["Term0".to_string(), "Term1".to_string()]);
    assert!(words.iter().map(|w| w.chars().count()).sum::<usize>() <= 1000);
}
