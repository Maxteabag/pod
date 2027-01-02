//! An organization with its people, their devices and their Hosts. The router is driven in memory,
//! and everybody gets in as they do in life: by a code, a sign-in or an approval. Several test
//! files use this, and none of them all of it.
#![allow(dead_code)]
use axum::body::{to_bytes, Body, Bytes};
use axum::http::{request::Builder, HeaderMap, Request};
use axum::Router;
use futures_util::StreamExt;
use org_core::AppState;
use regex::Regex;
use rusqlite::Connection;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::PathBuf;
use tower::ServiceExt;

#[path = "../live_artifacts/sse.rs"]
pub mod sse;
pub use sse::Events;

pub const EVENTS: &str = "/v1/events";
pub const ME: &str = "/v1/me";
pub const AVATAR: &str = "/v1/me/avatar";
pub const DEVICES: &str = "/v1/me/devices";
pub const FRESH: &str = "/v1/me/devices/start-fresh";
pub const MEMBERS: &str = "/v1/members";
const LIMIT: usize = 64 * 1024 * 1024;

#[derive(Clone)]
pub struct Org {
    pub state: AppState,
    pub app: Router,
}

/// Somebody who is signed in, on one device or as one Host.
#[derive(Clone, Debug)]
pub struct Person {
    pub id: String,
    pub device: String,
    pub token: String,
    pub refresh: String,
}

impl Person {
    pub fn path(&self) -> String {
        format!("{MEMBERS}/{}", self.id)
    }

    pub fn avatar(&self) -> String {
        format!("{MEMBERS}/{}/avatar", self.id)
    }

    pub fn nobody() -> Self {
        Self {
            id: String::new(),
            device: String::new(),
            token: String::new(),
            refresh: String::new(),
        }
    }
}

pub struct Reply {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Bytes,
}

impl Reply {
    pub fn header(&self, name: &str) -> &str {
        self.headers
            .get(name)
            .map_or("", |value| value.to_str().unwrap())
    }

    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or(Value::Null)
    }

    /// The answer, which has this status.
    #[track_caller]
    pub fn is(&self, status: u16) -> Value {
        let body = self.json();
        assert_eq!(self.status, status, "{body}");
        body
    }

    #[track_caller]
    pub fn refused(&self, status: u16, code: &str) {
        let body = self.json();
        let got = (self.status, body["error"].as_str());
        assert_eq!(got, (status, Some(code)), "{body}");
    }
}

/// A request on its way.
pub struct Ask {
    app: Router,
    head: Builder,
}

impl Ask {
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.head = self.head.header(name, value);
        self
    }

    /// The answer while it is still on its way.
    pub async fn open(self, body: impl Into<Body>) -> Body {
        let request = self.head.body(body.into()).unwrap();
        let response = self.app.oneshot(request).await.unwrap();
        assert_eq!(response.status(), 200);
        response.into_body()
    }

    pub async fn send(self, body: impl Into<Body>) -> Reply {
        let request = self.head.body(body.into()).unwrap();
        let response = self.app.oneshot(request).await.unwrap();
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let kind = headers.get("content-type").map(|kind| kind.as_bytes());
        // A stream has no end to wait for.
        let body = if kind == Some(b"text/event-stream") {
            Bytes::new()
        } else {
            to_bytes(response.into_body(), LIMIT).await.unwrap()
        };
        Reply {
            status,
            headers,
            body,
        }
    }

    pub async fn json(self, body: Value) -> Reply {
        self.header("content-type", "application/json")
            .send(body.to_string())
            .await
    }
}

#[track_caller]
pub fn text(value: &Value) -> String {
    value.as_str().expect("a text").to_string()
}

impl Org {
    pub fn memory() -> Self {
        Self::over(AppState::new_in_memory("org-alpha").unwrap())
    }

    pub fn over(mut state: AppState) -> Self {
        state.host_hooks = Default::default();
        let state = state.with_test_loopback_outbound();
        let app = org_server::build_app(state.clone());
        Self { state, app }
    }

    pub fn ask(&self, method: &str, path: &str, who: &Person) -> Ask {
        let mut head = Request::builder().method(method).uri(path);
        if !who.token.is_empty() {
            head = head.header("authorization", format!("Bearer {}", who.token));
        }
        Ask {
            app: self.app.clone(),
            head,
        }
    }

    pub async fn read(&self, path: &str, who: &Person) -> Reply {
        self.ask("GET", path, who).send(Body::empty()).await
    }

    pub async fn get(&self, path: &str, who: &Person) -> Value {
        let reply = self.read(path, who).await;
        assert_eq!(reply.status, 200, "GET {path}: {}", reply.json());
        reply.json()
    }

    pub async fn post(&self, path: &str, who: &Person, body: Value) -> Reply {
        self.ask("POST", path, who).json(body).await
    }

    /// The first member, who owns the organization.
    pub async fn found(&self, name: &str) -> Person {
        let body = json!({"bootstrap_token":"test-bootstrap-token","display_name":name,
            "email":format!("{name}@example.test"),"device_name":format!("{name} phone"),
            "device_kind":"app"});
        let reply = self
            .post("/v1/auth/bootstrap", &Person::nobody(), body)
            .await;
        signed_in(&reply.is(200))
    }

    /// A code from an administrator, with which somebody signs in as this person.
    pub async fn code(&self, admin: &Person, name: &str, more: Value) -> String {
        let mut body = json!({"email":format!("{name}@example.test"),"display_name":name});
        merge(&mut body, more);
        text(&self.post("/v1/invites", admin, body).await.is(201)["code"])
    }

    /// Signs in with a code on a device of this kind. Empty: the app does not say what it is.
    pub async fn redeem(&self, code: &str, device: &str, kind: &str) -> Reply {
        let mut body = json!({"code":code,"device_name":device});
        if !kind.is_empty() {
            body["device_kind"] = json!(kind);
        }
        self.post("/v1/auth/join", &Person::nobody(), body).await
    }

    /// Somebody new, on their phone.
    pub async fn join(&self, admin: &Person, name: &str, more: Value) -> Person {
        let code = self.code(admin, name, more).await;
        let joined = self.redeem(&code, &format!("{name} phone"), "app").await;
        signed_in(&joined.is(200))
    }

    /// A device that signs in as this person with an administrator's code.
    pub async fn again(&self, admin: &Person, name: &str, device: &str, kind: &str) -> Person {
        let code = self.code(admin, name, json!({})).await;
        signed_in(&self.redeem(&code, device, kind).await.is(200))
    }

    /// Another device of this person, which they have approved on this one.
    pub async fn second(&self, admin: &Person, person: &Person, name: &str) -> Person {
        let device = format!("{name} desktop");
        let new = self.again(admin, name, &device, "app").await;
        self.approve(person, &new).await.is(200);
        new
    }

    /// Shows the refresh token of this device, which says that it is of this kind. Empty: it does
    /// not say so.
    pub async fn renew(&self, device: &Person, kind: &str) -> Reply {
        let mut body = json!({"refresh_token":device.refresh});
        if !kind.is_empty() {
            body["device_kind"] = json!(kind);
        }
        self.post("/v1/auth/refresh", &Person::nobody(), body).await
    }

    /// Goes on with this session on a Host.
    pub async fn as_host(&self, person: &Person) -> Person {
        let fresh = self.renew(person, "host").await.is(200);
        Person {
            token: text(&fresh["access_token"]),
            refresh: text(&fresh["refresh_token"]),
            ..person.clone()
        }
    }

    pub async fn approve(&self, by: &Person, device: &Person) -> Reply {
        let path = format!("{DEVICES}/{}/approve", device.device);
        self.post(&path, by, json!({})).await
    }

    /// A Host of this person, with its own token. `device` is the ID of the Host.
    /// A Host that the organization runs for this person. They have signed it in.
    pub async fn managed(&self, admin: &Person, person: &Person) -> Person {
        let made = json!({"id":"hst_managed","user_id":person.id,"host_name":"host-managed",
            "host_url":"https://host.example.test","host_token":"test-owner-key"});
        self.post("/v1/managed-hosts", admin, made).await.is(201);
        let given = json!({"host_id":"hst_managed"});
        let given = self.post("/v1/me/host/credential", person, given).await;
        Person {
            id: person.id.clone(),
            device: "hst_managed".to_string(),
            token: text(&given.is(201)["org_token"]),
            refresh: String::new(),
        }
    }

    pub async fn host(&self, person: &Person) -> Person {
        let nobody = Person::nobody();
        let start = json!({"host_name":"host-example","mode":"personal"});
        let start = self
            .post("/v1/auth/device/start", &nobody, start)
            .await
            .is(200);
        let approve = json!({"user_code":start["user_code"]});
        self.post("/v1/auth/device/approve", person, approve)
            .await
            .is(200);
        let poll = json!({"device_code":start["device_code"]});
        let host = self
            .post("/v1/auth/device/poll", &nobody, poll)
            .await
            .is(200);
        Person {
            id: text(&host["user_id"]),
            device: text(&host["host_id"]),
            token: text(&host["host_token"]),
            refresh: String::new(),
        }
    }

    /// A shared machine that signs in as itself.
    pub async fn runner(&self, owner: &Person, name: &str, groups: &[&str]) -> Person {
        let made = json!({"name":name,"groups":groups});
        let made = self.post("/v1/runners", owner, made).await.is(201);
        let token = json!({"enrollment_token":made["enrollment_token"]});
        let enrolled = self.post("/v1/runners/enroll", owner, token).await.is(200);
        Person {
            id: format!("runner:{}", text(&enrolled["runner_id"])),
            device: text(&enrolled["runner_id"]),
            token: text(&enrolled["host_token"]),
            refresh: String::new(),
        }
    }

    /// Changes the profile as it is now.
    pub async fn rename(&self, who: &Person, fields: Value) -> Value {
        let tag = self.read(ME, who).await.header("etag").to_string();
        let ask = self.ask("PATCH", ME, who).header("if-match", &tag);
        ask.json(fields).await.is(200)
    }

    pub async fn offboard(&self, admin: &Person, person: &Person) {
        let path = format!("/v1/users/{}/offboard", person.id);
        self.post(&path, admin, json!({})).await.is(200);
    }

    /// The stream at `path`, from `place` on or, where that is empty, from now on.
    pub async fn listen(&self, path: &str, who: &Person, place: &str) -> Events {
        let mut head = Request::builder()
            .uri(path)
            .header("authorization", format!("Bearer {}", who.token));
        if !place.is_empty() {
            head = head.header("last-event-id", place);
        }
        let request = head.body(Body::empty()).unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), 200);
        let bytes = response.into_body().into_data_stream();
        Events::new(bytes.map(|chunk| chunk.unwrap()))
    }

    pub fn sql(&self, sql: &str) {
        let run = self.state.db.with_conn(|conn| Ok(conn.execute_batch(sql)?));
        run.unwrap();
    }

    /// Why the database itself does not do this.
    pub fn refuses(&self, sql: &str) -> String {
        let run = self.state.db.with_conn(|conn| Ok(conn.execute_batch(sql)));
        run.unwrap().expect_err(sql).to_string()
    }

    /// The routes of the server, as the router describes itself: `GET /v1/me`.
    pub fn routes(&self) -> BTreeSet<String> {
        let told = format!("{:?}", self.app);
        let own = told.split("fallback_router:").next().unwrap();
        let path = Regex::new(r#"RouteId\((\d+)\): "([^"]+)""#).unwrap();
        let methods = r"RouteId\((\d+)\): MethodRouter\(MethodRouter \{ (.*?) fallback:";
        let methods = Regex::new(methods).unwrap();
        let method = Regex::new(r"(\w+): (?:Route|BoxedHandler)\b").unwrap();
        let mut routes = BTreeSet::new();
        for found in methods.captures_iter(own) {
            let mut paths = path.captures_iter(own);
            let path = paths.find(|path| path[1] == found[1]).expect("a path");
            for method in method.captures_iter(&found[2]) {
                routes.insert(format!("{} {}", method[1].to_uppercase(), &path[2]));
            }
        }
        assert!(routes.len() > 100, "{routes:#?}");
        routes
    }

    /// Every row of the database.
    pub fn rows(&self) -> BTreeSet<String> {
        let rows = self.state.db.with_conn(|conn| Ok(rows(conn, conn)));
        rows.unwrap()
    }

    /// One value from the database, as JSON.
    pub fn look(&self, sql: &str) -> Value {
        let found = self.state.db.with_conn(|conn| {
            let text: Option<String> =
                conn.query_row(&format!("SELECT json_array(({sql}))"), [], |r| r.get(0))?;
            Ok(text.expect("an array"))
        });
        serde_json::from_str::<Value>(&found.unwrap()).unwrap()[0].take()
    }
}

fn texts(conn: &Connection, sql: &str) -> Vec<String> {
    let mut stmt = conn.prepare(sql).unwrap();
    let rows = stmt.query_map([], |row| row.get(0)).unwrap();
    rows.map(Result::unwrap).collect()
}

/// Every row of a database, by table, in the tables and columns that another one has.
pub fn rows(conn: &Connection, other: &Connection) -> BTreeSet<String> {
    let tables = "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'";
    let mut found = BTreeSet::new();
    for table in texts(other, tables) {
        let columns = format!("SELECT name FROM pragma_table_info('{table}')");
        let named = texts(other, &columns).into_iter();
        let named = named.map(|name| format!("'{name}=' || quote(\"{name}\")"));
        let named = named.collect::<Vec<_>>().join(" || ' ' || ");
        let sql = format!("SELECT '{table}: ' || {named} FROM \"{table}\"");
        found.extend(texts(conn, &sql));
    }
    found
}

/// Who signed in, as the server answers it.
#[track_caller]
pub fn signed_in(answer: &Value) -> Person {
    Person {
        id: text(&answer["user"]["id"]),
        device: text(&answer["device_id"]),
        token: text(&answer["access_token"]),
        refresh: text(&answer["refresh_token"]),
    }
}

pub fn merge(into: &mut Value, more: Value) {
    for (name, value) in more.as_object().expect("an object") {
        into[name] = value.clone();
    }
}

/// An organization with its data in a directory, which more than one server can open.
pub struct Disk(pub PathBuf);

impl Disk {
    pub fn new() -> Self {
        let name = format!("org-people-{}", uuid::Uuid::new_v4().simple());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }

    pub fn open(&self) -> Org {
        let opened = AppState::open(&self.0, Some("org-alpha"), Some("test-bootstrap-token"));
        Org::over(opened.unwrap().0)
    }

    /// Every file under this part of the directory.
    pub fn files(&self, part: &str) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut open = vec![self.0.join(part)];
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
