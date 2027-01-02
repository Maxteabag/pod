//! The program as an operator starts it, and a server that only listens to what it asks.
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout};

/// A directory of its own and the program, which both go with the test.
struct Started(PathBuf, Option<Child>);

impl Drop for Started {
    fn drop(&mut self) {
        if let Some(mut program) = self.1.take() {
            let _ = program.kill();
            let _ = program.wait();
        }
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn it_says_why_it_cannot_record_and_notices_by_itself_that_it_can() {
    let (asks, mut asked) = mpsc::unbounded_channel();
    let next = move |Json(ask): Json<Value>| {
        let _ = asks.send(ask);
        async {
            sleep(Duration::from_millis(20)).await;
            Json(json!({ "job": null }))
        }
    };
    let routes = Router::new().route("/v1/scribe/jobs", post(next));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });

    let dir = format!("pod-org-scribe-faults-{}", std::process::id());
    let mut here = Started(std::env::temp_dir().join(dir), None);
    fs::create_dir_all(&here.0).unwrap();
    let (key, audio) = (here.0.join("key"), here.0.join("calls"));
    fs::write(&key, "scribe-key").unwrap();
    fs::set_permissions(&key, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&audio, "no directory").unwrap();
    let mut program = Command::new(env!("CARGO_BIN_EXE_pod-org-scribe"));
    program
        .env("POD_ORG_SCRIBE_SERVER", url)
        .env("POD_ORG_SCRIBE_KEY_FILE", &key)
        .env("POD_ORG_CALLS_AUDIO", &audio);
    here.1 = Some(program.spawn().unwrap());

    let patience = Duration::from_secs(20);
    let first = timeout(patience, asked.recv()).await.unwrap().unwrap();
    assert_eq!(first["fault"], "failed");
    fs::remove_file(&audio).unwrap();
    let again = async { while asked.recv().await.unwrap()["fault"] != Value::Null {} };
    timeout(patience, again).await.expect("it records again");
}
