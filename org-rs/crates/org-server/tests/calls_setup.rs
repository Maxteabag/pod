//! What the operator sets up for calls: what of it is taken and what is refused before anybody can
//! call, what the media server is asked and how its answers are taken, and what the operator is
//! told of what does not work.
use livekit::{Asked, LiveKit};
use org_calls::livekit::LiveKit as Client;
use org_core::calls::{Calls, Key, Locality, MediaServer};
use org_core::ApiError;
use serde_json::{json, Value};
use sfu::{KEY, SCRIBE, SECRET};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

#[path = "calls_setup/livekit.rs"]
mod livekit;
#[path = "calls/sfu.rs"]
mod sfu;

const PLACE: &str = "wss://calls.example.test";

/// The files of an operator.
struct Files(PathBuf);

impl Files {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("calls-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir(&dir).unwrap();
        let files = Self(dir);
        files.with("key", &format!("# of the media server\n{KEY}: {SECRET}\n"));
        files.with("scribe", SCRIBE);
        files
    }

    /// A file that this server alone can read.
    fn with(&self, name: &str, text: &str) -> String {
        let path = self.0.join(name);
        std::fs::write(&path, text).unwrap();
        self.mode(name, 0o600);
        path.to_str().unwrap().to_string()
    }

    fn mode(&self, name: &str, mode: u32) {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(self.0.join(name), mode).unwrap();
    }

    /// `POD_ORG_CALLS` with these files, changed by `more`.
    fn calls(&self, more: Value) -> String {
        let mut set = json!({"provider":"livekit","url":PLACE,"key_file":self.0.join("key")});
        let more = more.as_object().unwrap().clone();
        set.as_object_mut().unwrap().extend(more);
        set.to_string()
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn configured(set: &[(&str, &str)]) -> Result<Option<Calls>, ApiError> {
    org_calls::configured(|name| {
        let found = set.iter().find(|(set, _)| *set == name);
        found.map(|(_, value)| value.to_string())
    })
}

/// Why it is not taken.
#[track_caller]
fn refused(set: &[(&str, &str)]) -> String {
    match configured(set) {
        Ok(calls) => panic!("{set:?} is taken: {}", calls.is_some()),
        Err(err) => err.message,
    }
}

const STT: [(&str, &str); 3] = [
    ("POD_ORG_STT_URL", "http://127.0.0.1:9000"),
    ("POD_ORG_STT_MODEL", "example"),
    ("POD_ORG_STT_LOCALITY", "local"),
];

#[test]
fn the_operator_names_the_media_server_and_the_engine() {
    let files = Files::new();
    assert!(configured(&[]).unwrap().is_none());
    // Without a media server there are no calls, whatever else is set.
    assert!(configured(&STT).unwrap().is_none());

    let own = files.calls(json!({"api_url":"http://livekit:7880"}));
    let calls = configured(&[("POD_ORG_CALLS", &own)]).unwrap().unwrap();
    assert_eq!(calls.url, PLACE);
    assert_eq!(
        (calls.key.id.as_str(), calls.key.secret.as_str()),
        (KEY, SECRET)
    );
    assert!(calls.scribe.is_none());

    // A cloud is one more address.
    let cloud =
        json!({"url":"wss://example.livekit.cloud/","scribe_key_file":files.0.join("scribe")});
    let cloud = files.calls(cloud);
    let mut set = STT.to_vec();
    set.push(("POD_ORG_CALLS", &cloud));
    let calls = configured(&set).unwrap().unwrap();
    assert_eq!(calls.url, "wss://example.livekit.cloud");
    let scribe = calls.scribe.unwrap();
    assert!(scribe.is_scribe(SCRIBE) && !scribe.is_scribe(SECRET));
    assert_eq!(scribe.speech.url.as_str(), "http://127.0.0.1:9000/");
    assert_eq!(scribe.speech.locality, Locality::Local);
}

#[test]
fn what_cannot_work_or_is_not_safe_is_refused_and_named() {
    let files = Files::new();
    let short = files.with("short", "name: too-short");
    let nameless = files.with("nameless", SECRET);
    let scribe = files.0.join("scribe");
    for (more, words) in [
        (json!({"provider":"other"}), "expected `livekit`"),
        (json!({"room":"x"}), "unknown field"),
        (
            json!({"url":"https://calls.example.test"}),
            "url: it begins with wss://",
        ),
        // What the apps send there lets its reader in.
        (
            json!({"url":"ws://calls.example.test"}),
            "url: an address outside",
        ),
        (
            json!({"api_url":"http://calls.example.test"}),
            "api_url: an address outside",
        ),
        (
            json!({"key_file":files.0.join("none")}),
            "key_file: cannot read",
        ),
        (json!({"key_file":short}), "key_file"),
        (json!({"key_file":nameless}), "key_file"),
    ] {
        let set = files.calls(more);
        let said = refused(&[("POD_ORG_CALLS", &set)]);
        assert!(
            said.starts_with("POD_ORG_CALLS") && said.contains(words),
            "{said}"
        );
        assert!(
            !said.contains(SECRET) && !said.contains("too-short"),
            "{said}"
        );
    }

    let plain = files.calls(json!({}));
    let full = files.calls(json!({ "scribe_key_file": scribe }));
    for (left_out, value, calls, words) in [
        (
            "POD_ORG_STT_LOCALITY",
            None,
            &full,
            "POD_ORG_STT_LOCALITY: is missing",
        ),
        (
            "POD_ORG_STT_LOCALITY",
            Some("nearby"),
            &full,
            "is 'local' or 'hosted'",
        ),
        (
            "POD_ORG_STT_MODEL",
            None,
            &full,
            "POD_ORG_STT_MODEL: is missing",
        ),
        (
            "POD_ORG_STT_URL",
            Some("http://example.test"),
            &full,
            "POD_ORG_STT_URL",
        ),
        // An engine that nobody can be sent to is a mistake, and not a choice.
        ("", None, &plain, "scribe_key_file is missing"),
    ] {
        let mut set = STT.to_vec();
        set.retain(|(name, _)| *name != left_out);
        set.extend(value.map(|value| (left_out, value)));
        set.push(("POD_ORG_CALLS", calls));
        let said = refused(&set);
        assert!(said.contains(words), "{said}");
    }

    files.mode("key", 0o640);
    assert!(refused(&[("POD_ORG_CALLS", &plain)]).contains("others can read"));
}

fn client(place: &str, secret: &str) -> Client {
    let key = Key {
        id: KEY.to_string(),
        secret: secret.to_string(),
    };
    Client::new(&format!("http://{place}"), key).unwrap()
}

#[tokio::test]
async fn the_media_server_is_asked_with_no_more_leave_than_it_takes() {
    let (livekit, place) = LiveKit::start().await;
    let server = client(&place, SECRET);
    server.open("call_one").await.unwrap();
    let room = json!({"roomAdmin":true,"room":"call_one"});
    let all = json!({"roomCreate":true,"roomList":true});
    let twirp = |method: &str| format!("/twirp/livekit.RoomService/{method}");
    let asked = |method: &str, may: &Value, body: Value| (twirp(method), may.clone(), body);

    assert_eq!(server.present("call_one").await, Ok(Some(vec![])));
    let two = ["usr_a:dev_a", "usr_b:dev_b"].map(String::from);
    livekit
        .rooms
        .lock()
        .unwrap()
        .insert("call_one".to_string(), two.to_vec());
    assert_eq!(server.present("call_one").await, Ok(Some(two.to_vec())));
    server.remove("call_one", "usr_b:dev_b").await.unwrap();
    assert_eq!(
        server.present("call_one").await,
        Ok(Some(vec![two[0].clone()]))
    );
    server.close("call_one").await.unwrap();
    assert_eq!(server.present("call_one").await, Ok(None));

    let given = livekit.asked.lock().unwrap();
    let given = given.iter().map(|Asked { path, leave, body }| {
        let time = leave["exp"].as_i64().unwrap() - leave["nbf"].as_i64().unwrap();
        assert!((1..=120).contains(&time), "{leave}");
        assert_eq!(leave["iss"], KEY);
        (path.clone(), leave["video"].clone(), body.clone())
    });
    let there = || asked("ListParticipants", &room, json!({"room":"call_one"}));
    let is_there = || asked("ListRooms", &all, json!({"names":["call_one"]}));
    let expected = [
        asked(
            "CreateRoom",
            &all,
            json!({"name":"call_one","empty_timeout":120,"departure_timeout":60,
                "max_participants":3}),
        ),
        there(),
        is_there(),
        there(),
        asked(
            "RemoveParticipant",
            &room,
            json!({"room":"call_one","identity":"usr_b:dev_b"}),
        ),
        there(),
        asked("DeleteRoom", &all, json!({"room":"call_one"})),
        there(),
        is_there(),
    ];
    assert_eq!(given.collect::<Vec<_>>(), expected);
}

/// What is gone needs no ending. But a server that does not answer has not said that anybody is
/// gone, and a call does not end by its silence.
#[tokio::test]
async fn silence_is_not_taken_for_an_empty_room() {
    let (livekit, place) = LiveKit::start().await;
    let server = client(&place, SECRET);
    server.close("call_none").await.unwrap();
    server.remove("call_none", "usr_a:dev_a").await.unwrap();

    let fails = async |server: &Client, words: &str| {
        for why in [
            server.open("call_one").await.err(),
            server.close("call_one").await.err(),
            server.present("call_one").await.err(),
            server.remove("call_one", "usr_a:dev_a").await.err(),
        ] {
            let why = why.expect(words).0;
            assert!(why.contains(words) && !why.contains(SECRET), "{why}");
        }
    };
    fails(&client(&place, "the-secret-of-another-media-server"), "401").await;
    for (status, words) in [(500, "500"), (307, "307")] {
        let status = axum::http::StatusCode::from_u16(status).unwrap();
        *livekit.instead.lock().unwrap() = Some(status);
        fails(&server, words).await;
    }
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let nobody = free.local_addr().unwrap().to_string();
    drop(free);
    fails(&client(&nobody, SECRET), "error sending request").await;
}

/// The server as an operator runs it.
struct Server {
    child: Child,
    place: String,
}

impl Server {
    async fn start(files: &Files, calls: &str) -> Self {
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let place = free.local_addr().unwrap().to_string();
        drop(free);
        let child = Command::new(env!("CARGO_BIN_EXE_pod-org-host"))
            .env_clear()
            .env("POD_ORG_CALLS", calls)
            .env("POD_ORG_BOOTSTRAP_TOKEN", "synthetic-bootstrap-token")
            .arg("serve")
            .arg("--data")
            .arg(files.0.join("data"))
            .args(["--listen", &place])
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let server = Self { child, place };
        let until = Instant::now() + Duration::from_secs(20);
        while reqwest::get(server.at("/healthz")).await.is_err() {
            assert!(Instant::now() < until, "the server did not start");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        server
    }

    fn at(&self, path: &str) -> String {
        format!("http://{}{path}", self.place)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// What the doctor says, and whether it is content. It runs beside the server, in the same place.
async fn doctor(files: &Files, calls: &str) -> (bool, Value) {
    let mut ask = Command::new(env!("CARGO_BIN_EXE_pod-org-host"));
    ask.env_clear().env("POD_ORG_CALLS", calls);
    ask.args(["doctor", "calls", "--data"])
        .arg(files.0.join("data"));
    // The media server that it asks is in this process.
    let said = tokio::task::spawn_blocking(move || ask.output());
    let said = said.await.unwrap().unwrap();
    let text = String::from_utf8(said.stdout).unwrap();
    assert!(!text.contains(SECRET) && said.stderr.is_empty(), "{text}");
    (said.status.success(), serde_json::from_str(&text).unwrap())
}

/// The part that fails, and why.
#[track_caller]
fn fails((content, said): &(bool, Value)) -> (String, String) {
    assert!(!content && said["ok"] == false, "{said}");
    let parts = said["parts"].as_array().unwrap();
    let failed: Vec<_> = parts.iter().filter(|part| part["ok"] == false).collect();
    assert_eq!(failed.len(), 1, "{said}");
    let word = |name: &str| failed[0][name].as_str().unwrap().to_string();
    (word("part"), word("why"))
}

#[tokio::test]
async fn the_doctor_names_the_part_that_does_not_work() {
    let files = Files::new();
    let (livekit, place) = LiveKit::start().await;
    let here = json!({"url":format!("ws://{place}")});
    let calls = files.calls(here.clone());
    let server = Server::start(&files, &calls).await;
    let hook = server.at("/v1/calls/webhook");
    *livekit.webhook.lock().unwrap() = Some(hook);

    let (content, said) = doctor(&files, &calls).await;
    assert!(content, "{said}");
    let parts = ["settings", "media_server", "ways_in", "webhook"];
    let good = parts.map(|part| json!({"part":part,"ok":true}));
    assert_eq!(said, json!({"ok":true,"parts":good}));
    // It leaves nothing behind.
    assert!(livekit.rooms.lock().unwrap().is_empty());

    let (part, why) = fails(&doctor(&files, "").await);
    assert_eq!(part, "settings", "{why}");
    files.with(
        "other",
        &format!("{KEY}: the-secret-of-another-media-server"),
    );
    let mut other = here;
    other["key_file"] = json!(files.0.join("other"));
    let (part, why) = fails(&doctor(&files, &files.calls(other)).await);
    assert!(
        part == "media_server" && why.contains("401"),
        "{part}: {why}"
    );
    // The apps connect elsewhere than this server asks.
    let astray = json!({"url":"ws://127.0.0.1:9","api_url":format!("http://{place}")});
    let (part, why) = fails(&doctor(&files, &files.calls(astray)).await);
    assert!(
        part == "ways_in" && why.contains("ws://127.0.0.1:9"),
        "{part}: {why}"
    );
    // Nobody tells the server.
    *livekit.webhook.lock().unwrap() = None;
    let (part, why) = fails(&doctor(&files, &calls).await);
    assert!(
        part == "webhook" && why.contains("/v1/calls/webhook"),
        "{part}: {why}"
    );
}
