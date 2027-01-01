//! What the server lets this run do. What it hears needs a media server, and the sandbox has one.
use super::*;
use crate::recording::kept;
use crate::recording::tests::Here;
use crate::server::Phase;
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};
use tokio::net::TcpListener;

/// An organization server that lets everybody record and has no news. So it answers as late as it
/// was asked to. With it comes what it is asked.
async fn without_news() -> (String, mpsc::UnboundedReceiver<Value>) {
    let (hears, heard) = mpsc::unbounded_channel();
    let beat = move |Json(beat): Json<Value>| {
        let wait = beat["wait_ms"].as_u64().unwrap();
        let _ = hears.send(beat);
        async move {
            sleep(Duration::from_millis(wait)).await;
            Json(json!({"now":0,"revision":1,"recording":true,"go_on":true}))
        }
    };
    let routes = Router::new().route("/v1/scribe/jobs/call_first/heartbeat", post(beat));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    (url, heard)
}

/// To record alice.
fn job() -> Job {
    Job {
        call_id: "call_first".to_string(),
        run: "run_one".to_string(),
        phase: Phase::Capture,
        now: 0,
        lease_ms: 2_000,
        speakers: vec![Speaker {
            user_id: "usr_alice".to_string(),
            identity: "usr_alice:dev_phone".to_string(),
        }],
        join: None,
        windows: Vec::new(),
        engine: None,
    }
}

#[tokio::test]
async fn as_long_as_the_server_answers_it_may_record_without_a_pause() {
    let (url, _heard) = without_news().await;
    let server = Server::new(&url, "scribe-key").unwrap();
    let job = job();
    let (_ready, is_ready) = watch::channel(true);
    let (order, mut orders) = watch::channel(Orders::over());
    let look = async {
        orders.changed().await.unwrap();
        let mut until = orders.borrow_and_update().record_until.unwrap();
        for _ in 0..4 {
            orders.changed().await.unwrap();
            // A server that is busy may take its time as well.
            let left = until.saturating_duration_since(Instant::now());
            assert!(left > Duration::from_millis(500), "{left:?}");
            until = orders.borrow_and_update().record_until.unwrap();
        }
    };
    tokio::select! {
        () = stay(&server, &job, is_ready, order) => panic!("it does not stay"),
        () = look => {}
    }
}

/// What it gave up may reach the server after what it said instead. The server knows it by this.
#[tokio::test]
async fn whatever_it_says_has_a_higher_number_than_what_it_said_before() {
    let (url, mut heard) = without_news().await;
    let server = Server::new(&url, "scribe-key").unwrap();
    let job = job();
    let (ready, is_ready) = watch::channel(false);
    let (order, _orders) = watch::channel(Orders::over());
    let look = async {
        let answered = heard.recv().await.unwrap();
        let given_up = heard.recv().await.unwrap();
        ready.send_replace(true);
        [answered, given_up, heard.recv().await.unwrap()]
    };
    let said = tokio::select! {
        () = stay(&server, &job, is_ready, order) => panic!("it does not stay"),
        said = look => said,
    };
    let is_ready = said.each_ref().map(|beat| beat["ready"] == true);
    assert_eq!(is_ready, [false, false, true]);
    let numbers = said.map(|beat| beat["beat"].as_i64().expect("a number"));
    assert!(numbers.is_sorted_by(|one, next| one < next), "{numbers:?}");
}

/// That a track is there says nothing: the way that its sound takes may still be on its way to be open.
#[test]
fn it_hears_somebody_once_their_sound_comes_and_not_when_their_track_is_there() {
    let since = Instant::now();
    let soon = since + Duration::from_millis(900);
    let on = Microphone {
        since: Some(since),
        is_muted: false,
        came: false,
    };
    assert!(!on.is_heard(soon), "what they say now would be missing");
    assert!(Microphone { came: true, ..on }.is_heard(soon));
    // Nobody waits for the sound of somebody who is muted, or for long for one who was cut off.
    let muted = Microphone {
        is_muted: true,
        ..on
    };
    assert!(muted.is_heard(soon));
    assert!(on.is_heard(since + FIRST_SOUND));
    // Without its track nothing would come, whatever else is so.
    for one in [on, muted] {
        assert!(!Microphone { since: None, ..one }.is_heard(soon));
    }
}

/// Ten milliseconds of alice.
fn sound(until: Instant) -> Sound {
    Sound {
        who: 0,
        samples: vec![7; 160],
        until,
    }
}

/// Orders to record, or not to, that came at this moment.
fn orders(since: Instant, records: bool) -> Orders {
    Orders {
        since,
        record_until: records.then(|| since + Duration::from_secs(10)),
        go_on: true,
    }
}

/// How much of alice is written down when `heard` waited while `before` gave way to `now`.
async fn written(heard: &[Instant], before: Orders, now: Orders) -> usize {
    let (here, job) = (Here::new(), job());
    let dir = here.0.join(&job.call_id);
    let (url, _heard) = without_news().await;
    let server = Server::new(&url, "scribe-key").unwrap();
    // The answer says what time it is there.
    server.heartbeat(&job, true, None).await.unwrap();
    let mut notes = Notes::new(&server, &job, dir.clone());
    let (say, mut sounds) = mpsc::channel(WAITING);
    for until in heard {
        say.send(sound(*until)).await.unwrap();
    }
    notes.catch_up(&mut sounds, before, now).unwrap();
    notes.finish().await.unwrap();
    let kept = kept(&dir, "usr_alice").unwrap().unwrap_or_default();
    kept.iter().map(|one| one.read().unwrap().len()).sum()
}

/// Sound and orders come side by side, and it is chance which of them is looked at first.
#[tokio::test]
async fn what_held_when_it_was_heard_decides_whether_it_is_written_down() {
    let order = Instant::now();
    let earlier = |ms| order.checked_sub(Duration::from_millis(ms)).unwrap();
    let begun = earlier(1_000);
    let heard = [
        earlier(20),
        earlier(10),
        order,
        order + Duration::from_millis(10),
        order + Duration::from_millis(20),
    ];
    let (yes, no) = (orders(order, true), orders(order, false));
    assert_eq!(
        written(&heard, orders(begun, false), yes).await,
        3 * 160,
        "what was heard since it may be recorded"
    );
    assert_eq!(
        written(&heard, orders(begun, true), no).await,
        2 * 160,
        "what was heard until it might not be any more"
    );
    assert_eq!(written(&heard, orders(begun, true), yes).await, 5 * 160);
    assert_eq!(written(&heard, orders(begun, false), no).await, 0);
}
