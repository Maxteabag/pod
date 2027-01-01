//! What a start of the program does to an organization, and what keeps it from starting.
use org_core::AppState;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Lines};
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};

const BOOTSTRAP: &str = "synthetic-bootstrap-token";

/// It runs until it is dropped.
struct Server {
    process: Child,
    url: String,
    /// Kept open for as long as it may say something.
    _said: Lines<BufReader<ChildStdout>>,
}

impl Server {
    fn start(data: &Path, settings: &[(&str, &str)]) -> Self {
        let mut process = Command::new(env!("CARGO_BIN_EXE_pod-org-host"))
            .env_clear()
            .env("POD_ORG_BOOTSTRAP_TOKEN", BOOTSTRAP)
            .envs(settings.iter().copied())
            .args(["serve", "--listen", "127.0.0.1:0", "--data"])
            .arg(data)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut said = BufReader::new(process.stdout.take().unwrap()).lines();
        let address = said.find_map(|line| {
            let ready = line.unwrap();
            let ready = ready.strip_prefix("pod-org-host listening on ")?;
            Some(ready.split_once(' ')?.0.to_string())
        });
        Self {
            process,
            url: format!("http://{}", address.expect("the server did not start")),
            _said: said,
        }
    }

    async fn ask(&self, method: &str, path: &str, who: &str, body: Value) -> reqwest::Response {
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let asked = client.request(method.parse().unwrap(), format!("{}{path}", self.url));
        let answer = asked.bearer_auth(who).json(&body).send().await.unwrap();
        assert_eq!(answer.status(), 200, "{path}");
        answer
    }

    /// The access token of whoever sets the organization up.
    async fn found(&self) -> String {
        let owner = json!({
            "bootstrap_token": BOOTSTRAP, "display_name": "Carol",
            "email": "carol@example.test", "device_name": "test", "device_kind": "app"
        });
        let owner = self.ask("POST", "/v1/auth/bootstrap", "", owner).await;
        let owner: Value = owner.json().await.unwrap();
        owner["access_token"].as_str().unwrap().to_string()
    }

    /// What a Host is told of contact details and of an agent's reading, and the tag of it.
    async fn rules(&self, who: &str) -> ([String; 2], String) {
        let bundle = self.ask("GET", "/v1/bundle", who, Value::Null).await;
        let tag = bundle.headers()["etag"].to_str().unwrap().to_string();
        let bundle: Value = bundle.json().await.unwrap();
        let rules = ["contact_details", "personal_agent_read"];
        (rules.map(|rule| bundle[rule].as_str().unwrap().into()), tag)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// A company decides for its members. Where a person set the organization up for themselves, nobody
/// is there to do it, and they would look in vain for who forbids them something.
#[tokio::test]
async fn a_persons_own_organization_leaves_to_them_what_nobody_decided() {
    let data = std::env::temp_dir().join(format!("org-own-{}", uuid::Uuid::new_v4()));
    let own = [("POD_ORG_PERSONAL", "true")];

    // It may have run for a while before somebody says so.
    let server = Server::start(&data, &[]);
    let carol = server.found().await;
    let (rules, before) = server.rules(&carol).await;
    assert_eq!(rules, ["scrub", "never"]);
    drop(server);

    let server = Server::start(&data, &own);
    let (rules, tag) = server.rules(&carol).await;
    assert_eq!(rules, ["owner_decides", "owner_decides"]);
    // A Host that has the rules from before asks by their tag, and has to be given these.
    assert_ne!(tag, before);

    // What they close stays closed, and a start changes nothing more.
    let closed = json!({"personal_agent_read":"never"});
    server.ask("PUT", "/v1/policies/org", &carol, closed).await;
    let closed = server.rules(&carol).await;
    assert_eq!(closed.0, ["owner_decides", "never"]);
    drop(server);
    let server = Server::start(&data, &own);
    assert_eq!(server.rules(&carol).await, closed);
    drop(server);
    std::fs::remove_dir_all(data).unwrap();
}

/// A failed second process must leave the serving process's bootstrap intact.
#[test]
fn occupied_listener_cannot_rotate_an_unclaimed_orgs_bootstrap_token() {
    let dir = std::env::temp_dir().join(format!("org-bind-{}", uuid::Uuid::new_v4()));
    let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let (state, _) = AppState::open(&dir, Some("Original"), Some("original-test-only")).unwrap();
    let hash = state.db.get_meta("bootstrap_token_hash").unwrap().unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_pod-org-host"))
        .env_clear()
        .env("POD_ORG_BOOTSTRAP_TOKEN", "competing-test-only")
        .arg("serve")
        .arg("--data")
        .arg(&dir)
        .arg("--listen")
        .arg(socket.local_addr().unwrap().to_string())
        .args(["--org-name", "Replacement"])
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("failed to bind"));
    let after = state.db.get_meta("bootstrap_token_hash").unwrap().unwrap();
    assert!(hash == after);
    assert_eq!(state.db.get_meta("org_name").unwrap().unwrap(), "Original");
    drop(state);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Otherwise invitations would lead nowhere, or the rules would be a company's, and nobody would
/// know why.
#[test]
fn a_setting_that_it_cannot_use_keeps_the_server_from_starting() {
    for (setting, value) in [
        ("POD_ORG_PUBLIC_URL", "http://org.example.test"),
        ("POD_ORG_PERSONAL", "carol"),
        ("POD_ORG_MAX_FILE_MIB", "1 GiB"),
    ] {
        does_not_start(setting, value);
    }
}

#[track_caller]
fn does_not_start(setting: &str, value: &str) {
    let dir = std::env::temp_dir().join(format!("org-setting-{}", uuid::Uuid::new_v4()));
    let mut server = Command::new(env!("CARGO_BIN_EXE_pod-org-host"))
        .env_clear()
        .env(setting, value)
        .args(["serve", "--listen", "127.0.0.1:0", "--data"])
        .arg(&dir)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let started = std::time::Instant::now();
    while server.try_wait().unwrap().is_none() && started.elapsed().as_secs() < 20 {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let runs = server.try_wait().unwrap().is_none();
    let _ = server.kill();
    let result = server.wait_with_output().unwrap();
    let _ = std::fs::remove_dir_all(dir);
    assert!(!runs && !result.status.success(), "{setting}");
    let said = String::from_utf8_lossy(&result.stderr);
    assert!(said.contains(setting), "{said}");
}
