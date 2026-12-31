//! Parts of the Host's media, read as a player asks for them: a byte range
//! of an artifact's file with the same credential, origin and redirect rules
//! as `get_bytes`, so an in-app player streams without ever holding the URL
//! or the token itself.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use reqwest::header::{CONTENT_RANGE, RANGE, TRANSFER_ENCODING};
use reqwest::{StatusCode, Version};

use super::{ApiClient, auth_headers_with_value, http_status_text, resolve, same_origin};

/// How long one part may take, start to last byte: a read never hangs.
const PART_TIMEOUT: Duration = Duration::from_secs(30);
/// The most one part may ask for: what a read keeps in memory.
pub const MAX_PART: u64 = 8 << 20;
/// A Host that ignores the range sends the file from its start: this much
/// of it is read past (and dropped) at most to reach the part.
const MAX_SKIP: u64 = 64 << 20;

/// A part of a media file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaRange {
    /// Where `bytes` begin in the file (always where it was asked).
    pub start: u64,
    pub bytes: Vec<u8>,
    /// The whole file's length, when the Host said it.
    pub total: Option<u64>,
    /// Content type supplied by the Host, if present.
    pub content_type: Option<String>,
    /// Pin the same representation even when storage is forbidden.
    pub validator: Option<String>,
    /// None requires a fresh request on replay.
    pub fresh_until: Option<Instant>,
    /// Only an immutable, strongly content-addressed range can spill to disk.
    pub disk: bool,
}

impl ApiClient {
    /// Retire this endpoint, including cached and in-flight reads.
    pub fn retire_media(&self) {
        let mut endpoint = self.endpoint.write().expect("endpoint lock");
        endpoint.base = None;
        endpoint.focus = Default::default();
        self.scope.fetch_add(1, Ordering::SeqCst);
        endpoint.auth_header = None;
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.cancel_byte_reads();
        self.bytes_etag.lock().expect("etag lock").clear();
        self.reset_json(true);
    }

    /// Changes on every re-pair, even at the same address. A stream may
    /// only fetch parts for the endpoint it was opened against.
    pub fn media_generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// Identity shared by clones of this client. A cache can compare weak
    /// pointers without keeping the client or its credentials alive.
    pub fn media_owner(&self) -> Weak<dyn Send + Sync> {
        Arc::<AtomicU64>::downgrade(&self.generation)
    }

    /// Bytes `start..start + len` of the Host's media at `path` (fewer at its
    /// end, none past it), `len` at most `MAX_PART`. Only the requested
    /// window is kept, whatever the Host sends. A part advertising a
    /// longer span or beginning elsewhere is refused. A
    /// Host that ignores the range (200) is read past up to the part, within
    /// `MAX_SKIP`.
    pub async fn media_range(&self, path: &str, start: u64, len: u64) -> Result<MediaRange, String> {
        self.media_range_at(self.media_generation(), path, start, len).await
    }

    /// Also fences pending reads and prefetches across an endpoint change.
    pub async fn media_range_at(&self, generation: u64, path: &str, start: u64, len: u64) -> Result<MediaRange, String> {
        self.playback_range(generation, path, start, len, None).await.map_err(MediaReadError::message)
    }

    /// Use the current decoder's strong ETag for later reads. An origin
    /// without range support can still return a matching 200 response.
    pub async fn playback_range(
        &self, generation: u64, path: &str, start: u64, len: u64, expected: Option<&str>,
    ) -> Result<MediaRange, MediaReadError> {
        let len = len.clamp(1, MAX_PART);
        let (base, auth) = self.snapshot();
        if self.media_generation() != generation {
            return Err("Media endpoint changed".into());
        }
        let url = base.as_ref().and_then(|b| resolve(b, path).filter(|url| same_origin(url, b)));
        let Some(url) = url else { return Err("Refusing cross-origin authenticated media".into()) };
        let last = start.saturating_add(len - 1);
        let mut request = self
            .media
            .get(url)
            .headers(auth_headers_with_value(auth.as_ref(), "video/*,audio/*,*/*"))
            .header(RANGE, format!("bytes={start}-{last}"))
            .timeout(PART_TIMEOUT);
        if let Some(tag) = expected.filter(|v| strong_etag(v)) {
            request = request.header(reqwest::header::IF_RANGE, tag);
        }
        let started = Instant::now();
        let response = request.send().await.map_err(|error| {
            let transient = error.is_timeout() || error.is_connect();
            let message = error.without_url().to_string();
            if transient { MediaReadError::Interrupted(message) } else { MediaReadError::Rejected(message) }
        })?;
        let part = read_part(response, start, last, started, expected).await?;
        if self.media_generation() != generation {
            return Err("Media endpoint changed".into());
        }
        Ok(part)
    }
}

/// The bytes `start..=last` of a file out of the answer to a request for them.
pub(crate) async fn read_part(
    mut response: reqwest::Response, start: u64, last: u64, started: Instant, expected: Option<&str>,
) -> Result<MediaRange, MediaReadError> {
    let status = response.status();
    let fields = response.headers().get_all(CONTENT_RANGE);
    let mut ranges = fields.iter();
    let range = ranges.next();
    if ranges.next().is_some() {
        return Err("The Host sent conflicting Content-Range headers".into());
    }
    let text = range.and_then(|v| v.to_str().ok());
    if status == StatusCode::RANGE_NOT_SATISFIABLE {
        let total = text.and_then(unsatisfied_total).filter(|&n| n <= start)
            .ok_or("The Host did not confirm the end of the media")?;
        return Ok(MediaRange { start, bytes: Vec::new(), total: Some(total), content_type: None, validator: None, fresh_until: None, disk: false });
    }
    let (skip, want, total) = if status == StatusCode::PARTIAL_CONTENT {
        let (first, end, total) = text.and_then(span_of).ok_or("The Host's part has no usable Content-Range")?;
        // An aligned part can be short only at a confirmed EOF. Otherwise
        // the next read of the same part would mistake a gap for EOF.
        let expected = total.map_or(last, |t| last.min(t.saturating_sub(1)));
        if first != start || end < first || end != expected || total == Some(0) {
            return Err(MediaReadError::Rejected(format!(
                "The computer sent another part than asked (bytes {first}-{end} for {start}-{last})"
            )));
        }
        let want = end - first + 1;
        if response.content_length().is_some_and(|n| n != want) {
            return Err("The Host's part length disagrees with Content-Range".into());
        }
        (0, want, total)
    } else if status == StatusCode::OK && range.is_none() {
        // The whole file, from its start: read past what comes before the part.
        if start > MAX_SKIP {
            return Err("The Host doesn't send parts of its media".into());
        }
        let len = last - start + 1;
        let total = response.content_length();
        (start, total.map_or(len, |t| len.min(t.saturating_sub(start))), total)
    } else {
        let message = http_status_text(status);
        if matches!(status.as_u16(), 408 | 502 | 503 | 504) { return Err(MediaReadError::Interrupted(message)); }
        return Err(MediaReadError::Rejected(message));
    };
    let validator = identity(response.headers())?;
    let content_type = response.headers().get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok()).map(str::to_owned);
    if expected.is_some() && validator.as_deref() != expected {
        return Err("The computer changed the media representation".into());
    }
    let policy = cache_policy(status, response.headers(), started);
    // A chunked or multiplexed part can deliver the advertised bytes and
    // then fail instead of ending cleanly. Check its terminator too.
    let framed = status == StatusCode::PARTIAL_CONTENT
        && (response.headers().contains_key(TRANSFER_ENCODING)
            || matches!(response.version(), Version::HTTP_2 | Version::HTTP_3));
    let mut bytes = read_body(&mut response, skip, want, framed).await?;
    if bytes.len() as u64 != want {
        if status == StatusCode::PARTIAL_CONTENT || total.is_some() {
            return Err("The Host's part ended early".into());
        }
        // A lengthless whole response may be a tiny file. Release the
        // unused reservation before a replay can retain it in the LRU.
        bytes.shrink_to_fit();
    }
    let (fresh_until, disk) = policy.map_or((None, false), |(until, disk)| (Some(until), disk));
    Ok(MediaRange { start, bytes, total, content_type, validator, fresh_until, disk })
}

/// A failed speculative transfer may be discarded and retried on demand.
/// A rejected range or a changed endpoint must never be retried that way.
#[derive(Debug)]
pub enum MediaReadError {
    Interrupted(String),
    Rejected(String),
}

impl MediaReadError {
    pub fn message(self) -> String {
        match self {
            Self::Interrupted(message) | Self::Rejected(message) => message,
        }
    }
}

impl From<&str> for MediaReadError {
    fn from(message: &str) -> Self { Self::Rejected(message.to_owned()) }
}

fn identity(headers: &reqwest::header::HeaderMap) -> Result<Option<String>, MediaReadError> {
    use reqwest::header::{ETAG, LAST_MODIFIED};
    for name in [ETAG, LAST_MODIFIED] {
        let all = headers.get_all(name.clone());
        let mut fields = all.iter();
        let Some(value) = fields.next() else { continue };
        if fields.next().is_some() {
            return Err("The Host sent conflicting media validators".into());
        }
        let value = value.to_str().map_err(|_| "Invalid media validator")?.trim();
        if name == ETAG {
            let tag = value.strip_prefix("W/").unwrap_or(value);
            if !strong_etag(tag) { return Err("Invalid media ETag".into()); }
        } else if httpdate::parse_http_date(value).is_err() {
            return Err("Invalid media date".into());
        }
        return Ok(Some(value.to_owned()));
    }
    Ok(None)
}

pub(crate) fn strong_etag(tag: &str) -> bool {
    tag.len() >= 2 && tag.starts_with('"') && tag.ends_with('"')
        && tag.as_bytes()[1..tag.len() - 1].iter().all(|c| c.is_ascii_graphic() && *c != b'"')
}

/// Use the age at header receipt, including elapsed request time. The body
/// transfer and time spent in a prefetch queue consume this same lifetime.
fn cache_policy(
    status: StatusCode,
    headers: &reqwest::header::HeaderMap,
    started: Instant,
) -> Option<(Instant, bool)> {
    use reqwest::header::{AGE, CACHE_CONTROL, CONTENT_ENCODING, CONTENT_TYPE, DATE, ETAG, EXPIRES};
    let received = Instant::now();
    let wall = std::time::SystemTime::now();
    let mut immutable = false;
    let mut lifetime = None;
    for field in headers.get_all(CACHE_CONTROL) {
        let value = field.to_str().ok()?;
        for directive in value.split(',').map(str::trim) {
            let (name, arg) = directive.split_once('=').map_or((directive, ""), |(name, arg)| (name.trim(), arg.trim()));
            if name.eq_ignore_ascii_case("no-store") || name.eq_ignore_ascii_case("no-cache") {
                return None;
            }
            if directive.eq_ignore_ascii_case("immutable") { immutable = true; }
            if name.eq_ignore_ascii_case("max-age") && lifetime.replace(Duration::from_secs(decimal(arg)?)).is_some() {
                return None;
            }
        }
    }
    if headers.get_all(AGE).iter().count() > 1 || headers.get_all(DATE).iter().count() > 1 {
        return None;
    }
    let age = match headers.get(AGE) {
        Some(value) => Duration::from_secs(decimal(value.to_str().ok()?)?),
        None => Duration::ZERO,
    };
    let date = match headers.get(DATE) {
        Some(v) => httpdate::parse_http_date(v.to_str().ok()?).ok()?,
        None => wall,
    };
    let lifetime = match lifetime {
        Some(value) => value,
        None if headers.get_all(EXPIRES).iter().count() == 1 => {
            httpdate::parse_http_date(headers.get(EXPIRES)?.to_str().ok()?).ok()?.duration_since(date).ok()?
        }
        None => return None,
    };
    let age = age.checked_add(received.saturating_duration_since(started))?
        .max(wall.duration_since(date).unwrap_or_default());
    if age >= lifetime { return None; }
    let tag = headers.get(ETAG)?.to_str().ok()?;
    if headers.get_all(ETAG).iter().count() != 1 || !strong_etag(tag) {
        return None;
    }
    let until = received.checked_add(lifetime - age)?;
    let kind = headers.get(CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
    let disk = immutable && status == StatusCode::PARTIAL_CONTENT && !headers.contains_key(CONTENT_ENCODING)
        && (kind.starts_with("video/") || kind.starts_with("audio/"))
        && tag.len() == 66 && tag.as_bytes()[1..65].iter().all(u8::is_ascii_hexdigit);
    Some((until, disk))
}

/// Drop the prefix, keep at most `keep` bytes and never drain a whole
/// file to reach EOF. For a framed part reject the first excess byte.
async fn read_body(response: &mut reqwest::Response, skip: u64, keep: u64, framed: bool) -> Result<Vec<u8>, MediaReadError> {
    let mut kept = Vec::with_capacity(keep.min(MAX_PART) as usize);
    let mut seen: u64 = 0;
    while framed || (kept.len() as u64) < keep {
        let Some(chunk) = response.chunk().await.map_err(|error| {
            let message = error.without_url().to_string();
            if (kept.len() as u64) < keep {
                MediaReadError::Interrupted(message)
            } else {
                MediaReadError::Rejected(message)
            }
        })? else { break };
        let from = skip.saturating_sub(seen).min(chunk.len() as u64) as usize;
        seen += chunk.len() as u64;
        let room = (keep - kept.len() as u64) as usize;
        let take = &chunk[from..];
        if framed && take.len() > room {
            return Err("The Host's part exceeded its Content-Range".into());
        }
        kept.extend_from_slice(&take[..take.len().min(room)]);
    }
    Ok(kept)
}

fn byte_spec(range: &str) -> Option<&str> {
    let (unit, spec) = range.trim().split_once(' ')?;
    unit.eq_ignore_ascii_case("bytes").then_some(spec.trim())
}

fn decimal(s: &str) -> Option<u64> {
    let s = s.trim();
    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn unsatisfied_total(range: &str) -> Option<u64> {
    decimal(byte_spec(range)?.strip_prefix("*/")?)
}

/// `bytes 100-199/1234` -> (100, 199, Some(1234)); `/*` -> no total.
fn span_of(range: &str) -> Option<(u64, u64, Option<u64>)> {
    let spec = byte_spec(range)?;
    let (span, total) = spec.split_once('/')?;
    let (first, end) = span.split_once('-')?;
    let total = match total.trim() {
        "*" => None,
        digits => Some(decimal(digits)?),
    };
    Some((decimal(first)?, decimal(end)?, total))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A one-file Host: answers each request with what `answer` says for
    /// its request line and headers, and keeps every request's head.
    async fn host(answer: fn(&str, u16) -> String) -> (u16, Arc<Mutex<Vec<String>>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        let kept = seen.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let kept = kept.clone();
                tokio::spawn(async move {
                    let mut head = Vec::new();
                    let mut byte = [0u8; 1];
                    while !head.ends_with(b"\r\n\r\n") && socket.read(&mut byte).await.is_ok_and(|n| n == 1) {
                        head.push(byte[0]);
                    }
                    let head = String::from_utf8_lossy(&head).to_string();
                    kept.lock().unwrap().push(head.clone());
                    let _ = socket.write_all(answer(&head, port).as_bytes()).await;
                });
            }
        });
        (port, seen)
    }

    fn client(port: u16) -> ApiClient {
        let api = ApiClient::new(tokio::runtime::Handle::current(), |_| {});
        api.set_endpoint(url::Url::parse(&format!("http://127.0.0.1:{port}")).unwrap(), "secret-token");
        api
    }

    #[tokio::test]
    async fn conditional_reads_reject_replacements_even_when_storage_is_forbidden() {
        let (port, received) = host(|headers, _| {
            let changed = headers.starts_with("GET /changed ");
            let tag = if changed { "new" } else { "first" };
            format!("HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 4-7/20\r\nContent-Length: 4\r\nCache-Control: no-store\r\nETag: \"{tag}\"\r\nConnection: close\r\n\r\n4567")
        }).await;
        let api = client(port);
        let generation = api.media_generation();
        let bytes = api.playback_range(generation, "/same", 4, 4, Some("\"first\"")).await.unwrap();
        assert_eq!(bytes.validator.as_deref(), Some("\"first\""));
        assert_eq!(bytes.bytes, b"4567");
        assert!(!bytes.disk && bytes.fresh_until.is_none());
        assert!(matches!(
            api.playback_range(generation, "/changed", 4, 4, Some("\"first\"")).await,
            Err(MediaReadError::Rejected(_))
        ));
        let received = received.lock().unwrap();
        assert_eq!(received.len(), 2);
        assert!(received.iter().all(|raw| raw.to_lowercase().contains("if-range: \"first\"")));
    }

    #[tokio::test]
    async fn retry_only_covers_transient_prefetch_failures() {
        let (port, _) = host(|headers, _| {
            let code = if headers.starts_with("GET /later ") { 503 } else { 403 };
            format!("HTTP/1.1 {code} Failed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
        }).await;
        let api = client(port);
        let generation = api.media_generation();
        assert!(matches!(
            api.playback_range(generation, "/later", 0, 8, None).await,
            Err(MediaReadError::Interrupted(_))
        ));
        assert!(matches!(
            api.playback_range(generation, "/forbidden", 0, 8, None).await,
            Err(MediaReadError::Rejected(_))
        ));
    }

    const FILE: &[u8] = b"0123456789abcdefghij";

    /// The Host's own answers (server-rs media.rs): 206 with Content-Range,
    /// 416 `bytes */total` past the end.
    fn ranged(head: &str, _port: u16) -> String {
        let range = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("range: bytes=").map(str::to_owned)).unwrap_or_default();
        let (first, last) = range.split_once('-').map(|(a, b)| (a.parse::<usize>().unwrap(), b.trim().parse::<usize>().unwrap())).unwrap();
        if first >= FILE.len() {
            return format!("HTTP/1.1 416 Range Not Satisfiable\r\ncontent-range: bytes */{}\r\ncontent-length: 0\r\n\r\n", FILE.len());
        }
        let last = last.min(FILE.len() - 1);
        let body = String::from_utf8_lossy(&FILE[first..=last]).to_string();
        format!("HTTP/1.1 206 Partial Content\r\ncontent-range: bytes {first}-{last}/{}\r\ncontent-length: {}\r\n\r\n{body}", FILE.len(), body.len())
    }

    #[tokio::test]
    async fn parts_and_the_end() {
        let (port, seen) = host(ranged).await;
        let api = client(port);
        let part = api.media_range("/media/a", 5, 4).await.expect("part");
        assert_eq!((part.start, part.bytes.as_slice(), part.total), (5, &b"5678"[..], Some(20)));
        let tail = api.media_range("/media/a", 18, 1 << 20).await.expect("tail");
        assert_eq!((tail.start, tail.bytes.as_slice(), tail.total), (18, &b"ij"[..], Some(20)));
        let past = api.media_range("/media/a", 20, 10).await.expect("past the end");
        assert!(past.bytes.is_empty() && past.total == Some(20));
        let heads = seen.lock().unwrap().clone();
        assert!(heads[0].to_ascii_lowercase().contains("range: bytes=5-8"), "{heads:?}");
        assert!(heads.iter().all(|h| h.contains("Bearer secret-token")), "every part carries the token");
    }

    fn elsewhere(head: &str, port: u16) -> String {
        if head.starts_with("GET /media/moved ") {
            // Another origin: the same machine by another name.
            format!("HTTP/1.1 302 Found\r\nlocation: http://localhost:{port}/media/stolen\r\ncontent-length: 0\r\n\r\n")
        } else if head.starts_with("GET /media/here ") {
            "HTTP/1.1 302 Found\r\nlocation: /media/a\r\ncontent-length: 0\r\n\r\n".into()
        } else {
            ranged(head, port)
        }
    }

    #[tokio::test]
    async fn redirects_keep_the_token_home() {
        let (port, seen) = host(elsewhere).await;
        let api = client(port);
        assert!(api.media_range("/media/moved", 0, 4).await.is_err(), "a redirect to another origin is refused");
        let heads = seen.lock().unwrap().clone();
        assert!(!heads.iter().any(|h| h.starts_with("GET /media/stolen")), "nothing is asked of the other origin: {heads:?}");
        let part = api.media_range("/media/here", 0, 4).await.expect("same-origin redirect");
        assert_eq!(part.bytes, b"0123");
        assert!(api.media_range("http://localhost:1/media/a", 0, 4).await.is_err(), "another origin's URL is refused outright");
    }

    #[test]
    fn content_range_is_read() {
        assert_eq!(unsatisfied_total("bytes 0-99/1234"), None);
        assert_eq!(unsatisfied_total("bytes */1234"), Some(1234));
        assert_eq!(unsatisfied_total("bytes 0-99/*"), None);
        assert_eq!(unsatisfied_total("garbage/1234"), None);
        assert_eq!(span_of("bytes+100-199/1234"), None);
        assert_eq!(span_of("bytes +100-199/1234"), None);
        assert_eq!(span_of("bytes 100-199/1234"), Some((100, 199, Some(1234))));
        assert_eq!(span_of("bytes 100-199/*"), Some((100, 199, None)));
        assert_eq!(span_of("bytes */1234"), None);
    }

    /// A Host that answers a 4-byte ask with a part far longer than asked.
    fn overlong(_head: &str, _port: u16) -> String {
        let body = "x".repeat(1 << 20);
        format!("HTTP/1.1 206 Partial Content\r\ncontent-range: bytes 0-{}/{}\r\ncontent-length: {}\r\n\r\n{body}", body.len() - 1, body.len(), body.len())
    }

    /// One that says it sends the asked part, then sends far more.
    fn lying(_head: &str, _port: u16) -> String {
        format!("HTTP/1.1 206 Partial Content\r\ncontent-range: bytes 0-3/100\r\n\r\n{}", "y".repeat(1 << 20))
    }

    /// An old Host: ignores Range and sends a large whole file, no length.
    fn whole(_head: &str, _port: u16) -> String {
        let mut body = String::from("0123456789");
        body.push_str(&"z".repeat(4 << 20));
        format!("HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n{body}")
    }

    #[tokio::test]
    async fn a_host_cannot_make_it_read_more() {
        let (port, _) = host(overlong).await;
        let error = client(port).media_range("/media/a", 0, 4).await.expect_err("a longer part is refused");
        assert!(error.contains("another part"), "{error}");
        let (port, _) = host(lying).await;
        let part = client(port).media_range("/media/a", 0, 4).await.expect("the asked part");
        assert_eq!(part.bytes, b"yyyy", "only what was asked is kept");
        let (port, _) = host(whole).await;
        let part = client(port).media_range("/media/a", 3, 4).await.expect("an old Host's whole file");
        assert_eq!((part.start, part.bytes.as_slice(), part.total), (3, &b"3456"[..], None), "read past to the part, kept only it");
        let error = client(port).media_range("/media/a", MAX_SKIP + 1, 4).await.expect_err("too far into a whole file");
        assert!(error.contains("parts"), "{error}");
    }

    #[tokio::test]
    async fn a_part_is_never_larger_than_the_limit() {
        let (port, seen) = host(ranged).await;
        let _ = client(port).media_range("/media/a", 0, u64::MAX).await.expect("part");
        let head = seen.lock().unwrap()[0].to_ascii_lowercase();
        assert!(head.contains(&format!("range: bytes=0-{}", MAX_PART - 1)), "{head}");
    }

    #[tokio::test]
    async fn an_incomplete_part_cannot_claim_the_end_of_a_file() {
        let (port, _) = host(|head, _| {
            let reply = match head.split_whitespace().nth(1).unwrap() {
                "/short" => "206 Partial Content\r\ncontent-range: bytes 0-1/10\r\ncontent-length: 2\r\n\r\n01",
                "/unconfirmed" => "206 Partial Content\r\ncontent-range: bytes 0-1/*\r\ncontent-length: 2\r\n\r\n01",
                "/truncated" => "206 Partial Content\r\ncontent-range: bytes 0-3/8\r\ncontent-length: 4\r\n\r\n01",
                "/length" => "206 Partial Content\r\ncontent-range: bytes 0-3/8\r\ncontent-length: 5\r\n\r\n01234",
                "/early" => "416 Range Not Satisfiable\r\ncontent-range: bytes */8\r\ncontent-length: 0\r\n\r\n",
                "/missing" => "416 Range Not Satisfiable\r\ncontent-length: 0\r\n\r\n",
                "/empty" => "204 No Content\r\n\r\n",
                _ => unreachable!(),
            };
            format!("HTTP/1.1 {reply}")
        }).await;
        let api = client(port);
        for path in ["/short", "/unconfirmed", "/truncated", "/length", "/early", "/missing", "/empty"] {
            assert!(api.media_range(path, 0, 4).await.is_err(), "{path}");
        }
    }

    #[tokio::test]
    async fn queued_parts_cannot_use_a_different_pairing() {
        let (port, log) = host(ranged).await;
        let api = client(port);
        let old = api.media_generation();
        let owner = api.media_owner();
        assert!(owner.ptr_eq(&api.clone().media_owner()));
        assert!(!owner.ptr_eq(&client(port).media_owner()));
        api.set_endpoint(url::Url::parse(&format!("http://127.0.0.1:{port}")).unwrap(), "paired-again");
        assert!(api.media_range_at(old, "/media/a", 0, 4).await.is_err());
        assert!(log.lock().unwrap().is_empty());
        assert_eq!(api.media_range("/media/a", 0, 4).await.unwrap().bytes, b"0123");
        drop(api);
        assert!(owner.upgrade().is_none());
    }

    #[tokio::test]
    async fn chunked_parts_must_finish_cleanly() {
        let (port, _) = host(|head, _| {
            let end = match head.split_whitespace().nth(1).unwrap() {
                "/ok" => "0\r\n\r\n",
                "/extra" => "1\r\nX\r\n0\r\n\r\n",
                "/broken" => "",
                _ => unreachable!(),
            };
            format!("HTTP/1.1 206 Partial Content\r\ncontent-range: bytes 0-3/4\r\ntransfer-encoding: chunked\r\n\r\n4\r\n0123\r\n{end}")
        }).await;
        let api = client(port);
        assert_eq!(api.media_range("/ok", 0, 4).await.unwrap().bytes, b"0123");
        assert!(api.media_range("/broken", 0, 4).await.is_err());
        assert!(api.media_range("/extra", 0, 4).await.is_err());
    }
}

#[cfg(test)]
mod retention {
    use super::*;
    use reqwest::header::{AGE, CACHE_CONTROL, CONTENT_TYPE, ETAG, HeaderMap, HeaderValue};

    #[test]
    fn ordinary_ranges_and_200s_expire_even_without_immutable() {
        let mut fields = HeaderMap::new();
        let now = Instant::now();
        fields.insert(ETAG, HeaderValue::from_static("\"opaque\""));
        assert!(cache_policy(StatusCode::OK, &fields, now).is_none());
        fields.insert(CACHE_CONTROL, HeaderValue::from_static("private, max-age=2"));
        for status in [StatusCode::OK, StatusCode::PARTIAL_CONTENT] {
            let (until, disk) = cache_policy(status, &fields, now).unwrap();
            assert!(until <= now + Duration::from_secs(2) && !disk);
            assert!(cache_policy(status, &fields, now - Duration::from_secs(3)).is_none());
        }
        fields.insert(reqwest::header::DATE, HeaderValue::from_static("Sun, 06 Nov 1994 08:49:37 GMT"));
        assert!(cache_policy(StatusCode::OK, &fields, now).is_none());
        fields.remove(reqwest::header::DATE);
        fields.append(ETAG, HeaderValue::from_static("\"other\""));
        assert!(identity(&fields).is_err());
    }

    #[test]
    fn only_fresh_immutable_audio_or_video_ranges_are_disk_candidates() {
        let cache_policy = |status, headers: &HeaderMap| {
            let policy = super::cache_policy(status, headers, Instant::now());
            (policy.is_some(), policy.filter(|p| p.1))
        };
        let mut h = HeaderMap::new();
        let status = StatusCode::PARTIAL_CONTENT;
        h.insert(CONTENT_TYPE, HeaderValue::from_static("video/mp4"));
        h.insert(ETAG, HeaderValue::from_str(&format!("\"{}\"", "af".repeat(32))).unwrap());
        h.insert(CACHE_CONTROL, HeaderValue::from_static("private, max-age=31536000, immutable"));
        assert!(cache_policy(status, &h).1.is_some());
        assert!(cache_policy(StatusCode::OK, &h).1.is_none());
        for denied in ["no-store", "no-cache", "NO-CACHE=\"fields\"", "max-age=0"] {
            let mut disallowed = h.clone();
            disallowed.append(CACHE_CONTROL, HeaderValue::from_static(denied));
            assert_eq!(cache_policy(status, &disallowed), (false, None));
        }
        h.insert(AGE, HeaderValue::from_static("31536000"));
        assert_eq!(cache_policy(status, &h), (false, None));
        h.remove(AGE);
        h.insert(CONTENT_TYPE, HeaderValue::from_static("application/pdf"));
        assert!(cache_policy(status, &h).1.is_none());
        h.insert(CONTENT_TYPE, HeaderValue::from_static("audio/mp4"));
        h.insert(ETAG, HeaderValue::from_static("W/\"clip\""));
        assert!(cache_policy(status, &h).1.is_none());
    }
}
