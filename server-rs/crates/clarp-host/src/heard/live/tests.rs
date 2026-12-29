use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::Message as WsMessage;

use super::gemini::build_setup_frame;
use super::*;
use crate::line::{Heard, Line, Told};
use clarp_heard::GEMINI_TRANSCRIBE_LIVE;

#[allow(clippy::result_large_err)]
async fn spawn_mock_gemini<F, Fut>(handler: F) -> (String, Arc<Mutex<Vec<String>>>)
where
    F: Fn(
            tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
            Arc<Mutex<Vec<String>>>,
        ) -> Fut
        + Send
        + Sync
        + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let headers_seen = Arc::new(Mutex::new(Vec::new()));
    let headers_keep = headers_seen.clone();
    let handler = Arc::new(handler);
    tokio::spawn(async move {
        if let Ok((stream, _)) = listener.accept().await {
            let headers_ref = headers_keep.clone();
            let ws = tokio_tungstenite::accept_hdr_async(
                stream,
                move |req: &tokio_tungstenite::tungstenite::handshake::server::Request,
                      resp: tokio_tungstenite::tungstenite::handshake::server::Response| {
                    if let Some(key) = req.headers().get("x-goog-api-key")
                        && let Ok(text) = key.to_str()
                    {
                        headers_ref.try_lock().unwrap().push(text.to_string());
                    }
                    Ok(resp)
                },
            )
            .await
            .unwrap();
            handler(ws, headers_keep).await;
        }
    });
    (format!("ws://{addr}/bidi"), headers_seen)
}

fn listening_to(terms: &[&str]) -> VocabularyLookup {
    let terms: Vec<String> = terms.iter().map(|t| (*t).to_string()).collect();
    Box::new(move |_, _, _| {
        let terms = terms.clone();
        Box::pin(async move { Listening { terms, run: 0 } })
    })
}

fn gemini_only() -> EngineOrder {
    Box::new(|| vec![GEMINI_TRANSCRIBE_LIVE])
}

fn no_run() -> RunFinish {
    Box::new(|_, _, _| Box::pin(async {}))
}

async fn next_json(told: &mut tokio::sync::mpsc::Receiver<Told>) -> Value {
    match tokio::time::timeout(Duration::from_secs(5), told.recv())
        .await
        .unwrap()
        .unwrap()
    {
        Told::Text(text) => serde_json::from_str(&text).unwrap(),
        other => panic!("expected text frame, got {other:?}"),
    }
}

#[test]
fn setup_frame_places_custom_vocabulary_inside_input_audio_transcription() {
    let auto = build_setup_frame(&["Maximus".into(), "Pod".into()], "");
    assert_eq!(auto["setup"]["model"], "models/gemini-transcribe-live-1");
    assert_eq!(
        auto["setup"]["generationConfig"],
        json!({ "responseModalities": ["TEXT"] })
    );
    assert!(
        auto["setup"]["generationConfig"]
            .get("customVocabulary")
            .is_none()
    );
    assert_eq!(
        auto["setup"]["inputAudioTranscription"]["customVocabulary"],
        json!(["Maximus", "Pod"])
    );
    assert!(
        auto["setup"]["inputAudioTranscription"]
            .get("languageCodes")
            .is_none()
    );

    let explicit = build_setup_frame(&[], "no,en");
    assert_eq!(
        explicit["setup"]["inputAudioTranscription"]["languageCodes"],
        json!(["nb-NO", "en-US"])
    );
    assert!(
        explicit["setup"]["inputAudioTranscription"]
            .get("customVocabulary")
            .is_none()
    );
}

#[tokio::test]
async fn live_stream_handles_interim_multi_turn_accumulation_and_audio_stream_end() {
    let seen_setup = Arc::new(Mutex::new(None::<Value>));
    let seen_audio = Arc::new(Mutex::new(Vec::<Value>::new()));
    let seen_eof = Arc::new(AtomicBool::new(false));
    let setup_capture = seen_setup.clone();
    let audio_capture = seen_audio.clone();
    let eof_capture = seen_eof.clone();

    let (upstream_url, headers_seen) = spawn_mock_gemini(move |mut ws, _| {
        let setup_capture = setup_capture.clone();
        let audio_capture = audio_capture.clone();
        let eof_capture = eof_capture.clone();
        async move {
            // 1. Expect setup frame and reply with setupComplete (as Binary JSON like Gemini does).
            let first = ws.next().await.unwrap().unwrap();
            let setup: Value = serde_json::from_str(first.to_text().unwrap()).unwrap();
            *setup_capture.lock().await = Some(setup);
            ws.send(WsMessage::Binary(
                br#"{"setupComplete":{}}"#.to_vec().into(),
            ))
            .await
            .unwrap();

            // 2. Receive first audio chunk, send interim + turn 1 segment + turnComplete (mid-clip pause).
            let chunk1 = ws.next().await.unwrap().unwrap();
            let chunk1_json: Value = serde_json::from_str(chunk1.to_text().unwrap()).unwrap();
            audio_capture.lock().await.push(chunk1_json);
            ws.send(WsMessage::Text(
                json!({
                    "serverContent": {
                        "interimInputTranscription": { "text": "Hello" }
                    }
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
            ws.send(WsMessage::Text(
                json!({
                    "serverContent": {
                        "inputTranscription": { "text": "Hello Maximus.", "languageCode": "en-US" },
                        "turnComplete": true
                    }
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();

            // 3. Receive second audio chunk after mid-clip pause, emit interim then wait for audioStreamEnd.
            let chunk2 = ws.next().await.unwrap().unwrap();
            let chunk2_json: Value = serde_json::from_str(chunk2.to_text().unwrap()).unwrap();
            audio_capture.lock().await.push(chunk2_json);
            ws.send(WsMessage::Text(
                json!({
                    "serverContent": {
                        "interimInputTranscription": { "text": "status" }
                    }
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();

            // 4. Expect audioStreamEnd, then emit turn 2 segment + generationComplete.
            let end_msg = ws.next().await.unwrap().unwrap();
            let end_json: Value = serde_json::from_str(end_msg.to_text().unwrap()).unwrap();
            if end_json["realtimeInput"]["audioStreamEnd"] == json!(true) {
                eof_capture.store(true, Ordering::SeqCst);
            }
            ws.send(WsMessage::Text(
                json!({
                    "serverContent": {
                        "inputTranscription": { "text": "Status check.", "languageCode": "nb-NO" },
                        "generationComplete": true
                    }
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
        }
    })
    .await;

    let hooks = LiveHooks {
        gemini_url: upstream_url,
        scribe_url: String::new(),
        engines: gemini_only(),
        api_key: Box::new(|_| Some("secret-live-key".into())),
        is_local_only: Box::new(|_| false),
        vocabulary: listening_to(&["Maximus", "Clarp"]),
        finish_run: no_run(),
        floor: crate::calls::stream::Listening::default(),
        start_timeout: Duration::from_secs(5),
        handshake_timeout: Duration::from_secs(5),
        post_eof_wait: Duration::from_secs(2),
    };

    let (line, mut carrier) = Line::new();
    let task = tokio::spawn(serve_live(line, hooks));

    carrier
        .heard
        .said(Heard::Text(
            json!({
                "type": "start",
                "sample_rate": 16000,
                "channels": 1,
                "session": "maximus",
                "language": "",
                "transcription_id": "job-live-42",
                "hands_free": false
            })
            .to_string(),
        ))
        .unwrap();

    let ready = next_json(&mut carrier.told).await;
    assert_eq!(ready["type"], "ready");
    assert_eq!(ready["engine"], "google:gemini-transcribe-live-1");
    let trace_id = ready["trace_id"].as_str().unwrap().to_string();
    assert!(!trace_id.is_empty());

    // Send first binary PCM16 chunk.
    carrier.heard.said(Heard::Bytes(vec![1, 2, 3, 4])).unwrap();

    let interim1 = next_json(&mut carrier.told).await;
    assert_eq!(
        interim1,
        json!({"type": "interim", "text": "Hello", "delta": "Hello"})
    );

    let seg1 = next_json(&mut carrier.told).await;
    assert_eq!(
        seg1,
        json!({
            "type": "segment",
            "text": "Hello Maximus.",
            "full_text": "Hello Maximus.",
            "language": "en-US"
        })
    );

    // Send second binary PCM16 chunk after mid-clip pause.
    carrier.heard.said(Heard::Bytes(vec![5, 6, 7, 8])).unwrap();

    let interim2 = next_json(&mut carrier.told).await;
    assert_eq!(
        interim2,
        json!({
            "type": "interim",
            "text": "Hello Maximus. status",
            "delta": "status"
        })
    );

    // Send end control frame -> Host sends audioStreamEnd and emits final with accumulated turns.
    carrier
        .heard
        .said(Heard::Text(json!({"type": "end"}).to_string()))
        .unwrap();

    let seg2 = next_json(&mut carrier.told).await;
    assert_eq!(
        seg2,
        json!({
            "type": "segment",
            "text": "Status check.",
            "full_text": "Hello Maximus. Status check.",
            "language": "nb-NO"
        })
    );

    let final_msg = next_json(&mut carrier.told).await;
    assert_eq!(
        final_msg,
        json!({
            "type": "final",
            "text": "Hello Maximus. Status check.",
            "language": "nb-NO",
            "engine": "google:gemini-transcribe-live-1",
            "trace_id": trace_id,
            "transcription_id": "job-live-42"
        })
    );

    let close = carrier.told.recv().await.unwrap();
    assert!(matches!(close, Told::Close(ENDED_WELL, _)));
    task.await.unwrap();

    // Verify upstream saw exact API key header, setup structure, audio frames, and audioStreamEnd.
    assert_eq!(
        *headers_seen.lock().await,
        vec!["secret-live-key".to_string()]
    );
    let setup = seen_setup.lock().await.clone().unwrap();
    assert_eq!(
        setup["setup"]["inputAudioTranscription"]["customVocabulary"],
        json!(["Maximus", "Clarp"])
    );
    assert!(
        setup["setup"]["generationConfig"]
            .get("customVocabulary")
            .is_none()
    );
    assert_eq!(seen_audio.lock().await.len(), 2);
    assert_eq!(
        seen_audio.lock().await[0]["realtimeInput"]["audio"]["mimeType"],
        "audio/pcm;rate=16000"
    );
    assert!(seen_eof.load(Ordering::SeqCst));
}

#[tokio::test]
async fn live_stream_refuses_hears_locally_only_without_contacting_upstream() {
    let contacted = Arc::new(AtomicBool::new(false));
    let contacted_clone = contacted.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        if listener.accept().await.is_ok() {
            contacted_clone.store(true, Ordering::SeqCst);
        }
    });

    let hooks = LiveHooks {
        gemini_url: format!("ws://{addr}/bidi"),
        scribe_url: String::new(),
        engines: gemini_only(),
        api_key: Box::new(|_| Some("secret-key".into())),
        is_local_only: Box::new(|session| session == "private-agent"),
        vocabulary: listening_to(&[]),
        finish_run: no_run(),
        floor: crate::calls::stream::Listening::default(),
        start_timeout: Duration::from_secs(5),
        handshake_timeout: Duration::from_secs(5),
        post_eof_wait: Duration::from_secs(1),
    };

    let (line, mut carrier) = Line::new();
    let task = tokio::spawn(serve_live(line, hooks));

    carrier
        .heard
        .said(Heard::Text(
            json!({
                "type": "start",
                "sample_rate": 16000,
                "channels": 1,
                "session": "private-agent"
            })
            .to_string(),
        ))
        .unwrap();

    let err = next_json(&mut carrier.told).await;
    assert_eq!(err["type"], "error");
    assert_eq!(err["code"], "cloud_speech_disabled");
    let close = carrier.told.recv().await.unwrap();
    assert!(matches!(close, Told::Close(ENDED_WELL, _)));
    task.await.unwrap();
    assert!(!contacted.load(Ordering::SeqCst));
}

#[tokio::test]
async fn live_stream_silence_emits_empty_final_text_cleanly() {
    let (upstream_url, _) = spawn_mock_gemini(|mut ws, _| async move {
        let _ = ws.next().await;
        ws.send(WsMessage::Text(r#"{"setupComplete":{}}"#.into()))
            .await
            .unwrap();
        let _ = ws.next().await; // audioStreamEnd
        ws.send(WsMessage::Text(
            json!({"serverContent": {"turnComplete": true}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    })
    .await;

    let hooks = LiveHooks {
        gemini_url: upstream_url,
        scribe_url: String::new(),
        engines: gemini_only(),
        api_key: Box::new(|_| Some("secret-key".into())),
        is_local_only: Box::new(|_| false),
        vocabulary: listening_to(&[]),
        finish_run: no_run(),
        floor: crate::calls::stream::Listening::default(),
        start_timeout: Duration::from_secs(5),
        handshake_timeout: Duration::from_secs(5),
        post_eof_wait: Duration::from_secs(1),
    };

    let (line, mut carrier) = Line::new();
    let task = tokio::spawn(serve_live(line, hooks));

    carrier
        .heard
        .said(Heard::Text(
            json!({"type": "start", "transcription_id": "silent-1"}).to_string(),
        ))
        .unwrap();
    let ready = next_json(&mut carrier.told).await;
    assert_eq!(ready["type"], "ready");

    carrier
        .heard
        .said(Heard::Text(json!({"type": "end"}).to_string()))
        .unwrap();
    let final_msg = next_json(&mut carrier.told).await;
    assert_eq!(final_msg["type"], "final");
    assert_eq!(final_msg["text"], "");
    assert_eq!(final_msg["transcription_id"], "silent-1");
    task.await.unwrap();
}

/// A client that streams at once, before `ready`, loses none of it: audio and `end` sent while
/// Gemini is still taking the setup reach Gemini, in their order, once it has.
#[tokio::test]
async fn live_stream_keeps_audio_and_end_sent_before_ready() {
    let seen = Arc::new(Mutex::new(Vec::<Value>::new()));
    let seen_by_mock = seen.clone();
    let (upstream_url, _) = spawn_mock_gemini(move |mut ws, _| {
        let seen = seen_by_mock.clone();
        async move {
            let _setup = ws.next().await.unwrap().unwrap();
            // Long enough for everything the client said to be waiting at the Host.
            tokio::time::sleep(Duration::from_millis(300)).await;
            ws.send(WsMessage::Text(r#"{"setupComplete":{}}"#.into()))
                .await
                .unwrap();
            for _ in 0..3 {
                let said = ws.next().await.unwrap().unwrap();
                seen.lock()
                    .await
                    .push(serde_json::from_str(said.to_text().unwrap()).unwrap());
            }
            ws.send(WsMessage::Text(
                json!({"serverContent": {
                    "inputTranscription": {"text": "Before ready."},
                    "turnComplete": true
                }})
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
        }
    })
    .await;

    let hooks = LiveHooks {
        gemini_url: upstream_url,
        scribe_url: String::new(),
        engines: gemini_only(),
        api_key: Box::new(|_| Some("secret-key".into())),
        is_local_only: Box::new(|_| false),
        vocabulary: listening_to(&[]),
        finish_run: no_run(),
        floor: crate::calls::stream::Listening::default(),
        start_timeout: Duration::from_secs(5),
        handshake_timeout: Duration::from_secs(5),
        post_eof_wait: Duration::from_secs(2),
    };
    let (line, mut carrier) = Line::new();
    let task = tokio::spawn(serve_live(line, hooks));
    let start = json!({"type": "start", "sample_rate": 16000}).to_string();
    carrier.heard.said(Heard::Text(start)).unwrap();
    carrier.heard.said(Heard::Bytes(vec![1, 2, 3, 4])).unwrap();
    carrier.heard.said(Heard::Bytes(vec![5, 6])).unwrap();
    let end = json!({"type": "end"}).to_string();
    carrier.heard.said(Heard::Text(end)).unwrap();

    assert_eq!(next_json(&mut carrier.told).await["type"], "ready");
    assert_eq!(next_json(&mut carrier.told).await["type"], "segment");
    let final_msg = next_json(&mut carrier.told).await;
    assert_eq!(final_msg["type"], "final");
    assert_eq!(final_msg["text"], "Before ready.");
    task.await.unwrap();

    let seen = seen.lock().await.clone();
    assert_eq!(seen[0]["realtimeInput"]["audio"]["data"], "AQIDBA==");
    assert_eq!(seen[1]["realtimeInput"]["audio"]["data"], "BQY=");
    assert_eq!(seen[2], json!({"realtimeInput": {"audioStreamEnd": true}}));
}

/// The chat the start frame names is the one whose words Gemini listens for, compiled under
/// the stream's own trace id, and the run that recorded them keeps the final transcript.
#[tokio::test]
async fn live_stream_listens_for_the_named_chat_and_its_run_keeps_what_was_heard() {
    let seen_setup = Arc::new(Mutex::new(None::<Value>));
    let setup_capture = seen_setup.clone();
    let (upstream_url, _) = spawn_mock_gemini(move |mut ws, _| {
        let setup_capture = setup_capture.clone();
        async move {
            let first = ws.next().await.unwrap().unwrap();
            *setup_capture.lock().await =
                Some(serde_json::from_str(first.to_text().unwrap()).unwrap());
            ws.send(WsMessage::Text(r#"{"setupComplete":{}}"#.into()))
                .await
                .unwrap();
            let _end = ws.next().await;
            ws.send(WsMessage::Text(
                json!({"serverContent": {
                    "inputTranscription": {"text": "The Rimfrostskraft demo."},
                    "turnComplete": true
                }})
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
        }
    })
    .await;

    let asked = Arc::new(std::sync::Mutex::new(Vec::<(String, String)>::new()));
    let finished = Arc::new(std::sync::Mutex::new(Vec::<(i64, String)>::new()));
    let (asked_by_hook, finished_by_hook) = (asked.clone(), finished.clone());
    let hooks = LiveHooks {
        gemini_url: upstream_url,
        scribe_url: String::new(),
        engines: gemini_only(),
        api_key: Box::new(|_| Some("secret-key".into())),
        is_local_only: Box::new(|_| false),
        vocabulary: Box::new(move |_, session, trace| {
            asked_by_hook.lock().unwrap().push((session, trace));
            Box::pin(async {
                Listening {
                    terms: vec!["Koko".into(), "Rimfrostskraft".into()],
                    run: 7,
                }
            })
        }),
        finish_run: Box::new(move |run, transcript, _| {
            finished_by_hook.lock().unwrap().push((run, transcript));
            Box::pin(async {})
        }),
        floor: crate::calls::stream::Listening::default(),
        start_timeout: Duration::from_secs(5),
        handshake_timeout: Duration::from_secs(5),
        post_eof_wait: Duration::from_secs(2),
    };
    let (line, mut carrier) = Line::new();
    let task = tokio::spawn(serve_live(line, hooks));
    let start = json!({"type": "start", "session": " koko ", "hands_free": true});
    carrier.heard.said(Heard::Text(start.to_string())).unwrap();
    let ready = next_json(&mut carrier.told).await;
    assert_eq!(ready["type"], "ready");
    let end = json!({"type": "end"}).to_string();
    carrier.heard.said(Heard::Text(end)).unwrap();
    assert_eq!(next_json(&mut carrier.told).await["type"], "segment");
    assert_eq!(next_json(&mut carrier.told).await["type"], "final");
    task.await.unwrap();

    let setup = seen_setup.lock().await.clone().unwrap();
    assert_eq!(
        setup["setup"]["inputAudioTranscription"]["customVocabulary"],
        json!(["Koko", "Rimfrostskraft"])
    );
    let trace = ready["trace_id"].as_str().unwrap().to_string();
    assert_eq!(*asked.lock().unwrap(), vec![("koko".to_string(), trace)]);
    assert_eq!(
        *finished.lock().unwrap(),
        vec![(7, "The Rimfrostskraft demo.".to_string())]
    );
}

/// Compiling the chat's words does not wait for the socket to Google to open, nor the other
/// way round: each is under way while the other is.
#[tokio::test]
async fn live_stream_compiles_the_vocabulary_while_the_upstream_socket_opens() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_url = format!("ws://{}/bidi", listener.local_addr().unwrap());
    let (reached, upstream_reached) = tokio::sync::oneshot::channel::<()>();
    let (compiling, compile_started) = tokio::sync::oneshot::channel::<()>();
    let met = Arc::new(AtomicBool::new(false));
    let met_upstream = met.clone();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let _ = reached.send(());
        // The handshake is answered only once the vocabulary is being compiled.
        let waited = tokio::time::timeout(Duration::from_secs(2), compile_started).await;
        met_upstream.store(matches!(waited, Ok(Ok(()))), Ordering::SeqCst);
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let _setup = ws.next().await;
        ws.send(WsMessage::Text(r#"{"setupComplete":{}}"#.into()))
            .await
            .unwrap();
        let _end = ws.next().await;
        ws.send(WsMessage::Text(
            json!({"serverContent": {"turnComplete": true}})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    });

    let compiling = std::sync::Mutex::new(Some(compiling));
    let upstream_reached = Arc::new(Mutex::new(Some(upstream_reached)));
    let saw_upstream = Arc::new(AtomicBool::new(false));
    let saw = saw_upstream.clone();
    let hooks = LiveHooks {
        gemini_url: upstream_url,
        scribe_url: String::new(),
        engines: gemini_only(),
        api_key: Box::new(|_| Some("secret-key".into())),
        is_local_only: Box::new(|_| false),
        vocabulary: Box::new(move |_, _, _| {
            let started = compiling.lock().unwrap().take();
            let (upstream_reached, saw) = (upstream_reached.clone(), saw.clone());
            Box::pin(async move {
                // Said once the compile is polled, not when it is asked for.
                if let Some(started) = started {
                    let _ = started.send(());
                }
                // The compile finishes only once the socket to Google is being opened.
                if let Some(reached) = upstream_reached.lock().await.take() {
                    let waited = tokio::time::timeout(Duration::from_secs(2), reached).await;
                    saw.store(matches!(waited, Ok(Ok(()))), Ordering::SeqCst);
                }
                Listening::default()
            })
        }),
        finish_run: no_run(),
        floor: crate::calls::stream::Listening::default(),
        start_timeout: Duration::from_secs(5),
        handshake_timeout: Duration::from_secs(5),
        post_eof_wait: Duration::from_secs(2),
    };
    let (line, mut carrier) = Line::new();
    let task = tokio::spawn(serve_live(line, hooks));
    let start = json!({"type": "start", "session": "koko"}).to_string();
    carrier.heard.said(Heard::Text(start)).unwrap();
    assert_eq!(next_json(&mut carrier.told).await["type"], "ready");
    let end = json!({"type": "end"}).to_string();
    carrier.heard.said(Heard::Text(end)).unwrap();
    assert_eq!(next_json(&mut carrier.told).await["type"], "final");
    task.await.unwrap();
    assert!(
        met.load(Ordering::SeqCst),
        "the dial waited for the compile"
    );
    assert!(
        saw_upstream.load(Ordering::SeqCst),
        "the compile waited for the dial"
    );
}

/// An engine as the test needs one: it is only told things.
struct OnlyTold;

impl Engine for OnlyTold {
    const ID: &'static str = "told";
    const NAME: &'static str = "Told";
    fn audio(&self, pcm: &[u8]) -> WsMessage {
        WsMessage::Binary(pcm.to_vec().into())
    }
    fn end(&self) -> WsMessage {
        WsMessage::Text("end".into())
    }
    fn read(&mut self, _message: &Value, _ended: bool) -> Step {
        Step::go(Vec::new())
    }
    fn heard(&self) -> (String, String) {
        Default::default()
    }
}

/// An engine that is gone without a word takes nothing more. The dictation waited for it for
/// ever: neither the words it had heard nor a failure reached the client.
#[tokio::test]
async fn an_engine_that_takes_nothing_more_ends_the_stream() {
    let mut full = Box::pin(futures_util::sink::unfold((), |(), _: WsMessage| {
        std::future::pending::<Result<(), ()>>()
    }));
    let mut eof = Eof {
        sent: false,
        at: None,
        deadline: None,
        wait: Duration::from_secs(1),
        takes: Duration::from_millis(50),
    };
    let audio = pass_on(&mut full, &OnlyTold, Said::Audio(vec![1, 2]), &mut eof);
    let audio = tokio::time::timeout(Duration::from_secs(10), audio).await;
    let failed = audio.expect("the wait for the engine ends").unwrap_err();
    assert_eq!(failed.unwrap().0, "upstream_closed");
    assert!(!eof.sent);

    // The word that the audio ended: the stream ends with what was heard, and fails for nothing.
    let end = pass_on(&mut full, &OnlyTold, Said::End, &mut eof);
    let end = tokio::time::timeout(Duration::from_secs(10), end).await;
    assert_eq!(end.expect("the wait for the engine ends"), Err(None));
}
