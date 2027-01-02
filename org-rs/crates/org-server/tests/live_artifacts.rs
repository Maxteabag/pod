//! Artifacts that change, the files they show, and the streams that tell of both. The router is
//! driven in memory, so that a right can be taken away between two frames or in the middle of a
//! body.
use axum::body::{to_bytes, Body, Bytes};
use axum::http::{request::Builder, HeaderMap, Request};
use axum::Router;
use futures_util::{stream, StreamExt};
use org_core::{create_test_user_and_token, sha256_hex, AppState, Role};
use serde_json::{json, Value};
use sse::Events;
use std::convert::Infallible;
use std::path::PathBuf;
use tower::ServiceExt;

#[path = "live_artifacts/access.rs"]
mod access;
#[path = "live_artifacts/events.rs"]
mod events;
#[path = "live_artifacts/media.rs"]
mod media;
#[path = "live_artifacts/revisions.rs"]
mod revisions;
#[path = "live_artifacts/rooms.rs"]
mod rooms;
#[path = "live_artifacts/sse.rs"]
mod sse;
#[path = "live_artifacts/unshown.rs"]
mod unshown;
#[path = "live_artifacts/uploads.rs"]
mod uploads;

const ARTIFACTS: &str = "/v1/artifacts";
const EVENTS: &str = "/v1/events";
const MEDIA: &str = "/v1/media";
const LIMIT: usize = 75 * 1024 * 1024;

#[derive(Clone)]
struct Org {
    state: AppState,
    app: Router,
}

#[derive(Clone)]
struct Person {
    id: String,
    token: String,
}

struct Reply {
    status: u16,
    headers: HeaderMap,
    body: Bytes,
}

impl Reply {
    fn header(&self, name: &str) -> &str {
        self.headers
            .get(name)
            .map_or("", |value| value.to_str().unwrap())
    }

    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }

    fn refused(&self, status: u16, code: &str) {
        let body = self.json();
        assert_eq!(
            (self.status, body["error"].as_str()),
            (status, Some(code)),
            "{body}"
        );
    }
}

fn request(method: &str, path: &str, who: &Person) -> Builder {
    Request::builder()
        .method(method)
        .uri(path)
        .header("authorization", format!("Bearer {}", who.token))
}

fn with_json(head: Builder, body: impl Into<Body>) -> Request<Body> {
    head.header("content-type", "application/json")
        .body(body.into())
        .unwrap()
}

/// A body that arrives after `act`. The head of the request has been read by then.
fn after(act: impl FnOnce() + Send + 'static, body: impl Into<Bytes>) -> Body {
    let body = body.into();
    Body::from_stream(stream::once(async move {
        act();
        Ok::<_, Infallible>(body)
    }))
}

fn path_of(artifact: &Value) -> String {
    format!("{ARTIFACTS}/{}", artifact["id"].as_str().unwrap())
}

impl Org {
    fn memory() -> Self {
        Self::over(AppState::new_in_memory("org-alpha").unwrap())
    }

    fn over(mut state: AppState) -> Self {
        state.host_hooks = Default::default();
        let app = org_server::build_app(state.clone());
        Self { state, app }
    }

    fn person(&self, name: &str, role: Role, groups: &[&str]) -> Person {
        let email = format!("{name}@example.test");
        let (id, token) =
            create_test_user_and_token(&self.state, &email, name, role, groups, &[]).unwrap();
        Person { id, token }
    }

    fn member(&self, name: &str) -> Person {
        self.person(name, Role::Member, &[])
    }

    /// A shared runner: a machine that signs in as itself.
    async fn runner(&self, owner: &Person, name: &str, groups: &[&str]) -> Person {
        let made = json!({"name":name,"groups":groups});
        let made = self.call("POST", "/v1/runners", owner, made, 201).await;
        let token = json!({"enrollment_token":made["enrollment_token"]});
        let enrolled = self
            .call("POST", "/v1/runners/enroll", owner, token, 200)
            .await;
        Person {
            id: format!("runner:{}", enrolled["runner_id"].as_str().unwrap()),
            token: enrolled["host_token"].as_str().unwrap().to_string(),
        }
    }

    async fn ask(&self, request: Request<Body>) -> Reply {
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let body = to_bytes(response.into_body(), LIMIT).await.unwrap();
        Reply {
            status,
            headers,
            body,
        }
    }

    async fn call(
        &self,
        method: &str,
        path: &str,
        who: &Person,
        body: Value,
        status: u16,
    ) -> Value {
        let reply = self
            .ask(with_json(request(method, path, who), body.to_string()))
            .await;
        assert_eq!(reply.status, status, "{method} {path}: {}", reply.json());
        reply.json()
    }

    async fn get(&self, path: &str, who: &Person) -> Value {
        self.call("GET", path, who, Value::Null, 200).await
    }

    async fn refuse(&self, path: &str, who: &Person, status: u16) {
        self.call("GET", path, who, Value::Null, status).await;
    }

    /// An artifact with these fields; for the whole organization unless they say otherwise.
    async fn publish(&self, who: &Person, fields: Value) -> Value {
        let mut body = json!({"title":"Plan","content":"one","scope":"org"});
        for (name, value) in fields.as_object().unwrap() {
            body[name] = value.clone();
        }
        self.call("POST", ARTIFACTS, who, body, 201).await
    }

    async fn change(&self, who: &Person, artifact: &Value, fields: Value) -> Value {
        let path = path_of(artifact);
        let mut body = fields;
        body["expected_revision"] = self.get(&path, who).await["revision"].clone();
        self.call("PUT", &path, who, body, 200).await
    }

    async fn upload(&self, who: &Person, content_type: &str, bytes: impl Into<Body>) -> Reply {
        let head = request("POST", MEDIA, who).header("content-type", content_type);
        self.ask(head.body(bytes.into()).unwrap()).await
    }

    async fn uploaded(&self, who: &Person, bytes: &str) -> String {
        let reply = self.upload(who, "image/png", bytes.to_string()).await;
        assert_eq!(reply.status, 201, "{}", reply.json());
        reply.json()["media_id"].as_str().unwrap().to_string()
    }

    async fn room(&self, who: &Person, members: &[&Person], guests: &[&Person]) -> String {
        let ids = |people: &[&Person]| people.iter().map(|p| p.id.clone()).collect::<Vec<_>>();
        let room = json!({"name":"room-shared","member_user_ids":ids(members),"guest_user_ids":ids(guests)});
        let room = self.call("POST", "/v1/rooms", who, room, 201).await;
        room["room_id"].as_str().unwrap().to_string()
    }

    async fn say(&self, who: &Person, room: &str, body: &str) -> i64 {
        let path = format!("/v1/rooms/{room}/messages");
        let said = self
            .call("POST", &path, who, json!({"body":body}), 201)
            .await;
        said["seq"].as_i64().unwrap()
    }

    /// The stream at `path`, from `place` on or, where that is empty, from now on.
    async fn listen(&self, path: &str, who: &Person, place: &str) -> Events {
        let mut head = request("GET", path, who);
        if !place.is_empty() {
            head = head.header("last-event-id", place);
        }
        self.stream(head).await
    }

    async fn stream(&self, head: Builder) -> Events {
        let response = self
            .app
            .clone()
            .oneshot(head.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(response.headers()["content-type"], "text/event-stream");
        let bytes = response.into_body().into_data_stream();
        Events::new(bytes.map(|chunk| chunk.unwrap()))
    }

    fn sql(&self, sql: &str) {
        self.state
            .db
            .with_conn(|conn| Ok(conn.execute_batch(sql)?))
            .unwrap();
    }

    fn count(&self, table: &str) -> i64 {
        let sql = format!("SELECT COUNT(*) FROM {table}");
        self.state
            .db
            .with_conn(|conn| Ok(conn.query_row(&sql, [], |row| row.get(0))?))
            .unwrap()
    }

    /// The owner lets one more read it, and nobody else by name.
    async fn grant(&self, owner: &Person, artifact: &Value, who: &Person) {
        let path = format!("{}/sharing", path_of(artifact));
        let now = self.get(&path, owner).await;
        let wish = json!({"scope": now["scope"], "scope_role": now["scope_role"],
            "members": [{"user_id": who.id, "role": "view"}],
            "expected_sharing_revision": now["sharing_revision"]});
        self.call("PUT", &path, owner, wish, 200).await;
    }

    /// Ends the session of this person, as a sign-out elsewhere does.
    fn sign_out(&self, who: &Person) -> impl FnOnce() + Send + 'static {
        let state = self.state.clone();
        let hash = sha256_hex(who.token.as_bytes());
        move || {
            let revoke = "UPDATE tokens SET revoked = 1 WHERE token_hash = ?1";
            let changed = state.db.with_conn(|conn| Ok(conn.execute(revoke, [hash])?));
            assert_eq!(changed.unwrap(), 1);
        }
    }
}

/// An organization with its data in a directory, which more than one server can open.
struct Disk(PathBuf);

impl Disk {
    fn new() -> Self {
        let name = format!("org-live-{}", uuid::Uuid::new_v4().simple());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn open(&self) -> Org {
        self.open_with(|_| {})
    }

    /// With the server set up as its operator likes.
    fn open_with(&self, set_up: impl FnOnce(&mut AppState)) -> Org {
        let (mut state, _) = AppState::open(&self.0, Some("org-alpha"), None).unwrap();
        set_up(&mut state);
        Org::over(state)
    }

    /// Every file under the directory for media.
    fn files(&self) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut open = vec![self.0.join("media")];
        while let Some(dir) = open.pop() {
            let Ok(entries) = std::fs::read_dir(dir) else {
                continue;
            };
            for path in entries.map(|entry| entry.unwrap().path()) {
                if path.is_dir() {
                    open.push(path);
                } else {
                    found.push(path);
                }
            }
        }
        found
    }
}

impl Drop for Disk {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
