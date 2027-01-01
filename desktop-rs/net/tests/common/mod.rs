//! An organization that a test plays: it answers what the test says, and
//! keeps what it was asked.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;

pub fn hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Clone, Debug)]
pub struct Request {
    pub line: String,
    pub headers: BTreeMap<String, String>,
    pub body: String,
}

pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Leave the length out, as a server that streams does.
    pub unsized_body: bool,
    /// Say nothing more, and leave the connection as it is.
    pub falls_silent: bool,
    /// Answer once the test has added a permit here.
    pub held_by: Option<Arc<Semaphore>>,
}

impl Reply {
    pub fn new(status: u16, content_type: &str, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".into(), content_type.into())],
            body: body.into(),
            unsized_body: false,
            falls_silent: false,
            held_by: None,
        }
    }

    pub fn json(body: Value) -> Self {
        Self::new(200, "application/json", body.to_string())
    }

    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    pub fn stream(text: impl Into<Vec<u8>>) -> Self {
        Self { unsized_body: true, ..Self::new(200, "text/event-stream", text) }
    }

    pub fn events(events: &[(&str, &str, Value)]) -> Self {
        let blocks = events.iter().map(|(id, event, data)| format!("id: {id}\nevent: {event}\ndata: {data}\n\n"));
        Self::stream(blocks.collect::<String>())
    }
}

pub struct Org {
    pub base: String,
    pub seen: Arc<Mutex<Vec<Request>>>,
}

impl Org {
    /// `answer` gets each request and how many came before it.
    pub async fn start(answer: impl Fn(&Request, usize) -> Reply + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let seen: Arc<Mutex<Vec<Request>>> = Arc::default();
        let (record, answer) = (seen.clone(), Arc::new(answer));
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let (record, answer) = (record.clone(), answer.clone());
                tokio::spawn(async move {
                    let mut stream = BufReader::new(socket);
                    let mut line = String::new();
                    if stream.read_line(&mut line).await.unwrap_or(0) == 0 {
                        return;
                    }
                    let mut request = Request { line: line.trim().into(), headers: BTreeMap::new(), body: String::new() };
                    loop {
                        line.clear();
                        if stream.read_line(&mut line).await.unwrap_or(0) == 0 || line == "\r\n" {
                            break;
                        }
                        let (name, value) = line.trim().split_once(':').unwrap();
                        request.headers.insert(name.to_lowercase(), value.trim().into());
                    }
                    let length = request.headers.get("content-length").and_then(|length| length.parse().ok()).unwrap_or(0);
                    let mut body = vec![0; length];
                    if stream.read_exact(&mut body).await.is_err() {
                        return;
                    }
                    request.body = String::from_utf8_lossy(&body).into_owned();
                    let before = {
                        let mut all = record.lock().unwrap();
                        all.push(request.clone());
                        all.len() - 1
                    };
                    let reply = answer(&request, before);
                    if let Some(gate) = &reply.held_by {
                        gate.acquire().await.unwrap().forget();
                    }
                    let mut head = format!("HTTP/1.1 {} test\r\nConnection: close\r\n", reply.status);
                    for (name, value) in &reply.headers {
                        head += &format!("{name}: {value}\r\n");
                    }
                    if !reply.unsized_body && !reply.headers.iter().any(|(name, _)| name == "Content-Length") {
                        head += &format!("Content-Length: {}\r\n", reply.body.len());
                    }
                    let socket = stream.get_mut();
                    let _ = socket.write_all(format!("{head}\r\n").as_bytes()).await;
                    let _ = socket.write_all(&reply.body).await;
                    if reply.falls_silent {
                        std::future::pending::<()>().await;
                    }
                    let _ = socket.shutdown().await;
                });
            }
        });
        Self { base, seen }
    }

    /// What was asked for, without how it was asked.
    pub fn lines(&self) -> Vec<String> {
        self.seen.lock().unwrap().iter().map(|request| request.line.clone()).collect()
    }

    pub fn header(&self, name: &str) -> Vec<Option<String>> {
        self.seen.lock().unwrap().iter().map(|r| r.headers.get(name).cloned()).collect()
    }
}

pub fn recording(long: u32) -> Vec<u8> {
    (0..long).map(|n| (n % 251) as u8).collect()
}

pub fn tag_of(file: &[u8]) -> String {
    format!("\"{}\"", hex(file))
}

/// The answer of whoever sends parts of a file. It says that the file may be
/// kept for good, as it never changes.
pub fn part(request: &Request, file: &[u8], tag: &str) -> Reply {
    let known = request.headers.get("if-range").is_none_or(|known| known == tag);
    let asked = request.headers.get("range").filter(|_| known).map(|range| {
        let (first, last) = range.strip_prefix("bytes=").unwrap().split_once('-').unwrap();
        (first.parse::<usize>().unwrap(), last.parse::<usize>().unwrap())
    });
    let long = file.len();
    let reply = match asked {
        Some((first, _)) if first >= long => Reply::new(416, "application/json", "{}").header("Content-Range", &format!("bytes */{long}")),
        Some((first, last)) => {
            let last = last.min(long - 1);
            Reply::new(206, "audio/mpeg", &file[first..=last]).header("Content-Range", &format!("bytes {first}-{last}/{long}"))
        }
        None => Reply::new(200, "audio/mpeg", file),
    };
    reply.header("ETag", tag).header("Cache-Control", "private, max-age=31536000, immutable")
}
