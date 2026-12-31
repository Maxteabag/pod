use super::*;
use axum::extract::Multipart;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::post;
use axum::Router;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

/// What an engine was asked: the credential, the words of the form, and the file.
#[derive(Debug, Default, Clone)]
struct Asked {
    who: Option<String>,
    said: BTreeMap<String, String>,
    file: Vec<u8>,
}

/// An engine that answers everything with this. Says where it is, and what it was asked last.
async fn engine(status: StatusCode, answer: impl Into<String>) -> (String, Arc<Mutex<Asked>>) {
    let last = Arc::new(Mutex::new(Asked::default()));
    let (kept, answer) = (Arc::clone(&last), answer.into());
    let hear = move |headers: HeaderMap, mut form: Multipart| async move {
        let mut asked = Asked {
            who: headers
                .get("authorization")
                .map(|who| who.to_str().unwrap().to_string()),
            ..Asked::default()
        };
        while let Some(field) = form.next_field().await.unwrap() {
            let name = field.name().unwrap().to_string();
            if name == "file" {
                asked.file = field.bytes().await.unwrap().to_vec();
            } else {
                asked.said.insert(name, field.text().await.unwrap());
            }
        }
        *kept.lock().unwrap() = asked;
        (status, answer)
    };
    let routes = Router::new().route("/v1/audio/transcriptions", post(hear));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    (url, last)
}

fn clip() -> Clip {
    Clip {
        start_ms: 60_000,
        samples: vec![258; 2 * RATE as usize],
    }
}

async fn heard(url: &str, key: Option<&str>) -> Result<Vec<Segment>, Failure> {
    let at = EngineAt {
        url: url.to_string(),
        model: "example".to_string(),
    };
    Engine::new(&at, key)
        .unwrap()
        .hear("usr_alice", &clip())
        .await
}

#[tokio::test]
async fn it_is_asked_as_whisper_is_and_what_it_hears_has_the_time_of_the_call() {
    let answer = r#"{"task":"transcribe","language":"english","duration":2.0,"text":" Hello. And bye.",
        "segments":[{"id":0,"start":0.24,"end":0.9,"text":" Hello."},{"id":1,"start":0.9,"end":1.0,"text":" "},
                    {"id":2,"start":1.0,"end":2.48,"text":" And bye."}]}"#;
    let (url, last) = engine(StatusCode::OK, answer).await;
    let said = heard(&url, None).await.unwrap();
    let segment = |start_ms, end_ms, text: &str| Segment {
        speaker: "usr_alice".to_string(),
        start_ms,
        end_ms,
        language: Some("en".to_string()),
        text: text.to_string(),
    };
    // The clip ends after two seconds, and so does whatever was said in it.
    let all = [
        segment(60_240, 60_900, "Hello."),
        segment(61_000, 62_000, "And bye."),
    ];
    assert_eq!(said, all);
    let asked = last.lock().unwrap().clone();
    assert_eq!(asked.who, None);
    let said: Vec<_> = asked
        .said
        .iter()
        .map(|(key, value)| (&key[..], &value[..]))
        .collect();
    let form = [
        ("model", "example"),
        ("response_format", "verbose_json"),
        ("temperature", "0"),
        ("timestamp_granularities[]", "segment"),
    ];
    assert_eq!(said, form);
    assert_eq!(&asked.file[..4], b"RIFF");
    assert_eq!(asked.file.len(), 44 + 4 * RATE as usize);
    assert!(asked.file[44..].iter().all(|byte| *byte == 1 || *byte == 2));
}

/// A model may set a mark of time in the middle of a word. What comes after it has no space before it.
#[tokio::test]
async fn a_word_that_comes_in_two_pieces_is_one_word() {
    let answer = |pieces: [&str; 4]| {
        let pieces = pieces.iter().zip([0.0, 0.5, 1.0, 1.5]);
        let pieces: Vec<_> = pieces
            .map(|(text, start)| serde_json::json!({"start":start,"end":start + 0.5,"text":text}))
            .collect();
        serde_json::json!({"text":"","segments":pieces}).to_string()
    };
    for (pieces, expected) in [
        (
            [" Where is the c", "ab", "le?", " It is here."],
            vec![
                (60_000, 61_500, "Where is the cable?"),
                (61_500, 62_000, "It is here."),
            ],
        ),
        (
            ["No", " cable", " ", "here."],
            vec![
                (60_000, 60_500, "No"),
                (60_500, 61_000, "cable"),
                (61_000, 62_000, "here."),
            ],
        ),
        // This engine sends no such spaces at all.
        (
            ["Where?", "Here.", "", "Oh."],
            vec![
                (60_000, 60_500, "Where?"),
                (60_500, 61_000, "Here."),
                (61_500, 62_000, "Oh."),
            ],
        ),
    ] {
        let (url, _) = engine(StatusCode::OK, answer(pieces)).await;
        let said = heard(&url, None).await.unwrap();
        let said: Vec<_> = said
            .iter()
            .map(|one| (one.start_ms, one.end_ms, &one.text[..]))
            .collect();
        assert_eq!(said, expected, "{pieces:?}");
    }
}

#[tokio::test]
async fn an_engine_that_knows_no_times_still_makes_text() {
    let (url, last) = engine(StatusCode::OK, r#"{"text":" All of it. "}"#).await;
    let said = heard(&url, Some("engine-key")).await.unwrap();
    assert_eq!(said.len(), 1);
    assert_eq!((said[0].start_ms, said[0].end_ms), (60_000, 62_000));
    assert_eq!(
        (&said[0].text[..], &said[0].language),
        ("All of it.", &None)
    );
    let who = last.lock().unwrap().who.clone();
    assert_eq!(who.as_deref(), Some("Bearer engine-key"));
    let (url, _) = engine(StatusCode::OK, r#"{"text":"","language":"","segments":[]}"#).await;
    assert_eq!(heard(&url, None).await, Ok(vec![]));
}

#[tokio::test]
async fn an_engine_that_is_busy_or_gone_is_asked_later_and_one_that_refuses_is_not_there() {
    for (status, reason) in [
        (StatusCode::INTERNAL_SERVER_ERROR, "engine_unreachable"),
        (StatusCode::SERVICE_UNAVAILABLE, "engine_unreachable"),
        (StatusCode::TOO_MANY_REQUESTS, "engine_unreachable"),
        (StatusCode::UNAUTHORIZED, "engine_refused"),
        (StatusCode::NOT_FOUND, "engine_refused"),
        (StatusCode::FOUND, "engine_refused"),
        (StatusCode::OK, "engine_refused"),
    ] {
        let (url, _) = engine(status, "the marmalade was here").await;
        let failure = heard(&url, None).await.unwrap_err();
        assert_eq!(failure.reason(), reason, "{status}");
        // What it answers may repeat what somebody said.
        assert!(!failure.why().contains("marmalade"), "{failure:?}");
    }
    let nobody = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", nobody.local_addr().unwrap());
    drop(nobody);
    let failure = heard(&url, None).await.unwrap_err();
    assert_eq!(failure.reason(), "engine_unreachable");
}
