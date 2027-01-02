use super::*;
use crate::recording::tests::Here;
use crate::recording::{begin, note_away, read_flac, Recorder};
use crate::server::{EngineAt, Phase, Speaker};
use axum::extract::{Path as Of, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;

const LINES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../contract/org/fixtures/calls-v1/speech"
);

/// A made-up voice, as this transcriber recorded it from a phone that stood still.
const STOOD_STILL: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/transcribe/stood-still.flac"
);

fn line(name: &str) -> Vec<i16> {
    read_flac(&Path::new(LINES).join(format!("{name}.flac"))).unwrap()
}

/// A place for recordings that goes with the test.
struct Audio(Here);

impl Audio {
    fn new() -> Self {
        let here = Here::new();
        begin(&here.0.join("call_first")).unwrap();
        Self(here)
    }

    fn call(&self) -> PathBuf {
        self.0 .0.join("call_first")
    }

    /// `who` was recorded in this time, and said these lines, each from then on.
    fn holds(&self, who: &str, (from_ms, until_ms): (i64, i64), said: &[(i64, &str)]) {
        let place = |ms: i64| ((ms - from_ms) * PER_MS) as usize;
        let mut sound = vec![0; place(until_ms)];
        for (start_ms, name) in said {
            let line = line(name);
            sound[place(*start_ms)..][..line.len()].copy_from_slice(&line);
        }
        let mut recorder = Recorder::new(&self.call(), who, "run_one");
        for (step, ten_ms) in sound.chunks(160).enumerate() {
            let end_ms = from_ms + 10 * (step as i64 + 1);
            recorder.hear(ten_ms, end_ms).unwrap();
        }
        recorder.finish();
    }
}

/// What an engine was asked, by all calls together.
#[derive(Default)]
struct Asked {
    so_far: usize,
    now: usize,
    most_at_once: usize,
}

/// Stands for both the organization server and the engine.
#[derive(Clone)]
struct Both {
    /// What the transcriber said to the server, by what it is about.
    told: Arc<Mutex<Vec<(String, Value)>>>,
    asked: Arc<Mutex<Asked>>,
    turns: Arc<Turns>,
    model: &'static str,
    engine_is_down: bool,
    /// It is gone when it is asked for this time, and there again for the next one.
    engine_fails_at: usize,
    /// The server gave the job to somebody else.
    job_is_lost: bool,
    /// It takes the server a while to say that it has the text, and meanwhile the job is over.
    answers_slowly: bool,
}

impl Default for Both {
    fn default() -> Self {
        Self {
            told: Arc::default(),
            asked: Arc::default(),
            turns: Arc::new(Turns::new(1)),
            model: "example",
            engine_is_down: false,
            engine_fails_at: 0,
            job_is_lost: false,
            answers_slowly: false,
        }
    }
}

impl Both {
    async fn start(&self) -> String {
        let engine = |State(both): State<Self>| async move {
            let count = {
                let mut asked = both.asked.lock().unwrap();
                asked.so_far += 1;
                asked.now += 1;
                asked.most_at_once = asked.most_at_once.max(asked.now);
                asked.so_far
            };
            sleep(Duration::from_millis(50)).await;
            both.asked.lock().unwrap().now -= 1;
            if both.engine_is_down || count == both.engine_fails_at {
                return (StatusCode::BAD_GATEWAY, Json(Value::Null));
            }
            let text = json!({"text": format!("line {count}")});
            (StatusCode::OK, Json(text))
        };
        let server = |State(both): State<Self>, Of(what): Of<String>, body: Json<Value>| async move {
            if both.job_is_lost {
                return (StatusCode::CONFLICT, Json(json!({"error":"job_lost"})));
            }
            if what != "heartbeat" {
                both.told.lock().unwrap().push((what, body.0));
                if both.answers_slowly {
                    sleep(Duration::from_millis(400)).await;
                }
                return (StatusCode::OK, Json(json!({"state":"ready"})));
            }
            if both.told().iter().any(|(what, _)| what == "transcript") {
                return (StatusCode::CONFLICT, Json(json!({"error":"job_lost"})));
            }
            sleep(Duration::from_millis(50)).await;
            let told = json!({"now":0,"revision":1,"recording":false,"go_on":true});
            (StatusCode::OK, Json(told))
        };
        let routes = Router::new()
            .route("/v1/audio/transcriptions", post(engine))
            .route("/v1/scribe/jobs/call_first/{what}", post(server))
            .with_state(self.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
        url
    }

    async fn transcribes(&self, audio: &Audio, windows: &[(i64, i64)]) -> Result<(), Failure> {
        let url = self.start().await;
        let speaker = |user_id: &str| Speaker {
            user_id: user_id.to_string(),
            identity: format!("{user_id}:dev"),
        };
        let window = |&(start_ms, end_ms): &(i64, i64)| Window {
            start_ms,
            end_ms: Some(end_ms),
        };
        let job = Job {
            call_id: "call_first".to_string(),
            run: "run_text".to_string(),
            phase: Phase::Transcribe,
            now: 0,
            lease_ms: 10_000,
            speakers: vec![speaker("usr_alice"), speaker("usr_bob")],
            join: None,
            windows: windows.iter().map(window).collect(),
            engine: Some(EngineAt {
                url: url.clone(),
                model: self.model.to_string(),
            }),
        };
        let server = Server::new(&url, "scribe-key").unwrap();
        transcribe(&server, &job, &audio.0 .0, None, &self.turns).await
    }

    fn told(&self) -> Vec<(String, Value)> {
        self.told.lock().unwrap().clone()
    }

    fn asked(&self) -> usize {
        self.asked.lock().unwrap().so_far
    }
}

fn who_and_when(segments: &Value) -> Vec<(String, i64)> {
    let segments = segments.as_array().unwrap().iter();
    segments
        .map(|said| {
            let who = said["speaker"].as_str().unwrap().to_string();
            (who, said["start_ms"].as_i64().unwrap() / 1_000)
        })
        .collect()
}

#[tokio::test]
async fn both_are_heard_apart_and_the_text_is_in_the_order_of_the_call() {
    let audio = Audio::new();
    let time = (5_000, 40_000);
    // They speak at the same time once.
    let said = [(10_000, "alice-01"), (30_000, "alice-02")];
    audio.holds("usr_alice", time, &said);
    audio.holds("usr_bob", time, &[(11_000, "bob-01"), (20_000, "bob-02")]);
    let both = Both::default();
    both.transcribes(&audio, &[time]).await.unwrap();
    let [(what, handed_in)] = &both.told()[..] else {
        panic!("{:?}", both.told());
    };
    assert_eq!(what, "transcript");
    assert_eq!(handed_in["run"], "run_text");
    assert_eq!(handed_in["lost"], json!([]));
    let said = who_and_when(&handed_in["segments"]);
    let said: Vec<_> = said
        .iter()
        .map(|(who, second)| (&who[..], *second))
        .collect();
    let order = ["usr_alice", "usr_bob", "usr_bob", "usr_alice"];
    assert_eq!(said.iter().map(|(who, _)| *who).collect::<Vec<_>>(), order);
    for ((_, second), at) in said.iter().zip([10, 11, 20, 30]) {
        assert!((at - 1..=at).contains(second), "{second} for {at}");
    }
    assert!(!audio.call().exists(), "the recording is still there");
}

#[tokio::test]
async fn what_was_said_outside_the_times_of_the_server_goes_nowhere() {
    let audio = Audio::new();
    let said = [(10_000, "alice-01"), (30_000, "alice-02")];
    audio.holds("usr_alice", (0, 40_000), &said);
    audio.holds("usr_bob", (0, 40_000), &[(20_000, "bob-02")]);
    let both = Both::default();
    let times = [(5_000, 19_000), (25_000, 29_000)];
    both.transcribes(&audio, &times).await.unwrap();
    assert_eq!(both.asked(), 1, "the engine heard more than it may");
    let said = who_and_when(&both.told()[0].1["segments"]);
    assert_eq!(said.len(), 1);
}

#[tokio::test]
async fn a_file_that_nobody_can_read_is_a_time_that_is_lost() {
    let audio = Audio::new();
    audio.holds("usr_alice", (5_000, 40_000), &[(10_000, "alice-01")]);
    let broken = audio.call().join("usr_bob.20000.run_one.flac");
    std::fs::write(broken, "no sound").unwrap();
    let both = Both::default();
    both.transcribes(&audio, &[(5_000, 40_000)]).await.unwrap();
    let (_, handed_in) = &both.told()[0];
    let lost = json!([{"start_ms":20_000,"end_ms":40_000}]);
    assert_eq!(handed_in["lost"], lost);
    assert_eq!(who_and_when(&handed_in["segments"]).len(), 1);
}

#[tokio::test]
async fn a_time_that_was_not_recorded_is_lost_and_not_kept_quiet() {
    let audio = Audio::new();
    // One run was gone for a while before another took over, and that one did not see the end.
    audio.holds("usr_alice", (5_100, 20_000), &[(10_000, "alice-01")]);
    audio.holds("usr_alice", (23_000, 37_000), &[(30_000, "alice-02")]);
    // bob turned his microphone off early. As long as somebody is recorded, nothing is missing.
    audio.holds("usr_bob", (5_100, 15_000), &[]);
    let both = Both::default();
    let times = [(5_000, 40_000), (50_000, 60_000)];
    both.transcribes(&audio, &times).await.unwrap();
    let (_, handed_in) = &both.told()[0];
    let lost = json!([{"start_ms":20_000,"end_ms":23_000},{"start_ms":37_000,"end_ms":40_000},
        {"start_ms":50_000,"end_ms":60_000}]);
    assert_eq!(handed_in["lost"], lost);
    assert_eq!(who_and_when(&handed_in["segments"]).len(), 2);
}

#[tokio::test]
async fn nothing_is_missing_of_a_time_in_which_nobody_had_a_microphone_on() {
    let audio = Audio::new();
    audio.holds("usr_alice", (10_000, 20_000), &[(12_000, "alice-01")]);
    for (start_ms, end_ms) in [(5_000, 10_000), (20_000, 40_000)] {
        let time = Span { start_ms, end_ms };
        note_away(&audio.call(), NOBODY, "run_one", time).unwrap();
    }
    let both = Both::default();
    both.transcribes(&audio, &[(5_000, 40_000)]).await.unwrap();
    let (_, handed_in) = &both.told()[0];
    let (lost, away) = (&handed_in["lost"], &handed_in["away"]);
    assert_eq!((lost, away), (&json!([]), &json!([])));
}

#[tokio::test]
async fn whoever_was_cut_off_is_named_with_the_time() {
    let audio = Audio::new();
    audio.holds("usr_alice", (5_000, 40_000), &[(10_000, "alice-01")]);
    let gone = |start_ms, end_ms| Span { start_ms, end_ms };
    for (who, span) in [
        ("usr_bob", gone(30_000, 38_000)),
        ("usr_bob", gone(2_000, 9_000)),
        ("usr_alice", gone(50_000, 53_000)),
    ] {
        note_away(&audio.call(), who, "run_one", span).unwrap();
    }
    let both = Both::default();
    both.transcribes(&audio, &[(5_000, 40_000)]).await.unwrap();
    let (_, handed_in) = &both.told()[0];
    // Only of the times that the server names.
    let away = json!([
        {"speaker":"usr_bob","start_ms":5_000,"end_ms":9_000},
        {"speaker":"usr_bob","start_ms":30_000,"end_ms":38_000},
    ]);
    assert_eq!(handed_in["away"], away);
    assert_eq!(who_and_when(&handed_in["segments"]).len(), 1);
}

/// A phone stood still in the middle of a sentence. The engine is asked for what was said before
/// that and for what was said after it, and never for the scraps in between.
#[tokio::test]
async fn a_sentence_is_cut_where_nothing_was_heard() {
    let audio = Audio::new();
    let time = (5_000, 40_000);
    audio.holds("usr_bob", time, &[(11_000, "bob-02")]);
    let hers = audio.call().join("usr_alice.10000.run_one.flac");
    std::fs::copy(STOOD_STILL, hers).unwrap();
    let away = Span {
        start_ms: 12_645,
        end_ms: 13_496,
    };
    note_away(&audio.call(), "usr_alice", "run_one", away).unwrap();
    let both = Both::default();
    both.transcribes(&audio, &[time]).await.unwrap();
    let (_, handed_in) = &both.told()[0];
    let missed = json!([{"speaker":"usr_alice","start_ms":12_645,"end_ms":13_496}]);
    assert_eq!(handed_in["away"], missed);
    let said = handed_in["segments"].as_array().unwrap().iter();
    let (hers, his): (Vec<_>, Vec<_>) = said.partition(|said| said["speaker"] == "usr_alice");
    let times: Vec<_> = hers
        .iter()
        .map(|said| [&said["start_ms"], &said["end_ms"]].map(|ms| ms.as_i64().unwrap()))
        .collect();
    // All that was heard of her is in one of the two.
    let [[10_000, 12_645], [13_496, 15_600..=15_900]] = times[..] else {
        panic!("{times:?}");
    };
    // Nothing was missing of him.
    assert_eq!(his.len(), 1);
}

#[tokio::test]
async fn a_job_that_is_over_because_the_text_arrived_is_not_lost() {
    let audio = Audio::new();
    audio.holds("usr_alice", (5_000, 40_000), &[(10_000, "alice-01")]);
    let both = Both {
        answers_slowly: true,
        ..Both::default()
    };
    let done = both.transcribes(&audio, &[(5_000, 40_000)]).await;
    assert_eq!(done, Ok(()));
    assert!(!audio.call().exists(), "the recording is still there");
}

#[tokio::test]
async fn without_an_engine_the_recording_stays_and_the_server_hears_why() {
    let audio = Audio::new();
    audio.holds("usr_alice", (5_000, 40_000), &[(10_000, "alice-01")]);
    let both = Both {
        engine_is_down: true,
        ..Both::default()
    };
    both.transcribes(&audio, &[(5_000, 40_000)]).await.unwrap();
    let failed = json!({"run":"run_text","reason":"engine_unreachable"});
    assert_eq!(both.told(), [("failed".to_string(), failed)]);
    assert!(audio.call().exists());
}

/// It does one thing after the other. If all of them waited there, each would lose patience in the
/// end, and begin again.
#[tokio::test]
async fn calls_that_wait_for_the_engine_take_turns() {
    let time = (5_000, 40_000);
    for keeps in [Duration::from_secs(300), Duration::ZERO] {
        let mut turns = Turns::new(1);
        turns.keeps = keeps;
        let first = Both {
            turns: Arc::new(turns),
            ..Both::default()
        };
        let calls: Vec<_> = (0..3)
            .map(|_| {
                let both = Both {
                    told: Arc::default(),
                    ..first.clone()
                };
                tokio::spawn(async move {
                    let audio = Audio::new();
                    let said = [(10_000, "alice-01"), (30_000, "alice-02")];
                    audio.holds("usr_alice", time, &said);
                    audio.holds("usr_bob", time, &[(20_000, "bob-02")]);
                    both.transcribes(&audio, &[time]).await.unwrap();
                    let (_, handed_in) = &both.told()[0];
                    let said = handed_in["segments"].as_array().unwrap().iter();
                    let mut lines: Vec<_> = said.map(|said| said["text"].to_string()).collect();
                    lines.sort();
                    lines.join(" ")
                })
            })
            .collect();
        let mut lines = Vec::new();
        for call in calls {
            lines.push(call.await.unwrap());
        }
        lines.sort();
        if keeps.is_zero() {
            // Each of them got everything, whoever was next.
            assert_eq!(first.asked(), 9);
        } else {
            // One is done before the next one begins.
            let one_by_one = [
                r#""line 1" "line 2" "line 3""#,
                r#""line 4" "line 5" "line 6""#,
                r#""line 7" "line 8" "line 9""#,
            ];
            assert_eq!(lines, one_by_one);
        }
        assert_eq!(first.asked.lock().unwrap().most_at_once, 1);
    }
}

/// It may be at a call for hours, and somebody may start it again meanwhile.
#[tokio::test]
async fn what_the_engine_has_said_it_is_not_asked_again() {
    let time = (5_000, 40_000);
    for (model_then, texts) in [
        ("example", ["line 1", "line 4", "line 2"]),
        // What another one made of it is not what this one would.
        ("another", ["line 4", "line 6", "line 5"]),
    ] {
        let audio = Audio::new();
        let said = [(10_000, "alice-01"), (30_000, "alice-02")];
        audio.holds("usr_alice", time, &said);
        audio.holds("usr_bob", time, &[(20_000, "bob-02")]);
        let both = Both {
            engine_fails_at: 3,
            ..Both::default()
        };
        both.transcribes(&audio, &[time]).await.unwrap();
        assert_eq!(both.told()[0].0, "failed");
        let then = Both {
            model: model_then,
            ..both.clone()
        };
        then.transcribes(&audio, &[time]).await.unwrap();
        let (what, handed_in) = &both.told()[1];
        assert_eq!(what, "transcript");
        let said = handed_in["segments"].as_array().unwrap().iter();
        assert_eq!(said.map(|said| &said["text"]).collect::<Vec<_>>(), texts);
        assert!(!audio.call().exists(), "some of it is still there");
    }
}

#[tokio::test]
async fn a_recording_that_is_not_here_is_reported_and_no_empty_text_is_made() {
    let audio = Audio::new();
    forget(&audio.call()).unwrap();
    let both = Both::default();
    both.transcribes(&audio, &[(5_000, 40_000)]).await.unwrap();
    let failed = json!({"run":"run_text","reason":"recording_lost"});
    assert_eq!(both.told(), [("failed".to_string(), failed)]);
}

#[tokio::test]
async fn whoever_has_lost_the_job_hands_nothing_in_and_deletes_nothing() {
    let audio = Audio::new();
    audio.holds("usr_alice", (5_000, 40_000), &[(10_000, "alice-01")]);
    let both = Both {
        job_is_lost: true,
        ..Both::default()
    };
    let done = both.transcribes(&audio, &[(5_000, 40_000)]).await;
    assert_eq!(done, Err(Failure::JobLost));
    assert_eq!(both.told(), []);
    assert!(audio.call().exists());
}
