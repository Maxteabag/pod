use super::*;
use crate::recording::tests::Here;
use crate::recording::{begin, note_away, Recorder};
use crate::server::{Phase, Speaker};
use axum::extract::{Path as Of, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use tokio::time::timeout;

/// When the two were in the call. It begins before anything was recorded, and is longer than a step.
const SPAN: Span = Span {
    start_ms: 4_000,
    end_ms: 41_000,
};

fn line(name: &str) -> Vec<i16> {
    let lines = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../contract/org/fixtures/calls-v1/speech"
    );
    flac::read(&Path::new(lines).join(format!("{name}.flac"))).unwrap()
}

/// Silence for as long as the call was, with these lines in it, each from then on.
fn call_with(said: &[(i64, &str)]) -> Vec<i16> {
    let mut sound = vec![0; samples_in(SPAN.end_ms - SPAN.start_ms)];
    for (start_ms, name) in said {
        let line = line(name);
        sound[samples_in(start_ms - SPAN.start_ms)..][..line.len()].copy_from_slice(&line);
    }
    sound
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
        let mut sound = vec![0; samples_in(until_ms - from_ms)];
        for (start_ms, name) in said {
            let line = line(name);
            sound[samples_in(start_ms - from_ms)..][..line.len()].copy_from_slice(&line);
        }
        let mut recorder = Recorder::new(&self.call(), who, "run_one");
        for (step, ten_ms) in sound.chunks(160).enumerate() {
            let end_ms = from_ms + 10 * (step as i64 + 1);
            recorder.hear(ten_ms, end_ms).unwrap();
        }
        recorder.finish();
    }

    fn files(&self) -> Vec<String> {
        let files = fs::read_dir(self.call()).unwrap();
        let name = |file: io::Result<fs::DirEntry>| file.unwrap().file_name().into_string();
        let mut names: Vec<_> = files.map(|file| name(file).unwrap()).collect();
        names.sort();
        names
    }

    /// What can be played of one of them, or of both.
    fn plays(&self, name: &str) -> Vec<i16> {
        flac::read(&self.call().join(format!("{name}.flac"))).unwrap()
    }
}

/// Stands for the organization server.
#[derive(Clone)]
struct Org {
    /// What it was told of the recording.
    told: Arc<Mutex<Vec<Value>>>,
    /// How it takes that.
    says: (StatusCode, &'static str),
    /// It gave the job to somebody else meanwhile.
    job_is_lost: bool,
    /// It takes a while to say that it knows, and meanwhile the job is over.
    answers_slowly: bool,
}

impl Default for Org {
    fn default() -> Self {
        Self {
            told: Arc::default(),
            says: (StatusCode::OK, ""),
            job_is_lost: false,
            answers_slowly: false,
        }
    }
}

impl Org {
    async fn start(&self) -> Server {
        let hears = |State(org): State<Self>, Of(what): Of<String>, body: Json<Value>| async move {
            let (status, error) = org.says;
            if what == "recorded" {
                org.told.lock().unwrap().push(body.0);
                if org.answers_slowly {
                    sleep(Duration::from_millis(400)).await;
                }
                return (status, Json(json!({ "error": error })));
            }
            assert_eq!(what, "heartbeat");
            let is_over = status.is_success() && !org.told().is_empty();
            if org.job_is_lost || is_over {
                return (StatusCode::CONFLICT, Json(json!({"error":"job_lost"})));
            }
            sleep(Duration::from_millis(5)).await;
            let told = json!({"now":0,"revision":1,"recording":false,"go_on":true});
            (StatusCode::OK, Json(told))
        };
        let routes = Router::new()
            .route("/v1/scribe/jobs/call_first/{what}", post(hears))
            .with_state(self.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
        Server::new(&url, "scribe-key").unwrap()
    }

    /// What becomes of it where it was recorded in these times.
    async fn gets(&self, audio: &Audio, windows: &[(i64, i64)]) -> Result<(), String> {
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
            run: "run_two".to_string(),
            phase: Phase::Assemble,
            now: 0,
            lease_ms: 10_000,
            speakers: vec![speaker("usr_alice"), speaker("usr_bob")],
            join: None,
            windows: windows.iter().map(window).collect(),
            span: Some(SPAN),
        };
        let server = self.start().await;
        let done = assemble(&server, &job, &audio.0 .0);
        let done = timeout(Duration::from_secs(60), done).await.unwrap();
        done.map_err(|err| err.to_string())
    }

    fn told(&self) -> Vec<Value> {
        self.told.lock().unwrap().clone()
    }

    /// What it was told is missing, the one time that it was told.
    fn missing(&self) -> (Value, Value) {
        let [told] = &self.told()[..] else {
            panic!("{:?}", self.told());
        };
        assert_eq!(
            (&told["run"], &told["saved"]),
            (&json!("run_two"), &json!(true))
        );
        (told["lost"].clone(), told["away"].clone())
    }
}

const WHOLE: [&str; 3] = ["call.flac", "usr_alice.flac", "usr_bob.flac"];

#[tokio::test]
async fn both_get_one_file_of_each_and_one_of_the_two_together_as_long_as_the_call_was() {
    let audio = Audio::new();
    let time = (5_000, 40_000);
    // They speak at the same time once. One line goes over the end of a step, and of a part.
    let hers = [(10_000, "alice-01"), (34_000, "alice-02")];
    let his = [(11_000, "bob-01"), (20_000, "bob-02")];
    audio.holds("usr_alice", time, &hers);
    audio.holds("usr_bob", time, &his);
    // A run that died had begun this.
    fs::write(audio.call().join("usr_bob.run_one.new"), "half of it").unwrap();
    let org = Org::default();
    org.gets(&audio, &[time]).await.unwrap();
    assert_eq!(org.missing(), (json!([]), json!([])));

    let (hers, his) = (call_with(&hers), call_with(&his));
    assert!(audio.plays("usr_alice") == hers, "she said something else");
    assert!(audio.plays("usr_bob") == his, "he said something else");
    let both = hers
        .iter()
        .zip(&his)
        .map(|(one, other)| one.saturating_add(*other));
    assert!(audio.plays("call") == both.collect::<Vec<_>>(), "not both");
    assert_eq!(audio.files(), WHOLE, "something else is still there");
    let modes = WHOLE.map(|name| fs::metadata(audio.call().join(name)).unwrap().permissions());
    assert_eq!(modes.map(|one| one.mode() & 0o777), [0o600; 3]);
}

#[tokio::test]
async fn what_was_said_outside_the_times_of_the_server_is_in_no_file() {
    let audio = Audio::new();
    let (early, late) = ((10_000, "alice-01"), (30_000, "alice-02"));
    audio.holds("usr_alice", (0, 45_000), &[early, late]);
    audio.holds("usr_bob", (0, 45_000), &[(20_000, "bob-02")]);
    let org = Org::default();
    let times = [(5_000, 19_000), (25_000, 29_000)];
    org.gets(&audio, &times).await.unwrap();
    assert!(audio.plays("usr_alice") == call_with(&[early]));
    assert!(audio.plays("usr_bob") == call_with(&[]));
    assert!(audio.plays("call") == call_with(&[early]));
}

#[tokio::test]
async fn a_part_that_nobody_can_read_is_a_time_that_is_lost() {
    let audio = Audio::new();
    let said = [(10_000, "alice-01")];
    audio.holds("usr_alice", (5_000, 40_000), &said);
    let broken = audio.call().join("usr_bob.20000.run_one.flac");
    fs::write(broken, "no sound").unwrap();
    let org = Org::default();
    org.gets(&audio, &[(5_000, 40_000)]).await.unwrap();
    let lost = json!([{"start_ms":20_000,"end_ms":40_000}]);
    assert_eq!(org.missing().0, lost);
    assert!(audio.plays("call") == call_with(&said));
}

#[tokio::test]
async fn a_time_that_was_not_recorded_is_lost_and_not_kept_quiet() {
    let audio = Audio::new();
    // One run was gone for a while before another took over, and that one did not see the end.
    audio.holds("usr_alice", (5_100, 20_000), &[]);
    audio.holds("usr_alice", (23_000, 37_000), &[]);
    // bob turned his microphone off early. As long as somebody is recorded, nothing is missing.
    audio.holds("usr_bob", (5_100, 15_000), &[]);
    let org = Org::default();
    let times = [(5_000, 38_000), (39_000, 40_000)];
    org.gets(&audio, &times).await.unwrap();
    let lost = json!([{"start_ms":20_000,"end_ms":23_000},{"start_ms":37_000,"end_ms":38_000},
        {"start_ms":39_000,"end_ms":40_000}]);
    assert_eq!(org.missing().0, lost);
}

#[tokio::test]
async fn nothing_is_missing_of_a_time_in_which_nobody_had_a_microphone_on() {
    let audio = Audio::new();
    audio.holds("usr_alice", (10_000, 20_000), &[]);
    for (start_ms, end_ms) in [(5_000, 10_000), (20_000, 40_000)] {
        let time = Span { start_ms, end_ms };
        note_away(&audio.call(), NOBODY, "run_one", time).unwrap();
    }
    let org = Org::default();
    org.gets(&audio, &[(5_000, 40_000)]).await.unwrap();
    assert_eq!(org.missing(), (json!([]), json!([])));
}

/// What the library plays where nothing arrives is nothing that somebody said.
#[tokio::test]
async fn whoever_was_cut_off_is_named_with_the_time_and_silent_in_it() {
    let audio = Audio::new();
    let (early, late) = ((10_000, "alice-01"), (30_000, "alice-02"));
    audio.holds("usr_alice", (5_000, 40_000), &[early, late]);
    audio.holds("usr_bob", (5_000, 40_000), &[]);
    for (who, start_ms, end_ms) in [
        ("usr_bob", 30_000, 38_000),
        ("usr_bob", 2_000, 9_000),
        ("usr_alice", 29_000, 36_000),
        ("usr_alice", 50_000, 53_000),
    ] {
        note_away(&audio.call(), who, "run_one", Span { start_ms, end_ms }).unwrap();
    }
    let org = Org::default();
    org.gets(&audio, &[(5_000, 40_000)]).await.unwrap();
    // Only of the times that the server names.
    let away = json!([
        {"speaker":"usr_alice","start_ms":29_000,"end_ms":36_000},
        {"speaker":"usr_bob","start_ms":5_000,"end_ms":9_000},
        {"speaker":"usr_bob","start_ms":30_000,"end_ms":38_000},
    ]);
    assert_eq!(org.missing(), (json!([]), away));
    assert!(audio.plays("usr_alice") == call_with(&[early]));
    assert!(audio.plays("call") == call_with(&[early]));
}

#[tokio::test]
async fn a_job_that_is_over_because_the_server_knows_of_the_files_is_not_lost() {
    let audio = Audio::new();
    audio.holds("usr_alice", (5_000, 40_000), &[]);
    let org = Org {
        answers_slowly: true,
        ..Org::default()
    };
    assert_eq!(org.gets(&audio, &[(5_000, 40_000)]).await, Ok(()));
    assert_eq!(audio.files(), WHOLE);
}

#[tokio::test]
async fn where_nothing_is_left_of_a_call_the_server_hears_that() {
    let nothing_here = |audio: &Audio| forget(&audio.call()).unwrap();
    let nothing_to_read = |audio: &Audio| {
        for who in ["usr_alice", "usr_bob"] {
            let broken = audio.call().join(format!("{who}.5000.run_one.flac"));
            fs::write(broken, "no sound").unwrap();
        }
    };
    let what_was_no_part_of_it = |audio: &Audio| audio.holds("usr_bob", (0, 4_500), &[]);
    let nothing: [&dyn Fn(&Audio); 3] = [&nothing_here, &nothing_to_read, &what_was_no_part_of_it];
    for leaves in nothing {
        let audio = Audio::new();
        leaves(&audio);
        let org = Org::default();
        org.gets(&audio, &[(5_000, 30_000)]).await.unwrap();
        let [told] = &org.told()[..] else {
            panic!("{:?}", org.told());
        };
        assert_eq!(
            (&told["run"], &told["saved"]),
            (&json!("run_two"), &json!(false))
        );
        assert!(!audio.call().exists(), "something of it is still there");
    }
}

/// Another run has to find all of it, whoever that is.
#[tokio::test]
async fn until_the_server_has_the_files_every_part_stays() {
    let (not_now, broken) = (StatusCode::CONFLICT, StatusCode::INTERNAL_SERVER_ERROR);
    for (says, why) in [
        ((not_now, "recording_not_there"), "the server does not find"),
        ((not_now, "job_lost"), "this run does not have the job"),
        ((broken, "internal"), "the server answers 500"),
    ] {
        let audio = Audio::new();
        let org = Org {
            says,
            ..Org::default()
        };
        audio.holds("usr_alice", (5_000, 40_000), &[(10_000, "alice-01")]);
        let parts = audio.files();
        let said = org.gets(&audio, &[(5_000, 40_000)]).await.unwrap_err();
        assert!(said.starts_with(why), "{said}");
        let files = audio.files();
        assert!(parts.iter().all(|part| files.contains(part)), "{files:?}");
    }
}

#[tokio::test]
async fn whoever_has_lost_the_job_tells_nothing_and_leaves_nothing_half_done() {
    let audio = Audio::new();
    audio.holds("usr_alice", (5_000, 40_000), &[(10_000, "alice-01")]);
    let parts = audio.files();
    let org = Org {
        job_is_lost: true,
        ..Org::default()
    };
    let said = org.gets(&audio, &[(5_000, 40_000)]).await.unwrap_err();
    assert_eq!(said, "this run does not have the job any more");
    assert_eq!(org.told(), Vec::<Value>::new());
    assert_eq!(audio.files(), parts);
}
