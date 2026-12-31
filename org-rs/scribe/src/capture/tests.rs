//! What the server lets this run do. What it hears needs a media server, and the sandbox has one.
use super::*;
use crate::server::Phase;
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};
use tokio::net::TcpListener;

/// An organization server that lets everybody record and has no news. So it answers as late as it
/// was asked to.
async fn without_news() -> String {
    let beat = |Json(beat): Json<Value>| async move {
        let wait = beat["wait_ms"].as_u64().unwrap();
        sleep(Duration::from_millis(wait)).await;
        Json(json!({"now":0,"revision":1,"recording":true,"go_on":true}))
    };
    let routes = Router::new().route("/v1/scribe/jobs/call_first/heartbeat", post(beat));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
    url
}

#[tokio::test]
async fn as_long_as_the_server_answers_it_may_record_without_a_pause() {
    let server = Server::new(&without_news().await, "scribe-key").unwrap();
    let job = Job {
        call_id: "call_first".to_string(),
        run: "run_one".to_string(),
        phase: Phase::Capture,
        now: 0,
        lease_ms: 2_000,
        speakers: Vec::new(),
        join: None,
        windows: Vec::new(),
        engine: None,
    };
    let (_ready, is_ready) = watch::channel(true);
    let (order, mut orders) = watch::channel(OVER);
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
