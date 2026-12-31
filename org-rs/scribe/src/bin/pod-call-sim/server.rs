//! What an app asks of the organization server, and how it hears from it.
use futures_util::StreamExt;
use reqwest::{Client, Method, Url};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::net::{SocketAddr, UdpSocket};
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::sync::mpsc::UnboundedSender;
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

pub struct Server {
    http: Client,
    base: Url,
    session: OnceLock<Session>,
}

impl Server {
    pub fn new(base: &str) -> Result<Arc<Self>, String> {
        let base = Url::parse(base).map_err(|err| format!("{base}: {err}"))?;
        let http = Client::builder().no_proxy().connect_timeout(PATIENCE);
        // A line that was opened in another network is dead, and nobody says so.
        let http = http.pool_max_idle_per_host(0);
        let http = http.build().map_err(|err| err.to_string())?;
        Ok(Arc::new(Self {
            http,
            base,
            session: OnceLock::new(),
        }))
    }

    pub fn session(&self) -> Option<&Session> {
        self.session.get()
    }

    /// Whose device this is. Nobody's, before it has signed in.
    pub fn me(&self) -> &str {
        self.session().map_or("", |session| &session.user_id)
    }

    fn request(&self, method: Method, path: &str) -> Result<reqwest::RequestBuilder, String> {
        let url = self.base.join(path).map_err(|err| err.to_string())?;
        let request = self.http.request(method, url);
        Ok(match self.session() {
            Some(session) => request.bearer_auth(&session.access_token),
            None => request,
        })
    }

    pub async fn ask(&self, method: &str, path: &str, body: &Value) -> Result<Answer, String> {
        let method = Method::from_bytes(method.as_bytes()).map_err(|err| err.to_string())?;
        let mut request = self.request(method, path)?.timeout(PATIENCE);
        if !body.is_null() {
            request = request.json(body);
        }
        let failed = |err: reqwest::Error| err.without_url().to_string();
        let answer = request.send().await.map_err(failed)?;
        let status = answer.status().as_u16();
        let body = answer.bytes().await.map_err(failed)?;
        let body = serde_json::from_slice(&body)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&body).into_owned()));
        Ok(Answer { status, body })
    }

    pub async fn post(&self, path: &str, body: Value) -> Result<Answer, String> {
        self.ask("POST", path, &body).await
    }

    /// Signs in with what an administrator gave this person, and keeps the session in a file if
    /// there is to be one.
    pub async fn sign_in(&self, with: &Value, keep: Option<&Path>) -> Result<Answer, String> {
        let first = with["bootstrap_token"].is_string();
        let path = if first { "bootstrap" } else { "join" };
        let mut body = with.clone();
        body["device_kind"] = json!("app");
        let answer = self.post(&format!("/v1/auth/{path}"), body).await?;
        let text = |value: &Value| value.as_str().unwrap_or_default().to_string();
        if answer.is_ok() {
            let session = Session {
                user_id: text(&answer.body["user"]["id"]),
                device_id: text(&answer.body["device_id"]),
                access_token: text(&answer.body["access_token"]),
            };
            if let Some(file) = keep {
                let session = serde_json::to_vec(&session).map_err(|err| err.to_string())?;
                write_private(file, &session)?;
            }
            let _ = self.session.set(session);
        }
        Ok(answer)
    }

    /// Goes on as the device that signed in before.
    pub fn go_on(&self, file: &Path) -> Result<(), String> {
        let session = std::fs::read(file).map_err(|err| err.to_string())?;
        let session = serde_json::from_slice(&session).map_err(|err| err.to_string())?;
        let _ = self.session.set(session);
        Ok(())
    }

    /// Passes on what the stream of events tells, for as long as somebody hears it. Whenever it
    /// begins, also after it was cut off, `None` comes first: what happened before is to be read.
    pub async fn listen(self: Arc<Self>, to: UnboundedSender<Option<(String, Value)>>) {
        let mut last_id: Option<String> = None;
        loop {
            let mut request = match self.request(Method::GET, "/v1/events") {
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
                }
            }
            sleep(Duration::from_millis(500)).await;
        }
    }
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
