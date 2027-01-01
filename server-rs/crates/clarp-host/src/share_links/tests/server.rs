//! A stand-in for the server that keeps sealed artifacts, on a port of this computer's loopback.
//! It answers what the real one answers, in parts small enough that a short artifact has several,
//! and it keeps what it was sent, so that a test can see what left a computer.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard};

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::response::{IntoResponse as _, Response};
use serde_json::{Value, json};

pub(super) const PART: usize = 300;

#[derive(Default)]
pub(super) struct Kept {
    owner: String,
    claim: String,
    bytes: usize,
    expires_at: i64,
    one_person: bool,
    parts: BTreeMap<usize, Vec<u8>>,
    content: Option<Vec<u8>>,
    ended: bool,
    /// Who took it, and whether they have all of it.
    takers: BTreeMap<String, bool>,
}

#[derive(Default)]
pub(super) struct Shelf {
    pub links: HashMap<String, Kept>,
    /// Every request as `METHOD /path`, in order.
    pub asked: Vec<String>,
    /// Where each piece of a download began.
    pub ranges: Vec<String>,
    /// Everything that was sent, in headers and in bodies.
    sent: Vec<u8>,
    pub now: i64,
    /// Nobody gets an answer.
    pub away: bool,
    pub full: bool,
    /// It answers everything with this.
    pub refuses: Option<(u16, &'static str)>,
    /// So many parts are taken before the line breaks.
    pub parts_left: Option<usize>,
    /// The next piece of a download breaks off after so many bytes.
    pub breaks_after: Option<usize>,
}

pub(super) struct Server {
    pub origin: String,
    shelf: Arc<Mutex<Shelf>>,
    runtime: Option<tokio::runtime::Runtime>,
}

/// A test ends inside a runtime of its own, where another may not be waited for.
impl Drop for Server {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

type Answer = Result<Value, (u16, &'static str)>;

impl Server {
    pub(super) fn start(now: i64) -> Self {
        let shelf = Arc::new(Mutex::new(Shelf {
            now,
            ..Shelf::default()
        }));
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let socket = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        socket.set_nonblocking(true).unwrap();
        let origin = format!("http://{}", socket.local_addr().unwrap());
        let routes = axum::Router::new()
            .fallback(answer)
            .with_state(shelf.clone());
        runtime.spawn(async move {
            let socket = tokio::net::TcpListener::from_std(socket).unwrap();
            axum::serve(socket, routes).await.unwrap();
        });
        Self {
            origin,
            shelf,
            runtime: Some(runtime),
        }
    }

    pub(super) fn shelf(&self) -> MutexGuard<'_, Shelf> {
        self.shelf.lock().unwrap()
    }

    /// Whether these words reached it in any form it could read.
    pub(super) fn knows(&self, words: &str) -> bool {
        let sent = &self.shelf().sent;
        sent.windows(words.len())
            .any(|some| some == words.as_bytes())
    }

    /// Puts sealed bytes there as another Host would have.
    pub(super) fn holds(&self, id: &str, claim: &str, content: Vec<u8>, expires_at: i64) {
        let kept = Kept {
            claim: claim.to_owned(),
            bytes: content.len(),
            content: Some(content),
            expires_at,
            ..Kept::default()
        };
        self.shelf().links.insert(id.to_owned(), kept);
    }

    /// Changes one byte in the middle of what is kept.
    pub(super) fn spoils(&self, id: &str) {
        let mut shelf = self.shelf();
        let content = shelf.links.get_mut(id).unwrap().content.as_mut().unwrap();
        let middle = content.len() / 2;
        content[middle] ^= 1;
    }

    /// Has it say that something else is kept there than is.
    pub(super) fn says_it_has(&self, id: &str, bytes: usize) {
        self.shelf().links.get_mut(id).unwrap().bytes = bytes;
    }

    pub(super) fn taken(&self, id: &str) -> usize {
        self.shelf().links[id].takers.len()
    }

    pub(super) fn count(&self, what: &str) -> usize {
        let shelf = self.shelf();
        shelf.asked.iter().filter(|one| one.contains(what)).count()
    }
}

impl Kept {
    fn state(&self, now: i64) -> &'static str {
        match () {
            () if self.ended => "ended",
            () if self.one_person && !self.takers.is_empty() => "taken",
            () if now >= self.expires_at => "expired",
            () if self.content.is_some() => "open",
            () => "sending",
        }
    }

    fn over(&self, now: i64) -> Result<(), (u16, &'static str)> {
        match self.state(now) {
            "ended" => Err((410, "ended")),
            "expired" => Err((410, "expired")),
            _ => Ok(()),
        }
    }

    fn sending(&self, now: i64) -> Value {
        json!({
            "state": self.state(now), "partBytes": PART, "partCount": self.bytes.div_ceil(PART),
            "parts": self.parts.keys().collect::<Vec<_>>(), "expiresAt": self.expires_at,
        })
    }

    fn standing(&self, now: i64) -> Value {
        json!({
            "state": self.state(now), "taken": self.takers.len(),
            "received": self.takers.values().filter(|all| **all).count(),
        })
    }
}

async fn answer(
    State(shelf): State<Arc<Mutex<Shelf>>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut shelf = shelf.lock().unwrap();
    shelf.asked.push(format!("{method} {uri}"));
    for value in headers.values() {
        shelf.sent.extend(value.as_bytes());
    }
    shelf.sent.extend(uri.to_string().as_bytes());
    shelf.sent.extend(&body);
    if shelf.away {
        // What stands between a Host and the server says it in words of its own.
        return (StatusCode::BAD_GATEWAY, "<html>bad gateway</html>").into_response();
    }
    if let Some(no) = shelf.refuses {
        return said(Err(no));
    }
    let path = uri.path().to_owned();
    let words: Vec<&str> = path.trim_start_matches("/v1/shares/").split('/').collect();
    let by = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok()?.strip_prefix("Bearer "))
        .map(clarp_share::hash)
        .unwrap_or_default();
    if let (&Method::GET, [id, "content"]) = (&method, &words[..]) {
        let range = headers.get(header::RANGE).unwrap().to_str().unwrap();
        return match content(&mut shelf, id, &by, range) {
            Ok(response) => response,
            Err(no) => said(Err(no)),
        };
    }
    said(asked(&mut shelf, &method, &words, &by, &body))
}

fn said(answer: Answer) -> Response {
    match answer {
        Ok(said) => Json(said).into_response(),
        Err((status, code)) => (
            StatusCode::from_u16(status).unwrap(),
            Json(json!({ "error": { "code": code, "message": code }, "requestId": "r" })),
        )
            .into_response(),
    }
}

fn asked(shelf: &mut Shelf, method: &Method, words: &[&str], by: &str, body: &[u8]) -> Answer {
    const UNKNOWN: (u16, &str) = (404, "no_such_link");
    let now = shelf.now;
    let asked: Value = serde_json::from_slice(body).unwrap_or_default();
    let id = words[0];
    if let (&Method::PUT, [_]) = (method, words) {
        if !shelf.links.contains_key(id) {
            if shelf.full {
                return Err((507, "share_storage_full"));
            }
            let kept = Kept {
                owner: by.to_owned(),
                claim: asked["claimHash"].as_str().unwrap().to_owned(),
                bytes: usize::try_from(asked["bytes"].as_u64().unwrap()).unwrap(),
                expires_at: asked["expiresAt"].as_i64().unwrap(),
                one_person: asked["onePerson"].as_bool().unwrap(),
                ..Kept::default()
            };
            shelf.links.insert(id.to_owned(), kept);
        }
        let link = &shelf.links[id];
        return if link.owner == by {
            Ok(link.sending(now))
        } else {
            Err(UNKNOWN)
        };
    }
    let link = shelf.links.get_mut(id).ok_or(UNKNOWN)?;
    match (method.as_str(), &words[1..]) {
        ("POST", ["take"]) if link.claim == by => {
            if link.ended {
                return Err((410, "ended"));
            }
            let taker = asked["takerHash"].as_str().unwrap();
            if !link.takers.contains_key(taker) {
                match link.state(now) {
                    "taken" => return Err((409, "taken")),
                    "expired" => return Err((410, "expired")),
                    "sending" => return Err((425, "not_ready")),
                    _ => link.takers.insert(taker.to_owned(), false),
                };
            }
            Ok(json!({ "bytes": link.bytes, "rangeBytes": PART }))
        }
        ("POST", ["received"]) => {
            *link.takers.get_mut(by).ok_or(UNKNOWN)? = true;
            if link.one_person {
                link.content = None;
            }
            Ok(json!({ "received": true }))
        }
        _ if link.owner != by => Err(UNKNOWN),
        ("GET", []) => Ok(link.standing(now)),
        ("DELETE", []) => {
            link.ended = true;
            link.content = None;
            Ok(link.standing(now))
        }
        ("PUT", ["parts", number]) => {
            link.over(now)?;
            match &mut shelf.parts_left {
                Some(0) => return Err((502, "")),
                Some(left) => *left -= 1,
                None => {}
            }
            let number: usize = number.parse().unwrap();
            let long = PART.min(link.bytes - (number - 1) * PART);
            if body.len() != long {
                return Err((400, "wrong_part_length"));
            }
            link.parts.insert(number, body.to_vec());
            Ok(link.sending(now))
        }
        ("POST", ["ready"]) => {
            link.over(now)?;
            if link.parts.len() != link.bytes.div_ceil(PART) {
                return Err((409, "parts_missing"));
            }
            link.content = Some(link.parts.values().flatten().copied().collect());
            Ok(link.standing(now))
        }
        _ => Err(UNKNOWN),
    }
}

fn content(
    shelf: &mut Shelf,
    id: &str,
    by: &str,
    range: &str,
) -> Result<Response, (u16, &'static str)> {
    shelf.ranges.push(range.to_owned());
    let link = shelf.links.get(id).ok_or((404, "no_such_link"))?;
    if !link.takers.contains_key(by) {
        return Err((404, "no_such_link"));
    }
    if link.ended {
        return Err((410, "ended"));
    }
    let all = link.content.as_ref().ok_or((410, "received"))?;
    let (from, to) = range
        .strip_prefix("bytes=")
        .and_then(|range| range.split_once('-'))
        .unwrap();
    let (from, to): (usize, usize) = (from.parse().unwrap(), to.parse().unwrap());
    let to = to.min(all.len() - 1).min(from + PART - 1);
    let piece = all[from..=to].to_vec();
    let answer = Response::builder()
        .status(StatusCode::PARTIAL_CONTENT)
        .header(header::CONTENT_LENGTH, piece.len())
        .header(
            header::CONTENT_RANGE,
            format!("bytes {from}-{to}/{}", all.len()),
        );
    let body = match shelf.breaks_after.take() {
        None => Body::from(piece),
        Some(some) => {
            let first = Bytes::copy_from_slice(&piece[..some]);
            let first = futures_util::stream::once(async { Ok(first) });
            // What came first is on its way before the line breaks.
            let then = futures_util::stream::once(async {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                Err(std::io::Error::other("the line broke"))
            });
            Body::from_stream(futures_util::StreamExt::chain(first, then))
        }
    };
    Ok(answer.body(body).unwrap())
}
