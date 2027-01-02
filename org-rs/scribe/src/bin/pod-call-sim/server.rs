//! What an app asks of the organization server, and how it hears from it.
use futures_util::StreamExt;
use reqwest::header::CONTENT_TYPE;
use reqwest::{Client, Method, Url};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::net::{SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::{watch, Mutex};
use tokio::time::{sleep, timeout};

const PATIENCE: Duration = Duration::from_secs(10);
/// The server says something at least this often, if only that it is there.
const SILENCE: Duration = Duration::from_secs(20);

/// What a device keeps of having signed in.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub user_id: String,
    pub device_id: String,
    access_token: String,
    refresh_token: String,
}

#[derive(Debug)]
pub struct Answer {
    pub status: u16,
    pub body: Value,
}

impl Answer {
    pub fn is_ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// What went wrong, in the word that the server has for it.
    pub fn code(&self) -> &str {
        self.body["error"].as_str().unwrap_or("no_word_for_it")
    }
}

/// What came back as it is, whether or not it is JSON.
pub struct File {
    pub status: u16,
    pub kind: String,
    pub bytes: Vec<u8>,
}

pub struct Server {
    http: Client,
    base: Url,
    /// Nobody's, before somebody has signed in.
    session: watch::Sender<Option<Session>>,
    /// The file that keeps the session, if there is to be one.
    file: Option<PathBuf>,
    /// Held while it gets another token.
    renews: Mutex<()>,
}

impl Server {
    /// If the file is there, this goes on as the device that signed in before.
    pub fn new(base: &str, file: Option<PathBuf>) -> Result<Arc<Self>, String> {
        let base = Url::parse(base).map_err(|err| format!("{base}: {err}"))?;
        let before = file.as_deref().filter(|file| file.exists());
        let before = before.map(|file| {
            let session = std::fs::read(file).map_err(|err| err.to_string())?;
            serde_json::from_slice(&session).map_err(|err| err.to_string())
        });
        let http = Client::builder().no_proxy().connect_timeout(PATIENCE);
        // A line that was opened in another network is dead, and nobody says so.
        let http = http.pool_max_idle_per_host(0);
        let http = http.build().map_err(|err| err.to_string())?;
        Ok(Arc::new(Self {
            http,
            base,
            session: watch::Sender::new(before.transpose()?),
            file,
            renews: Mutex::default(),
        }))
    }

    pub fn session(&self) -> Option<Session> {
        self.session.borrow().clone()
    }

    /// Whose device this is. Nobody's, before it has signed in.
    pub fn me(&self) -> String {
        self.session().map_or_else(String::new, |now| now.user_id)
    }

    fn request(
        &self,
        by: Option<&Session>,
        method: Method,
        path: &str,
    ) -> Result<reqwest::RequestBuilder, String> {
        let url = self.base.join(path).map_err(|err| err.to_string())?;
        let request = self.http.request(method, url);
        Ok(match by {
            Some(session) => request.bearer_auth(&session.access_token),
            None => request,
        })
    }

    pub async fn ask(&self, method: &str, path: &str, body: &Value) -> Result<Answer, String> {
        let File { status, bytes, .. } = self.fetch(method, path, body).await?;
        let body = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
        Ok(Answer { status, body })
    }

    /// The same, for what is no JSON.
    pub async fn fetch(&self, method: &str, path: &str, body: &Value) -> Result<File, String> {
        let session = self.session();
        let file = self.fetch_by(session.as_ref(), method, path, body).await?;
        match session {
            Some(over) if file.status == 401 && self.renew(&over).await => {
                let session = self.session();
                self.fetch_by(session.as_ref(), method, path, body).await
            }
            _ => Ok(file),
        }
    }

    /// Gets another token, because this one is not taken any more: it is good for an hour. `false`:
    /// this device is signed in no longer, or the server does not answer.
    async fn renew(&self, over: &Session) -> bool {
        // What it gets one with is good for once.
        let _alone = self.renews.lock().await;
        let Some(mut session) = self.session() else {
            return false;
        };
        if session.access_token != over.access_token {
            return true;
        }
        if session.refresh_token.is_empty() {
            return false;
        }
        let body = json!({"refresh_token": session.refresh_token, "device_kind": "app"});
        let asked = self.fetch_by(None, "POST", "/v1/auth/refresh", &body).await;
        match asked {
            Ok(answer) if answer.status == 200 => {
                let new: Value = serde_json::from_slice(&answer.bytes).unwrap_or_default();
                session.access_token = text(&new["access_token"]);
                session.refresh_token = text(&new["refresh_token"]);
                self.keep(session).is_ok()
            }
            Ok(answer) if answer.status == 401 => {
                // It knows now, and does not ask again.
                session.refresh_token.clear();
                self.session.send_replace(Some(session));
                false
            }
            _ => false,
        }
    }

    async fn fetch_by(
        &self,
        by: Option<&Session>,
        method: &str,
        path: &str,
        body: &Value,
    ) -> Result<File, String> {
        let method = Method::from_bytes(method.as_bytes()).map_err(|err| err.to_string())?;
        let mut request = self.request(by, method, path)?.timeout(PATIENCE);
        if !body.is_null() {
            request = request.json(body);
        }
        let failed = |err: reqwest::Error| err.without_url().to_string();
        let answer = request.send().await.map_err(failed)?;
        let status = answer.status().as_u16();
        let kind = answer.headers().get(CONTENT_TYPE);
        let kind = kind.and_then(|kind| kind.to_str().ok());
        Ok(File {
            status,
            kind: kind.unwrap_or_default().to_string(),
            bytes: answer.bytes().await.map_err(failed)?.to_vec(),
        })
    }

    pub async fn post(&self, path: &str, body: Value) -> Result<Answer, String> {
        self.ask("POST", path, &body).await
    }

    fn keep(&self, session: Session) -> Result<(), String> {
        if let Some(file) = &self.file {
            let session = serde_json::to_vec(&session).map_err(|err| err.to_string())?;
            write_private(file, &session)?;
        }
        self.session.send_replace(Some(session));
        Ok(())
    }

    /// Signs in with what an administrator gave this person.
    pub async fn sign_in(&self, with: &Value) -> Result<Answer, String> {
        let first = with["bootstrap_token"].is_string();
        let path = if first { "bootstrap" } else { "join" };
        let mut body = with.clone();
        body["device_kind"] = json!("app");
        let answer = self.post(&format!("/v1/auth/{path}"), body).await?;
        if answer.is_ok() {
            self.keep(Session {
                user_id: text(&answer.body["user"]["id"]),
                device_id: text(&answer.body["device_id"]),
                access_token: text(&answer.body["access_token"]),
                refresh_token: text(&answer.body["refresh_token"]),
            })?;
        }
        Ok(answer)
    }

    /// Passes on what the stream of events tells, for as long as somebody hears it. Whenever it
    /// begins, also after it was cut off, `None` comes first: what happened before is to be read.
    pub async fn listen(self: Arc<Self>, to: UnboundedSender<Option<(String, Value)>>) {
        let mut last_id: Option<String> = None;
        loop {
            let session = self.session();
            let mut request = match self.request(session.as_ref(), Method::GET, "/v1/events") {
                Ok(request) => request,
                Err(_) => return,
            };
            if let Some(id) = &last_id {
                request = request.header("Last-Event-ID", id);
            }
            if let Ok(Ok(answer)) = timeout(PATIENCE, request.send()).await {
                if answer.status().is_success() {
                    if to.send(None).is_err() {
                        return;
                    }
                    let elsewhere = elsewhere(answer.remote_addr());
                    tokio::pin!(elsewhere);
                    let mut stream = answer.bytes_stream();
                    let mut lines = Lines::default();
                    loop {
                        let piece = tokio::select! {
                            piece = timeout(SILENCE, stream.next()) => piece,
                            () = &mut elsewhere => break,
                        };
                        let Ok(Some(Ok(piece))) = piece else { break };
                        for event in lines.add(&piece) {
                            last_id = event.id.or(last_id);
                            if to.send(Some((event.name, event.data))).is_err() {
                                return;
                            }
                        }
                    }
                } else if let (401, Some(over)) = (answer.status().as_u16(), &session) {
                    self.renew(over).await;
                }
            }
            sleep(Duration::from_millis(500)).await;
        }
    }
}

pub fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

/// Returns once this machine has another address towards the server than now. It went to another
/// network then, and what was open before is dead. Nobody at the other end says so, but an app
/// hears it from its system.
async fn elsewhere(server: Option<SocketAddr>) {
    let own = || {
        let socket = UdpSocket::bind("0.0.0.0:0").ok()?;
        // This sends nothing. It only asks which way it would go.
        socket.connect(server?).ok()?;
        Some(socket.local_addr().ok()?.ip())
    };
    let first = own();
    while own().is_none_or(|now| Some(now) == first) {
        sleep(Duration::from_millis(500)).await;
    }
}

/// Writes a file that nobody else reads.
pub fn write_private(path: &Path, what: &[u8]) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true).mode(0o600);
    let written = options.open(path).and_then(|mut file| file.write_all(what));
    written.map_err(|err| format!("{}: {err}", path.display()))
}

#[derive(Debug, Default, PartialEq)]
struct Event {
    id: Option<String>,
    name: String,
    data: Value,
}

/// Makes events of the pieces that a stream comes in.
#[derive(Default)]
struct Lines {
    rest: Vec<u8>,
    event: Event,
}

impl Lines {
    fn add(&mut self, piece: &[u8]) -> Vec<Event> {
        self.rest.extend_from_slice(piece);
        let mut events = Vec::new();
        while let Some(end) = self.rest.iter().position(|byte| *byte == b'\n') {
            let line: Vec<u8> = self.rest.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line).trim_end().to_string();
            match line.split_once(':') {
                Some(("id", id)) => self.event.id = Some(id.trim().to_string()),
                Some(("event", name)) => self.event.name = name.trim().to_string(),
                Some(("data", data)) => {
                    self.event.data = serde_json::from_str(data.trim()).unwrap_or(Value::Null);
                }
                // An empty line ends an event, and one that begins with a colon says nothing.
                None if line.is_empty() && !self.event.name.is_empty() => {
                    events.push(std::mem::take(&mut self.event));
                }
                _ => {}
            }
        }
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use std::sync::Mutex;
    use tokio::net::TcpListener;
    use tokio::sync::mpsc::unbounded_channel;

    /// What an organization knows of the one device that it has.
    #[derive(Default)]
    struct Known {
        /// Which of its tokens is good, and whether that one is over.
        token: usize,
        is_over: bool,
        is_out: bool,
        asked_for_another: usize,
    }

    type Organization = Arc<Mutex<Known>>;

    async fn organization() -> (String, Organization) {
        fn tokens(known: &Known) -> Json<Value> {
            let token = known.token;
            Json(
                json!({"user": {"id": "usr_alice"}, "device_id": "dev_phone",
                "access_token": format!("at-{token}"), "refresh_token": format!("rt-{token}")}),
            )
        }
        async fn hello(State(known): State<Organization>, headers: HeaderMap) -> StatusCode {
            let known = known.lock().unwrap();
            let good = format!("Bearer at-{}", known.token);
            if headers["authorization"] == good.as_str() && !known.is_over {
                StatusCode::OK
            } else {
                StatusCode::UNAUTHORIZED
            }
        }
        async fn refresh(
            State(known): State<Organization>,
            Json(with): Json<Value>,
        ) -> Result<Json<Value>, StatusCode> {
            let mut known = known.lock().unwrap();
            known.asked_for_another += 1;
            if known.is_out || with["refresh_token"] != format!("rt-{}", known.token) {
                return Err(StatusCode::UNAUTHORIZED);
            }
            (known.token, known.is_over) = (known.token + 1, false);
            Ok(tokens(&known))
        }
        let known = Organization::default();
        let join =
            |State(known): State<Organization>| async move { tokens(&known.lock().unwrap()) };
        let routes = Router::new()
            .route("/v1/auth/join", post(join))
            .route("/v1/auth/refresh", post(refresh))
            .route("/v1/me", get(hello))
            .route("/v1/events", get(hello))
            .with_state(Arc::clone(&known));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
        (url, known)
    }

    /// A token is good for an hour, and people talk for longer than that.
    #[tokio::test]
    async fn a_device_stays_signed_in_for_as_long_as_it_may() {
        let (url, known) = organization().await;
        let file = std::env::temp_dir().join(format!("pod-call-sim-{}.json", std::process::id()));
        let server = Server::new(&url, Some(file.clone())).unwrap();
        let hello = |server: Arc<Server>| async move {
            server
                .ask("GET", "/v1/me", &Value::Null)
                .await
                .unwrap()
                .status
        };
        assert_eq!(
            server
                .sign_in(&json!({"code": "example"}))
                .await
                .unwrap()
                .status,
            200
        );
        assert_eq!(hello(Arc::clone(&server)).await, 200);

        // What it gets another one with is good for once, so two of them do not both ask.
        known.lock().unwrap().is_over = true;
        let both = tokio::join!(hello(Arc::clone(&server)), hello(Arc::clone(&server)));
        assert_eq!(both, (200, 200));
        assert_eq!(known.lock().unwrap().asked_for_another, 1);

        // Its stream of events begins again as well.
        known.lock().unwrap().is_over = true;
        let (to, mut from) = unbounded_channel();
        let listens = tokio::spawn(Arc::clone(&server).listen(to));
        let begun = timeout(Duration::from_secs(5), from.recv()).await;
        assert_eq!(begun.unwrap(), Some(None));
        listens.abort();

        // It was killed, and goes on with what it has kept.
        let again = Server::new(&url, Some(file.clone())).unwrap();
        std::fs::remove_file(file).unwrap();
        assert_eq!(again.me(), "usr_alice");
        assert_eq!(hello(Arc::clone(&again)).await, 200);
        assert_eq!(known.lock().unwrap().asked_for_another, 2);

        // Somebody has signed it out. It asks once, and then knows.
        known.lock().unwrap().is_over = true;
        known.lock().unwrap().is_out = true;
        assert_eq!(hello(Arc::clone(&again)).await, 401);
        assert_eq!(hello(again).await, 401);
        assert_eq!(known.lock().unwrap().asked_for_another, 3);
    }

    #[test]
    fn events_are_whole_however_they_come() {
        let stream = "id: 7\nevent: call_updated\ndata: {\"state\":\"ringing\"}\n\n:\n\nid: 8\n\
                      event: room_notice\ndata: {}\n\n";
        let all = |size: usize| {
            let mut lines = Lines::default();
            let pieces = stream.as_bytes().chunks(size);
            pieces
                .flat_map(|piece| lines.add(piece))
                .collect::<Vec<_>>()
        };
        let events = all(stream.len());
        assert_eq!(events.len(), 2, "{events:?}");
        assert_eq!(events[0].name, "call_updated");
        assert_eq!(events[0].data, json!({"state":"ringing"}));
        assert_eq!(events[1].id.as_deref(), Some("8"));
        assert_eq!(all(1), events);
        assert_eq!(all(7), events);
    }
}
