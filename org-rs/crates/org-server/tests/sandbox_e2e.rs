//! Two organizations, each a `pod-org-host` process with a data directory of its own. They are
//! set up and used over loopback, as an agent does it: no identity provider, only the bootstrap
//! token, an invitation link and the API.
use axum::body::Bytes;
use futures_util::stream;
use org_core::{canonical_json_bytes, sha256_hex, OrgSigningKey};
use reqwest::{Client, Method, Response};
use serde_json::{json, Value};
use sse::Events;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Lines, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

#[path = "live_artifacts/sse.rs"]
mod sse;

const BOOTSTRAP: &str = "synthetic-bootstrap-token";
/// The largest file, where the operator says nothing else.
const LIMIT: u64 = 1024 * 1024 * 1024;
/// Where the members find it.
const PUBLIC: &str = "https://org.example.test";

struct Person {
    id: String,
    token: String,
    refresh: String,
}

impl Person {
    fn signed_in(answer: &Value) -> Self {
        let text = |value: &Value| value.as_str().unwrap().to_string();
        Self {
            id: text(&answer["user"]["id"]),
            token: text(&answer["access_token"]),
            refresh: text(&answer["refresh_token"]),
        }
    }
}

struct Host {
    process: Child,
    url: String,
    org_id: String,
    client: Client,
    /// What it says after it started. Kept open for as long as it may say something.
    said: Lines<BufReader<ChildStdout>>,
    // Kept for as long as the process works on it.
    data: Rc<Data>,
}

impl Host {
    fn start(name: &str, data: &Rc<Data>) -> Self {
        let mut file = File::options();
        let complaints = file.create(true).append(true).open(data.complaints());
        let mut process = Command::new(env!("CARGO_BIN_EXE_pod-org-host"))
            .env_clear()
            .env("POD_ORG_BOOTSTRAP_TOKEN", BOOTSTRAP)
            .env("POD_ORG_PUBLIC_URL", PUBLIC)
            .arg("serve")
            .arg("--data")
            .arg(&data.0)
            .args(["--listen", "127.0.0.1:0", "--org-name", name])
            .stdout(Stdio::piped())
            .stderr(complaints.unwrap())
            .spawn()
            .unwrap();
        let mut said = BufReader::new(process.stdout.take().unwrap()).lines();
        let ready = said
            .find_map(|line| {
                let line = line.unwrap();
                let ready = line.strip_prefix("pod-org-host listening on ")?;
                Some(ready.to_string())
            })
            .expect("the server did not start");
        let (address, org) = ready.split_once(" (org_id=").unwrap();
        Self {
            process,
            url: format!("http://{address}"),
            org_id: org.trim_end_matches(')').to_string(),
            client: Client::builder().no_proxy().build().unwrap(),
            said,
            data: data.clone(),
        }
    }

    /// Asked to stop as a service manager does it. Returns everything that it said since it started.
    async fn stop(mut self) -> String {
        let pid = self.process.id().to_string();
        let sent = Command::new("kill").args(["-TERM", &pid]).status();
        assert!(sent.unwrap().success());
        let asked = Instant::now();
        while self.process.try_wait().unwrap().is_none() {
            assert!(asked.elapsed() < Duration::from_secs(20), "still running");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let mut said: String = self.said.by_ref().map(Result::unwrap).collect();
        said += &fs::read_to_string(self.data.complaints()).unwrap();
        said
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        token: &str,
        if_match: Option<u64>,
        body: Value,
    ) -> Response {
        let mut request = self
            .client
            .request(method, format!("{}{path}", self.url))
            .bearer_auth(token);
        if let Some(revision) = if_match {
            request = request.header("if-match", format!("\"{revision}\""));
        }
        if !body.is_null() {
            request = request.json(&body);
        }
        request.send().await.unwrap()
    }

    async fn expect(
        &self,
        request: (Method, &str),
        token: &str,
        body: Value,
        status: u16,
    ) -> Value {
        let (method, path) = request;
        let answer = self.send(method, path, token, None, body).await;
        assert_eq!(answer.status(), status, "{path}");
        answer.json().await.unwrap_or(Value::Null)
    }

    async fn get(&self, path: &str, who: &Person) -> Value {
        self.expect((Method::GET, path), &who.token, Value::Null, 200)
            .await
    }

    async fn post(&self, path: &str, who: &Person, body: Value, status: u16) -> Value {
        self.expect((Method::POST, path), &who.token, body, status)
            .await
    }

    async fn put(&self, artifact: &Value, who: &Person, seen: u64, content: &str) -> Response {
        let path = format!("/v1/artifacts/{}", artifact["id"].as_str().unwrap());
        let body = json!({"content":content});
        self.send(Method::PUT, &path, &who.token, Some(seen), body)
            .await
    }

    async fn upload(&self, who: &Person, content_type: &str, bytes: &[u8]) -> Value {
        let answer = self
            .client
            .post(format!("{}/v1/media", self.url))
            .bearer_auth(&who.token)
            .header("content-type", content_type)
            .body(bytes.to_vec())
            .send()
            .await
            .unwrap();
        assert_eq!(answer.status(), 201);
        answer.json().await.unwrap()
    }

    async fn listen(&self, path: &str, who: &Person, place: &str) -> Events {
        let mut request = self
            .client
            .get(format!("{}{path}", self.url))
            .bearer_auth(&who.token);
        if !place.is_empty() {
            request = request.header("last-event-id", place);
        }
        let answer = request.send().await.unwrap();
        assert_eq!(answer.status(), 200);
        Events::new(stream::unfold(answer, |mut answer| async move {
            let chunk: Option<Bytes> = answer.chunk().await.ok().flatten();
            chunk.map(|chunk| (chunk, answer))
        }))
    }

    /// The first person, by the token the server was started with.
    async fn found(&self, name: &str) -> Person {
        let body = json!({
            "bootstrap_token": BOOTSTRAP, "display_name": name,
            "email": format!("{name}@example.test"), "device_name": "sandbox"
        });
        let path = "/v1/auth/bootstrap";
        let first = self
            .expect((Method::POST, path), "", body.clone(), 200)
            .await;
        self.expect((Method::POST, path), "", body, 409).await;
        Person::signed_in(&first)
    }

    async fn invite(&self, by: &Person, name: &str, rooms: &[&str]) -> String {
        let body = json!({
            "display_name":name,"email":format!("{name}@example.test"),"room_ids":rooms
        });
        let invite = self.post("/v1/invites", by, body, 201).await;
        invite["join_url"].as_str().unwrap().to_string()
    }

    /// Joins by nothing but the link.
    async fn join(&self, link: &str) -> Person {
        assert_eq!(field(link, "org_id"), self.org_id);
        assert_eq!(field(link, "url"), "https%3A%2F%2Forg.example.test");
        let body = json!({"code":field(link, "code"),"device_name":"sandbox"});
        let joined = self
            .expect((Method::POST, "/v1/auth/join"), "", body, 200)
            .await;
        Person::signed_in(&joined)
    }

    async fn public_key(&self) -> String {
        let path = format!("/v1/peers/{}/card", self.org_id);
        let card = self
            .expect((Method::GET, &path), "", Value::Null, 200)
            .await;
        card["public_key"].as_str().unwrap().to_string()
    }

    async fn audited(&self, owner: &Person) {
        let verdict = self.get("/v1/audit/verify", owner).await;
        assert_eq!(verdict["ok"], true);
        assert!(verdict["checked"].as_u64().unwrap() > 0);
    }
}

/// A field of an invitation, as it stands in the link.
fn field<'a>(link: &'a str, name: &str) -> &'a str {
    let query = link.strip_prefix("pod://org-join?").unwrap();
    let mut pairs = query.split('&');
    pairs
        .find_map(|pair| pair.strip_prefix(name)?.strip_prefix('='))
        .unwrap()
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

struct Data(PathBuf);

impl Data {
    fn new() -> Rc<Self> {
        let name = format!("org-sandbox-{}", uuid::Uuid::new_v4().simple());
        let path = std::env::temp_dir().join(name);
        fs::create_dir(&path).unwrap();
        Rc::new(Self(path))
    }

    /// A file beside the data, for what the server complains of.
    fn complaints(&self) -> PathBuf {
        self.0.with_extension("log")
    }
}

impl Drop for Data {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
        let _ = fs::remove_file(self.complaints());
    }
}

/// An artifact without what it says of its reader.
fn for_anybody(mut artifact: Value) -> Value {
    let sharing = artifact.as_object_mut().unwrap().remove("sharing");
    assert!(sharing.is_some(), "{artifact}");
    artifact
}

/// `alice` founded this one and `bob` joined it. The room is theirs.
struct Org {
    host: Host,
    alice: Person,
    bob: Person,
    room: String,
    data: Rc<Data>,
}

async fn org(name: &str) -> Org {
    let data = Data::new();
    let host = Host::start(name, &data);
    let alice = host.found("alice").await;
    let room = json!({"name":"room-shared","kind":"group"});
    let room = host.post("/v1/rooms", &alice, room, 201).await;
    let room = room["room_id"].as_str().unwrap().to_string();
    let bob = host.join(&host.invite(&alice, "bob", &[&room]).await).await;
    Org {
        host,
        alice,
        bob,
        room,
        data,
    }
}

fn signed_by(key: &str, message: &Value) -> bool {
    let mut unsigned = message.clone();
    let signature = unsigned.as_object_mut().unwrap().remove("org_signature");
    let signature = signature.unwrap();
    let bytes = canonical_json_bytes(&unsigned);
    OrgSigningKey::verify_b64(key, &bytes, signature.as_str().unwrap())
}

#[tokio::test]
async fn an_organization_is_set_up_with_a_token_and_a_link() {
    let Org {
        host, alice, bob, ..
    } = org("org-alpha").await;
    for (who, name, role) in [(&alice, "alice", "org_owner"), (&bob, "bob", "member")] {
        let me = host.get("/v1/me", who).await;
        assert_eq!(
            (&me["display_name"], &me["role"]),
            (&json!(name), &json!(role))
        );
    }
    // A link is good for one person, once.
    let link = host.invite(&alice, "agent-bob", &[]).await;
    host.join(&link).await;
    let body = json!({"code":field(&link, "code"),"device_name":"sandbox"});
    host.expect((Method::POST, "/v1/auth/join"), "", body, 409)
        .await;

    let key = host.public_key().await;
    for path in ["/v1/bundle", "/v1/policy/bundle"] {
        let mut bundle = host.get(path, &bob).await;
        assert_eq!(bundle["user_id"], bob.id);
        let signature = bundle.as_object_mut().unwrap().remove("signature").unwrap();
        let bytes = canonical_json_bytes(&bundle);
        let signature = signature.as_str().unwrap();
        assert!(OrgSigningKey::verify_b64(&key, &bytes, signature), "{path}");
    }
    host.audited(&alice).await;
}

#[tokio::test]
async fn an_invitation_by_https_leaves_its_code_nowhere() {
    let Org {
        host, alice, data, ..
    } = org("org-alpha").await;
    let body = json!({"display_name":"erin","email":"erin@example.test"});
    let invite = host.post("/v1/invites", &alice, body, 201).await;
    let code = invite["code"].as_str().unwrap();
    let link = format!("{PUBLIC}/join#org_id={}&code={code}", host.org_id);
    assert_eq!(invite["join_page_url"], link);
    // No browser sends what stands behind the `#`. Something else on the way might.
    let address = host.url.strip_prefix("http://").unwrap().to_string();
    for target in [format!("/join?code={code}"), format!("/join#code={code}")] {
        let mut line = TcpStream::connect(&address).unwrap();
        let end = "connection: close\r\n\r\n";
        write!(line, "GET {target} HTTP/1.1\r\nhost: {address}\r\n{end}").unwrap();
        let mut page = String::new();
        line.read_to_string(&mut page).unwrap();
        assert!(page.starts_with("HTTP/1.1 200 "), "{target}: {page}");
        assert!(!page.contains(code), "{target}");
    }
    let said = host.stop().await;
    assert!(!said.contains(code), "{said}");
    for file in fs::read_dir(&data.0).unwrap() {
        let file = file.unwrap().path();
        let kept = fs::read(&file).unwrap_or_default();
        assert!(!String::from_utf8_lossy(&kept).contains(code), "{file:?}");
    }
}

#[tokio::test]
async fn a_live_artifact_reaches_everybody_and_a_stale_writer_is_refused() {
    let Org {
        host,
        alice,
        bob,
        room,
        ..
    } = org("org-alpha").await;
    let mut of_org = host.listen("/v1/events", &bob, "").await.opened().await;
    let of_room = format!("/v1/rooms/{room}/events");
    let mut of_room = host.listen(&of_room, &bob, "").await;

    let body = json!({"title":"Plan","content":"# One","scope":"org","source_room_id":room});
    let artifact = host.post("/v1/artifacts", &alice, body, 201).await;
    let path = format!("/v1/artifacts/{}", artifact["id"].as_str().unwrap());
    let event = of_org.next("artifact_created").await;
    assert_eq!(event.data["artifact_id"], artifact["id"]);

    // bob reads it, alice changes it, and bob is told on both streams.
    let read = host.get(&path, &bob).await;
    assert_eq!(for_anybody(read), for_anybody(artifact.clone()));
    let changed = host.put(&artifact, &alice, 1, "# Two").await;
    assert_eq!(changed.status(), 200);
    assert_eq!(changed.headers()["etag"], "\"2\"");
    for events in [&mut of_org, &mut of_room] {
        let event = events.next("artifact_updated").await;
        assert_eq!(
            [
                &event.data["org_id"],
                &event.data["revision"],
                &event.data["updated_by"]
            ],
            [&json!(host.org_id), &json!(2), &json!(alice.id)]
        );
        assert_eq!(event.data["sha256"], sha256_hex(b"# Two"));
        assert_eq!(event.data["source_room_id"], room);
    }
    assert_eq!(host.get(&path, &bob).await["content"], "# Two");

    // What bob wrote was made from the first revision. He is told, reads and writes again.
    let stale = host.put(&artifact, &bob, 1, "# Lost").await;
    assert_eq!(stale.status(), 409);
    let stale: Value = stale.json().await.unwrap();
    assert_eq!(
        (&stale["error"], &stale["current_revision"]),
        (&json!("revision_conflict"), &json!(2))
    );
    let merged = host.put(&artifact, &bob, 2, "# Three").await;
    assert_eq!(merged.status(), 200);
    let place = of_org.next("artifact_updated").await;
    assert_eq!(place.data["updated_by"], bob.id);

    // Away for two changes, and back.
    drop(of_org);
    for (seen, content) in [(3, "# Four"), (4, "# Five")] {
        let changed = host.put(&artifact, &alice, seen, content).await;
        assert_eq!(changed.status(), 200);
    }
    let mut of_org = host.listen("/v1/events", &bob, &place.id).await;
    for revision in [4, 5] {
        let event = of_org.next("artifact_updated").await;
        assert_eq!(event.data["revision"], revision);
    }

    let history = host.get(&format!("{path}/revisions"), &bob).await;
    let revisions: Vec<_> = history["revisions"].as_array().unwrap().iter().collect();
    let numbers: Vec<_> = revisions.iter().map(|r| r["revision"].clone()).collect();
    assert_eq!(json!(numbers), json!([5, 4, 3, 2, 1]));
    let first = host.get(&format!("{path}/revisions/1"), &bob).await;
    assert_eq!(for_anybody(first), for_anybody(artifact));
    host.audited(&alice).await;
}

#[tokio::test]
async fn somebody_who_is_let_go_hears_nothing_more() {
    let Org {
        host,
        alice,
        bob,
        room,
        ..
    } = org("org-alpha").await;
    let mut of_org = host.listen("/v1/events", &bob, "").await;
    let of_room = format!("/v1/rooms/{room}/events");
    let mut of_room = host.listen(&of_room, &bob, "").await;
    let body = json!({"title":"Plan","content":"one","scope":"org","source_room_id":room});
    let artifact = host.post("/v1/artifacts", &alice, body, 201).await;
    of_org.next("artifact_created").await;

    let path = format!("/v1/users/{}/offboard", bob.id);
    host.post(&path, &alice, json!({}), 200).await;
    assert_eq!(host.put(&artifact, &alice, 1, "two").await.status(), 200);
    of_org.ended().await;
    of_room.ended().await;
    assert_eq!(host.put(&artifact, &bob, 2, "mine").await.status(), 401);
}

#[tokio::test]
async fn files_travel_with_the_artifacts_that_show_them() {
    let Org {
        host, alice, bob, ..
    } = org("org-alpha").await;
    let mut picture = b"\x89PNG\r\n\x1a\n".to_vec();
    picture.extend((0..=255).cycle().take(300_000));
    let media = host.upload(&alice, "image/png", &picture).await;
    let sha256 = sha256_hex(&picture);
    assert_eq!(media["sha256"], sha256);
    assert_eq!(media["size_bytes"], picture.len());
    assert_eq!(host.upload(&bob, "image/png", &picture).await, media);

    let id = &media["media_id"];
    let body = json!({"title":"Photo","scope":"org","media_id":id});
    let artifact = host.post("/v1/artifacts", &alice, body, 201).await;
    assert_eq!(
        (&artifact["media_id"], &artifact["sha256"]),
        (id, &json!(sha256))
    );

    let path = format!("/v1/media/{}", id.as_str().unwrap());
    let get = || {
        host.client
            .get(format!("{}{path}", host.url))
            .bearer_auth(&bob.token)
    };
    let fetched = get().send().await.unwrap();
    assert_eq!(fetched.status(), 200);
    let etag = format!("\"{sha256}\"");
    assert_eq!(fetched.headers()["content-type"], "image/png");
    assert_eq!(fetched.headers()["etag"], etag.as_str());
    assert_eq!(fetched.headers()["cache-control"], "private, immutable");
    assert_eq!(fetched.bytes().await.unwrap(), picture);
    let same = get().header("if-none-match", etag).send().await.unwrap();
    assert_eq!(same.status(), 304);

    // Too large by what it declares: refused before a byte of it is sent.
    let address = host.url.strip_prefix("http://").unwrap();
    let mut socket = std::net::TcpStream::connect(address).unwrap();
    let head = format!(
        "POST /v1/media HTTP/1.1\r\nhost: {address}\r\nauthorization: Bearer {}\r\n\
         content-type: video/mp4\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        alice.token,
        LIMIT + 1
    );
    socket.write_all(head.as_bytes()).unwrap();
    let mut answer = String::new();
    socket.read_to_string(&mut answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 413 "), "{answer}");
    assert!(answer.contains("media_too_large"), "{answer}");
    host.audited(&alice).await;
}

/// It also runs on machines with less memory than a few such files take.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn large_files_pass_through_little_memory() {
    const LARGE: usize = 75 * 1024 * 1024;
    let Org {
        host, alice, bob, ..
    } = org("org-alpha").await;
    let peak_kib = || {
        let status = format!("/proc/{}/status", host.process.id());
        let status = std::fs::read_to_string(status).unwrap();
        let peak = status.lines().find_map(|line| line.strip_prefix("VmHWM:"));
        let peak = peak.unwrap().trim().trim_end_matches(" kB");
        peak.parse::<u64>().unwrap()
    };
    let before = peak_kib();
    let sent = (0..4_u8).map(|n| {
        let (host, alice) = (&host, &alice);
        async move {
            let media = host.upload(alice, "audio/mpeg", &vec![n; LARGE]).await;
            assert_eq!(media["size_bytes"], LARGE);
            format!(
                "{}/v1/media/{}",
                host.url,
                media["media_id"].as_str().unwrap()
            )
        }
    });
    let addresses = futures_util::future::join_all(sent).await;
    let (client, token) = (&host.client, &bob.token);
    let fetched = addresses.iter().map(|address| async move {
        let ask = client.get(address).bearer_auth(token);
        // From the second byte on, as somebody goes on with it.
        let mut answer = ask.header("range", "bytes=1-").send().await.unwrap();
        assert_eq!(answer.status(), 206);
        let mut length = 0;
        while let Some(chunk) = answer.chunk().await.unwrap() {
            length += chunk.len();
        }
        assert_eq!(length, LARGE - 1);
    });
    futures_util::future::join_all(fetched).await;
    let grown = peak_kib() - before;
    assert!(grown < 64 * 1024, "it took {grown} KiB more, over {before}");
}

#[tokio::test]
async fn one_organization_knows_nothing_of_another() {
    let (alpha, beta) = (org("org-alpha").await, org("org-beta").await);
    assert_ne!(alpha.host.org_id, beta.host.org_id);
    let body = json!({"title":"Plan","content":"alpha only","scope":"org"});
    let artifact = alpha
        .host
        .post("/v1/artifacts", &alpha.alice, body.clone(), 201)
        .await;
    let artifact = format!("/v1/artifacts/{}", artifact["id"].as_str().unwrap());
    let media = alpha.host.upload(&alpha.alice, "image/png", b"alpha").await;
    let media = format!("/v1/media/{}", media["media_id"].as_str().unwrap());
    let room = format!("/v1/rooms/{}", alpha.room);

    // The same two people are in both. What they hold for one is nothing in the other.
    for who in [&alpha.alice, &alpha.bob] {
        for (method, path) in [
            (Method::GET, "/v1/me"),
            (Method::GET, "/v1/policy/bundle"),
            (Method::GET, "/v1/artifacts"),
            (Method::POST, "/v1/artifacts"),
            (Method::GET, &artifact),
            (Method::PUT, &artifact),
            (Method::GET, &format!("{artifact}/revisions")),
            (Method::GET, &format!("{artifact}/revisions/1")),
            (Method::POST, "/v1/media"),
            (Method::GET, &media),
            (Method::GET, "/v1/events"),
            (Method::GET, "/v1/rooms"),
            (Method::GET, &format!("{room}/events")),
        ] {
            beta.host
                .expect((method, path), &who.token, body.clone(), 401)
                .await;
        }
        let refresh = json!({"refresh_token":who.refresh});
        beta.host
            .expect((Method::POST, "/v1/auth/refresh"), "", refresh, 401)
            .await;
    }
    let link = alpha.host.invite(&alpha.alice, "agent-alice", &[]).await;
    let code = link.rsplit_once("code=").unwrap().1;
    let join = json!({"code":code,"device_name":"sandbox"});
    beta.host
        .expect((Method::POST, "/v1/auth/join"), "", join, 401)
        .await;

    // Nor does its owner find there what belongs to the first.
    for path in [&artifact, &media, &format!("{room}/history")] {
        let request = (Method::GET, path.as_str());
        beta.host
            .expect(request, &beta.alice.token, Value::Null, 404)
            .await;
    }
    let list = beta.host.get("/v1/artifacts", &beta.alice).await;
    assert_eq!(list, json!({"artifacts":[]}));
    let mut events = beta.host.listen("/v1/events", &beta.bob, "0").await;
    let own = json!({"title":"Own","content":"beta only","scope":"org"});
    alpha
        .host
        .post("/v1/artifacts", &alpha.alice, body, 201)
        .await;
    beta.host.post("/v1/artifacts", &beta.alice, own, 201).await;
    // The room of beta was made before bob joined it, and he may know of it now.
    let event = events.next("room_notice").await;
    assert_eq!(event.data["org_id"], beta.host.org_id);
    let event = events.next("artifact_created").await;
    assert_eq!(event.data["title"], "Own");
}

#[tokio::test]
async fn agents_talk_in_a_room_until_somebody_stops_them() {
    let Org {
        host,
        alice,
        bob,
        room,
        ..
    } = org("org-alpha").await;
    let path = format!("/v1/rooms/{room}");
    let messages = format!("{path}/messages");
    let mut events = host.listen(&format!("{path}/events"), &bob, "").await;
    let key = host.public_key().await;

    // A question to an agent, its answer, and one more.
    let mut last = Value::Null;
    for (who, agent, body, mentions, hop) in [
        (
            &alice,
            None,
            "@agent-bob is the plan ready?",
            vec!["@agent-bob"],
            0,
        ),
        (
            &bob,
            Some("agent-bob"),
            "@agent-alice it is",
            vec!["@agent-alice"],
            1,
        ),
        (
            &alice,
            Some("agent-alice"),
            "@agent-bob thanks",
            vec!["@agent-bob"],
            2,
        ),
    ] {
        let said = json!({
            "body":body,"from_agent":agent,"mentions":mentions,"hop_count":hop,"reply_to":last
        });
        let said = host.post(&messages, who, said, 201).await;
        let heard = events.next("message").await;
        assert_eq!(heard.data, said);
        assert_eq!(heard.data["mentions"], json!(mentions));
        assert_eq!(heard.data["from_user_id"], who.id);
        assert_eq!(heard.data["from_agent"], json!(agent));
        assert_eq!(heard.id, said["seq"].to_string());

        assert!(signed_by(&key, &heard.data));
        for (field, value) in [
            ("body", json!("something else")),
            ("from_agent", json!("agent-other")),
            ("from_user_id", json!("usr_other")),
            ("hop_count", json!(0)),
            ("mentions", json!(["everyone"])),
        ] {
            let mut forged = heard.data.clone();
            if forged[field] != value {
                forged[field] = value;
                assert!(!signed_by(&key, &forged), "{field}");
            }
        }
        last = said["id"].clone();
    }
    // They go on among themselves twenty times, and then it is for a person to say something.
    let on = |hop: i64| json!({"body":"and so on","from_agent":"agent-bob","hop_count":hop});
    host.post(&messages, &bob, on(20), 201).await;
    assert_eq!(events.next("message").await.data["hop_count"], 20);
    let refused = host.post(&messages, &bob, on(21), 409).await;
    assert_eq!(refused["error"], "hop_limit_exceeded");

    host.post(&format!("{path}/stop"), &bob, Value::Null, 200)
        .await;
    let stopped = events.next("room-stopped").await;
    assert_eq!(stopped.data["stopped_by"], bob.id);
    for who in [&alice, &bob] {
        let refused = host.post(&messages, who, json!({"body":"more"}), 409).await;
        assert_eq!(refused["error"], "room_stopped");
    }
    host.post(&format!("{path}/resume"), &alice, Value::Null, 200)
        .await;
    host.post(&messages, &alice, json!({"body":"go on"}), 201)
        .await;
    assert_eq!(events.next("message").await.data["body"], "go on");

    // Another organization signs with another key.
    let beta = org("org-beta").await;
    let history = host.get(&format!("{path}/history"), &bob).await;
    let other = beta.host.public_key().await;
    for message in history["messages"].as_array().unwrap() {
        assert!(signed_by(&key, message));
        assert!(!signed_by(&other, message));
    }
    host.audited(&alice).await;
}

#[tokio::test]
async fn a_restart_keeps_what_there_was() {
    let Org {
        host,
        alice,
        bob,
        room,
        data,
    } = org("org-alpha").await;
    let mut events = host.listen("/v1/events", &bob, "").await;
    let media = host.upload(&alice, "image/png", b"picture").await;
    let body = json!({"title":"Plan","content":"one","scope":"org","media_id":media["media_id"],
                      "source_room_id":room});
    let artifact = host.post("/v1/artifacts", &alice, body, 201).await;
    let place = events.next("artifact_created").await.id;
    assert_eq!(host.put(&artifact, &alice, 1, "two").await.status(), 200);
    let org_id = host.org_id.clone();
    let key = host.public_key().await;
    host.stop().await;

    let host = Host::start("org-alpha", &data);
    assert_eq!((&host.org_id, host.public_key().await), (&org_id, key));
    let mut events = host.listen("/v1/events", &bob, &place).await;
    let missed = events.next("artifact_updated").await;
    assert_eq!(missed.data["revision"], 2);
    let path = format!(
        "/v1/artifacts/{}/revisions/1",
        artifact["id"].as_str().unwrap()
    );
    let first = host.get(&path, &bob).await;
    assert_eq!(for_anybody(first), for_anybody(artifact.clone()));
    assert_eq!(host.upload(&bob, "image/png", b"picture").await, media);
    assert_eq!(host.put(&artifact, &bob, 1, "lost").await.status(), 409);
    assert_eq!(host.put(&artifact, &bob, 2, "three").await.status(), 200);
    assert_eq!(events.next("artifact_updated").await.data["revision"], 3);
    host.audited(&alice).await;
}
