//! What a Host asks the server that keeps sealed artifacts. The calls block.
//!
//! It is given tokens and sealed bytes, never a key. Only the address in the Host's configuration
//! is asked, past no redirect.

use std::fs::File;
use std::io::{Read, Seek as _, SeekFrom, Write};
use std::time::Duration;

use axum::http::Response;
use clarp_share::Token;
use serde::Deserialize;
use serde_json::{Value, json};
use ureq::{Body, SendBody};

/// An answer that is no file. None is near this.
const ANSWER_MOST: u64 = 4 * 1024 * 1024;

/// What the server says of a link in words of its own. Any other refusal is of the one call, as
/// when too many came at once or something between here and there wants a login: it is asked again.
const ITS_OWN: [&str; 16] = [
    "ended",
    "expired",
    "invalid_share",
    "link_exists",
    "no_such_link",
    "no_such_part",
    "not_ready",
    "parts_missing",
    "received",
    "share_links_off",
    "share_storage_full",
    "share_too_large",
    "taken",
    "too_many_links",
    "upload_restarted",
    "wrong_part_length",
];

/// Whether nobody can open the link any more, by this word of the server's.
pub(super) fn over(code: &str) -> bool {
    matches!(code, "ended" | "expired" | "no_such_link")
}

/// Why the server did not do it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum No {
    /// It may do it later: it cannot be reached, has trouble of its own, or did not say why not.
    Later(String),
    /// It said no, by this code.
    Refused(String),
}

/// How an upload stands.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Upload {
    pub state: String,
    pub part_bytes: u64,
    pub part_count: u64,
    /// The parts that are there.
    #[serde(default)]
    pub parts: Vec<u64>,
}

/// How a link stands.
#[derive(Debug, Clone, Deserialize)]
pub(super) struct Standing {
    pub state: String,
    #[serde(default)]
    pub taken: u64,
    #[serde(default)]
    pub received: u64,
}

/// What was taken.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Taken {
    pub bytes: u64,
    pub range_bytes: u64,
}

#[derive(Clone)]
pub(super) struct Relay {
    origin: String,
    short: ureq::Agent,
    long: ureq::Agent,
}

/// A line on which nothing has moved for so long is given up, and another one is tried: one that a
/// computer lost while it slept says nothing of that by itself.
const QUIET: Duration = Duration::from_secs(60);

/// For what takes as long as its bytes do: the whole is not timed, only silence.
fn patient(quiet: Duration) -> ureq::Agent {
    agent(None, Some(quiet))
}

fn agent(within: Option<Duration>, quiet: Option<Duration>) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(within)
        .timeout_per_read(quiet)
        .timeout_per_write(quiet)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(120)))
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .into()
}

fn bearer(token: &Token) -> String {
    format!("Bearer {}", token.expose())
}

/// What an answer says, or why there is none.
fn read(answered: Result<Response<Body>, ureq::Error>) -> Result<Value, No> {
    let mut response = answered.map_err(|why| No::Later(why.to_string()))?;
    let status = response.status().as_u16();
    let body = response
        .body_mut()
        .with_config()
        .limit(ANSWER_MOST)
        .read_to_vec()
        .map_err(|why| No::Later(why.to_string()))?;
    let said: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    if (200..300).contains(&status) {
        return Ok(said);
    }
    let code = said["error"]["code"]
        .as_str()
        .or_else(|| said["error"].as_str())
        .unwrap_or_default();
    let busy = status >= 500 && !matches!(code, "share_storage_full" | "share_links_off");
    if busy || !ITS_OWN.contains(&code) {
        return Err(No::Later(format!("HTTP {status} {code}")));
    }
    Err(No::Refused(code.to_owned()))
}

fn told<T: for<'de> Deserialize<'de>>(said: Value) -> Result<T, No> {
    serde_json::from_value(said).map_err(|_| No::Later("an answer that cannot be read".to_owned()))
}

impl Relay {
    pub(super) fn new(origin: &str) -> Self {
        Self {
            origin: origin.trim_end_matches('/').to_owned(),
            short: agent(Some(Duration::from_secs(60)), None),
            long: patient(QUIET),
        }
    }

    fn at(&self, id: &str, what: &str) -> String {
        format!("{}/v1/shares/{id}{what}", self.origin)
    }

    /// Makes a link, or asks how far one that was made has come.
    pub(super) fn create(
        &self,
        id: &str,
        owner: &Token,
        claim: &Token,
        bytes: u64,
        expires_at: i64,
        one_person: bool,
    ) -> Result<Upload, No> {
        let asked = json!({
            "claimHash": claim.hash(),
            "bytes": bytes,
            "expiresAt": expires_at,
            "onePerson": one_person,
        });
        let request = self.short.put(self.at(id, ""));
        let request = request.header("Authorization", bearer(owner));
        told(read(request.send_json(asked))?)
    }

    /// Sends part `number` of the sealed file, counted from 1.
    pub(super) fn part(
        &self,
        id: &str,
        owner: &Token,
        number: u64,
        part_bytes: u64,
        sealed: &mut File,
        bytes: u64,
    ) -> Result<(), No> {
        let from = (number - 1) * part_bytes;
        let len = part_bytes.min(bytes.saturating_sub(from));
        let unread = |why: std::io::Error| No::Later(why.to_string());
        sealed.seek(SeekFrom::Start(from)).map_err(unread)?;
        let mut piece = sealed.take(len);
        let request = self
            .long
            .put(self.at(id, &format!("/parts/{number}")))
            .header("Authorization", bearer(owner))
            .header("Content-Type", "application/octet-stream")
            .header("Content-Length", len.to_string());
        read(request.send(SendBody::from_reader(&mut piece))).map(|_| ())
    }

    pub(super) fn ready(&self, id: &str, owner: &Token) -> Result<(), No> {
        let request = self.short.post(self.at(id, "/ready"));
        let request = request.header("Authorization", bearer(owner));
        read(request.send_empty()).map(|_| ())
    }

    pub(super) fn standing(&self, id: &str, owner: &Token) -> Result<Standing, No> {
        let request = self.short.get(self.at(id, ""));
        told(read(request.header("Authorization", bearer(owner)).call())?)
    }

    pub(super) fn end(&self, id: &str, owner: &Token) -> Result<(), No> {
        let request = self.short.delete(self.at(id, ""));
        read(request.header("Authorization", bearer(owner)).call()).map(|_| ())
    }

    /// Takes what the link leads to, for the one who has `taker`. This is what counts.
    pub(super) fn take(&self, id: &str, claim: &Token, taker: &Token) -> Result<Taken, No> {
        let request = self.short.post(self.at(id, "/take"));
        let request = request.header("Authorization", bearer(claim));
        told(read(
            request.send_json(json!({ "takerHash": taker.hash() })),
        )?)
    }

    /// Writes the bytes from `from` on behind `to`, as many as the server gives at once. What came
    /// before the line broke is kept: the answer is how many came, or why none did.
    pub(super) fn content(
        &self,
        id: &str,
        taker: &Token,
        from: u64,
        taken: &Taken,
        to: &mut dyn Write,
    ) -> Result<u64, No> {
        let last = taken.bytes.min(from.saturating_add(taken.range_bytes)) - 1;
        let request = self
            .long
            .get(self.at(id, "/content"))
            .header("Authorization", bearer(taker))
            .header("Range", format!("bytes={from}-{last}"));
        let mut response = request.call().map_err(|why| No::Later(why.to_string()))?;
        if response.status().as_u16() != 206 {
            return Err(match read(Ok(response)) {
                Err(no) => no,
                Ok(_) => No::Later("the server gave another part than was asked for".to_owned()),
            });
        }
        let starts = format!("bytes {from}-");
        let range = response.headers().get("content-range");
        if !range.is_some_and(|said| said.as_bytes().starts_with(starts.as_bytes())) {
            return Err(No::Later("the server gave another part".to_owned()));
        }
        let mut body = response.body_mut().as_reader().take(last - from + 1);
        let (mut piece, mut came) = (vec![0; 256 * 1024], 0);
        loop {
            match body.read(&mut piece) {
                Ok(0) => break,
                Ok(read) => {
                    // A full disk is told of as itself, not as a broken line.
                    to.write_all(&piece[..read])
                        .map_err(|why| No::Refused(super::kept::disk(&why).to_owned()))?;
                    came += read as u64;
                }
                Err(_) if came > 0 => break,
                Err(why) => return Err(No::Later(why.to_string())),
            }
        }
        match came {
            0 => Err(No::Later("the line broke".to_owned())),
            came => Ok(came),
        }
    }

    pub(super) fn received(&self, id: &str, taker: &Token) -> Result<(), No> {
        let request = self.short.post(self.at(id, "/received"));
        let request = request.header("Authorization", bearer(taker));
        read(request.send_empty()).map(|_| ())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc;

    use super::*;

    /// A server that does this with the first one who calls, and then says nothing more until the
    /// answer is a sender that is dropped.
    fn silent(does: impl FnOnce(&mut TcpStream) + Send + 'static) -> (Relay, mpsc::Sender<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let (over, waits) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            does(&mut stream);
            let _ = waits.recv();
        });
        let relay = Relay {
            long: patient(Duration::from_millis(300)),
            ..Relay::new(&origin)
        };
        (relay, over)
    }

    /// As when a computer slept, or came to another network: no data, and no error either.
    #[test]
    fn a_download_on_a_line_that_went_quiet_keeps_what_came_and_goes_on() {
        let (relay, _over) = silent(|stream| {
            let mut asked = [0; 4096];
            let _ = stream.read(&mut asked).unwrap();
            let head = "HTTP/1.1 206 Partial Content\r\ncontent-length: 10\r\n\
                        content-range: bytes 0-9/10\r\n\r\nhalf.";
            stream.write_all(head.as_bytes()).unwrap();
        });
        let taken = Taken {
            bytes: 10,
            range_bytes: 10,
        };
        let mut came = Vec::new();
        let token = Token::new().unwrap();
        let read = relay.content("one", &token, 0, &taken, &mut came);
        assert_eq!((read, came.as_slice()), (Ok(5), &b"half."[..]));
    }

    #[test]
    fn an_upload_that_nobody_takes_is_given_up() {
        let (relay, _over) = silent(|_| {});
        let scratch = crate::org::testing::Scratch::new("links-quiet");
        let path = scratch.path().join("sealed");
        // More than the line between the two holds by itself.
        let bytes = 64 * 1024 * 1024;
        std::fs::write(&path, vec![1; bytes]).unwrap();
        let mut sealed = File::open(path).unwrap();
        let token = Token::new().unwrap();
        let bytes = bytes as u64;
        let sent = relay.part("one", &token, 1, bytes, &mut sealed, bytes);
        assert!(matches!(sent, Err(No::Later(_))), "{sent:?}");
    }
}
