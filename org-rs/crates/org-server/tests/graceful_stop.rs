//! Service managers and container runtimes stop the server with SIGTERM.
use serde_json::{json, Value};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const BOOTSTRAP: &str = "synthetic-bootstrap-token";

struct Server {
    child: Child,
    root: std::path::PathBuf,
    base: String,
}

impl Server {
    async fn start() -> Self {
        let root = std::env::temp_dir().join(format!("org-stop-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir(&root).unwrap();
        // The server announces the address it was given, so it is given a port that was free.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let child = Command::new(env!("CARGO_BIN_EXE_pod-org-host"))
            .env_clear()
            .env("POD_ORG_BOOTSTRAP_TOKEN", BOOTSTRAP)
            .arg("serve")
            .arg("--data")
            .arg(&root)
            .args(["--listen", &format!("127.0.0.1:{port}")])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let server = Self {
            child,
            root,
            base: format!("http://127.0.0.1:{port}"),
        };
        let deadline = Instant::now() + Duration::from_secs(20);
        while reqwest::get(format!("{}/healthz", server.base))
            .await
            .is_err()
        {
            assert!(Instant::now() < deadline, "the server did not start");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        server
    }

    async fn post(&self, path: &str, token: &str, body: Value) -> Value {
        let answer = reqwest::Client::new()
            .post(format!("{}{path}", self.base))
            .bearer_auth(token)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert!(answer.status().is_success(), "{path}: {}", answer.status());
        answer.json().await.unwrap()
    }

    /// The exit code, and how long the stop took. A process that a signal ended has no code.
    async fn terminate(&mut self) -> (Option<i32>, Duration) {
        let asked = Instant::now();
        let pid = self.child.id().to_string();
        let sent = Command::new("kill").args(["-TERM", &pid]).status();
        assert!(sent.unwrap().success());
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return (status.code(), asked.elapsed());
            }
            assert!(
                asked.elapsed() < Duration::from_secs(20),
                "the server did not stop"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[tokio::test]
async fn sigterm_ends_an_idle_server_at_once() {
    let mut server = Server::start().await;
    let (code, took) = server.terminate().await;
    assert_eq!(code, Some(0));
    assert!(took < Duration::from_secs(4), "{took:?}");
}

#[tokio::test]
async fn an_open_event_stream_does_not_hold_the_stop_up() {
    let mut server = Server::start().await;
    let owner = json!({
        "bootstrap_token": BOOTSTRAP, "display_name": "Owner",
        "email": "owner@example.test", "device_name": "test"
    });
    let session = server.post("/v1/auth/bootstrap", "", owner).await;
    let token = session["access_token"].as_str().unwrap();
    let room = server
        .post("/v1/rooms", token, json!({"name": "ops"}))
        .await;
    let id = room["room_id"].as_str().unwrap();
    let stream = reqwest::Client::new()
        .get(format!("{}/v1/rooms/{id}/events", server.base))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    assert_eq!(stream.status(), 200);

    let (code, _) = server.terminate().await;
    assert_eq!(code, Some(0));
    drop(stream);
}
