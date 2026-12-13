//! Order the completions explicitly. The retired request has no sink
//! acknowledgement, so join its execution before releasing the active 304.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use clarp_core::json::Object;
use reqwest::header::HeaderValue;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::time::timeout;
use url::Url;

use super::{ApiClient, ApiReply, JsonMode, ReplyScope};

const PATH: &str = "/artifacts?session=x";
const FIRST: &str = "\"first\"";
const SECOND: &str = "W/\"second\"";
const LIMIT: Duration = Duration::from_secs(5);

struct Reads {
    server: TcpListener,
    base: Url,
    client: ApiClient,
    replies: UnboundedReceiver<(ReplyScope, ApiReply)>,
    tag_only: bool,
}

impl Reads {
    async fn new(tag_only: bool) -> Self {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = Url::parse(&format!("http://{}", server.local_addr().unwrap())).unwrap();
        let (tx, replies) = unbounded_channel();
        let client = ApiClient::new_scoped(Handle::current(), move |scope, reply| {
            tx.send((scope, reply)).unwrap();
        });
        client.set_endpoint(base.clone(), "alpha");
        Self { server, base, client, replies, tag_only }
    }

    fn get(&self, tag: &str, wait: Duration) {
        if self.tag_only {
            self.client.get_if_modified_with_timeout(tag, PATH, wait);
        } else {
            self.client.get_with_timeout(tag, PATH, wait);
        }
    }

    fn validator(&self) -> Option<HeaderValue> {
        let url = self.client.resolve(PATH).unwrap();
        if self.tag_only {
            self.client.conditional_etags.lock().unwrap().etag(url.as_str())
        } else {
            self.client.json_etag.lock().unwrap().etag(url.as_str())
        }
    }

    fn retiring_get(&self) -> tokio::task::JoinHandle<ApiReply> {
        let client = self.client.clone();
        let generation = client.media_generation();
        let (_, auth) = client.snapshot();
        let url = client.resolve(PATH).unwrap();
        let tag_only = self.tag_only;
        let mode = if tag_only { JsonMode::TagOnly } else { JsonMode::Normal };
        let read = client.begin_json_read(url.as_str(), tag_only);
        tokio::spawn(async move {
            let reply = client.execute_get_json("old", url, auth, generation, read, Some(LIMIT), mode).await;
            client.deliver(generation, reply.clone());
            reply
        })
    }

    async fn accept(&self, token: &str, validator: Option<&str>) -> TcpStream {
        let (mut socket, _) = self.server.accept().await.unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            request.push(socket.read_u8().await.unwrap());
        }
        let request = std::str::from_utf8(&request).unwrap();
        let header = |name: &str| request.lines().find_map(|line| {
            let (field, value) = line.split_once(':')?;
            field.eq_ignore_ascii_case(name).then(|| value.trim())
        });
        assert!(request.starts_with(&format!("GET {PATH} ")));
        assert_eq!(header("authorization").unwrap(), format!("Bearer {token}"));
        assert_eq!(header("if-none-match"), validator);
        socket
    }

    async fn next(&mut self) -> ApiReply {
        let (scope, reply) = self.replies.recv().await.unwrap();
        assert!(scope == self.client.reply_scope());
        reply
    }

    async fn body(&mut self, expected: &str, source: &str) -> Arc<Object> {
        let ApiReply::Json { tag, object } = self.next().await else { panic!("expected JSON for {expected}") };
        assert_eq!(tag, expected);
        assert_eq!(object["source"], source);
        object
    }

    async fn seed(&mut self, token: &str, etag: &str) -> Arc<Object> {
        self.get("seed", LIMIT);
        full(self.accept(token, None).await, Some(etag), token).await;
        self.body("seed", token).await
    }

    async fn replay(&mut self, expected: &str, active: &Arc<Object>) {
        match self.next().await {
            ApiReply::NotModified { tag } if self.tag_only => assert_eq!(tag, expected),
            ApiReply::Json { tag, object } if !self.tag_only => {
                assert_eq!(tag, expected);
                assert!(Arc::ptr_eq(&object, active), "replay must share the validated JSON");
            }
            other => panic!("unexpected replay {other:?}"),
        }
    }
}

async fn full(mut socket: TcpStream, etag: Option<&str>, source: &str) {
    let body = format!(r#"{{"source":"{source}"}}"#);
    let field = etag.map(|v| format!("ETag: {v}\r\n")).unwrap_or_default();
    let response = format!(
        "HTTP/1.1 200 OK\r\n{field}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    socket.write_all(response.as_bytes()).await.unwrap();
}

async fn unchanged(mut socket: TcpStream, etag: Option<&str>) {
    let field = etag.map(|v| format!("ETag: {v}\r\n")).unwrap_or_default();
    let response = format!("HTTP/1.1 304 Not Modified\r\n{field}Connection: close\r\n\r\n");
    socket.write_all(response.as_bytes()).await.unwrap();
}

#[tokio::test]
async fn retiring_in_the_first_callback_stops_fanout_without_keeping_the_client_alive() {
    let (tx, mut replies) = unbounded_channel();
    let retire = Arc::new(Mutex::new(None::<ApiClient>));
    let on_reply = retire.clone();
    let client = ApiClient::new_scoped(Handle::current(), move |scope, reply| {
        tx.send((scope, reply)).unwrap();
        if let Some(client) = on_reply.lock().unwrap().take() {
            client.retire_media();
        }
    });
    client.set_endpoint(Url::parse("https://alpha.invalid").unwrap(), "alpha");
    let owner = client.media_owner();
    let original = client.reply_scope();
    *retire.lock().unwrap() = Some(client.clone());
    client.deliver_all(
        client.media_generation(), vec!["one".into(), "two".into()],
        ApiReply::Json { tag: String::new(), object: Arc::default() },
    );
    let (scope, reply) = replies.try_recv().unwrap();
    assert_eq!(scope, original);
    assert_ne!(scope, client.reply_scope());
    assert!(matches!(reply, ApiReply::Json { tag, .. } if tag == "one"));
    assert!(replies.try_recv().is_err());
    drop(client);
    assert_eq!(owner.strong_count(), 0);
}

#[tokio::test]
async fn retired_200_cannot_poison_a_current_304_or_its_next_replay() {
    for tag_only in [false, true] {
        timeout(LIMIT, async {
            let mut reads = Reads::new(tag_only).await;
            let old = reads.retiring_get();
            let delayed = reads.accept("alpha", None).await;
            reads.client.set_endpoint(reads.base.clone(), "beta");
            let active = reads.seed("beta", SECOND).await;
            reads.get("current", LIMIT);
            let current = reads.accept("beta", Some(SECOND)).await;
            reads.get("joined", LIMIT);
            full(delayed, Some(FIRST), "alpha").await;
            assert!(matches!(old.await.unwrap(), ApiReply::Json { .. }));
            assert!(reads.replies.try_recv().is_err());
            assert_eq!(reads.validator(), Some(HeaderValue::from_static(SECOND)));
            unchanged(current, Some(SECOND)).await;
            reads.replay("current", &active).await;
            reads.replay("joined", &active).await;
            reads.get("later", LIMIT);
            unchanged(reads.accept("beta", Some(SECOND)).await, None).await;
            reads.replay("later", &active).await;
        }).await.unwrap();
    }
}

#[tokio::test]
async fn reconnect_keeps_a_warm_validator_but_retires_an_outstanding_refresh() {
    for tag_only in [false, true] {
        timeout(LIMIT, async {
            let mut reads = Reads::new(tag_only).await;
            let active = reads.seed("alpha", FIRST).await;
            let old = reads.retiring_get();
            let delayed = reads.accept("alpha", Some(FIRST)).await;
            reads.client.set_endpoint(reads.base.clone(), "alpha");
            // The old request is newer than the warm entry. Only the
            // generation check prevents it from taking the entry's place.
            full(delayed, Some(SECOND), "retired").await;
            assert!(matches!(old.await.unwrap(), ApiReply::Json { .. }));
            assert!(reads.replies.try_recv().is_err());
            reads.get("later", LIMIT);
            unchanged(reads.accept("alpha", Some(FIRST)).await, Some(FIRST)).await;
            reads.replay("later", &active).await;
        }).await.unwrap();
    }
}

#[tokio::test]
async fn retired_304_cannot_hit_or_retry_even_when_the_new_validator_is_identical() {
    for tag_only in [false, true] {
        timeout(LIMIT, async {
            let mut reads = Reads::new(tag_only).await;
            reads.seed("alpha", FIRST).await;
            let old = reads.retiring_get();
            let delayed = reads.accept("alpha", Some(FIRST)).await;
            reads.client.retire_media();
            assert!(reads.client.json_etag.lock().unwrap().entries.is_empty());
            assert!(reads.client.conditional_etags.lock().unwrap().entries.is_empty());
            reads.client.set_endpoint(reads.base.clone(), "beta");
            let active = reads.seed("beta", FIRST).await;
            unchanged(delayed, Some(FIRST)).await;
            assert!(matches!(old.await.unwrap(), ApiReply::Failed { status: 304, .. }));
            assert!(reads.replies.try_recv().is_err());
            reads.get("later", LIMIT);
            unchanged(reads.accept("beta", Some(FIRST)).await, Some(FIRST)).await;
            reads.replay("later", &active).await;
        }).await.unwrap();
    }
}

#[tokio::test]
async fn late_same_path_304_after_a_validator_refresh_retries_unconditionally_once() {
    for tag_only in [false, true] {
        timeout(LIMIT, async {
            let mut reads = Reads::new(tag_only).await;
            reads.seed("alpha", FIRST).await;
            reads.get("slow", LIMIT);
            let delayed = reads.accept("alpha", Some(FIRST)).await;
            // Different timeouts keep these same-path requests independent.
            reads.get("refresh", LIMIT + Duration::from_secs(1));
            full(reads.accept("alpha", Some(FIRST)).await, Some(SECOND), "new").await;
            reads.body("refresh", "new").await;
            unchanged(delayed, Some(FIRST)).await;
            let retry = reads.accept("alpha", None).await;
            assert_eq!(reads.validator(), Some(HeaderValue::from_static(SECOND)));
            assert!(reads.replies.try_recv().is_err());
            full(retry, Some(SECOND), "new").await;
            let active = reads.body("slow", "new").await;
            reads.get("later", LIMIT);
            unchanged(reads.accept("alpha", Some(SECOND)).await, Some(SECOND)).await;
            reads.replay("later", &active).await;
        }).await.unwrap();
    }
}

#[tokio::test]
async fn slower_same_path_200_cannot_replace_or_evict_the_newer_body() {
    for tag_only in [false, true] {
        timeout(LIMIT, async {
            let mut reads = Reads::new(tag_only).await;
            reads.get("slow", LIMIT + Duration::from_secs(1));
            let delayed = reads.accept("alpha", None).await;
            reads.get("untagged", LIMIT + Duration::from_secs(2));
            let untagged = reads.accept("alpha", None).await;
            let active = reads.seed("alpha", SECOND).await;
            full(delayed, Some(FIRST), "old").await;
            reads.body("slow", "old").await;
            assert_eq!(reads.validator(), Some(HeaderValue::from_static(SECOND)));
            full(untagged, None, "old").await;
            reads.body("untagged", "old").await;
            reads.get("later", LIMIT);
            unchanged(reads.accept("alpha", Some(SECOND)).await, None).await;
            reads.replay("later", &active).await;

            // A *current* 200 without an ETag really does retire the entry.
            reads.get("clear", LIMIT);
            full(reads.accept("alpha", Some(SECOND)).await, None, "latest").await;
            reads.body("clear", "latest").await;
            assert!(reads.validator().is_none());
        }).await.unwrap();
    }
}

#[tokio::test]
async fn contradictory_and_unsolicited_304s_never_relabel_the_active_entry() {
    for tag_only in [false, true] {
        timeout(LIMIT, async {
            let mut reads = Reads::new(tag_only).await;
            let active = reads.seed("alpha", FIRST).await;
            reads.get("wrong", LIMIT);
            unchanged(reads.accept("alpha", Some(FIRST)).await, Some(SECOND)).await;
            // Even an exact response ETag cannot validate an unconditional request.
            unchanged(reads.accept("alpha", None).await, Some(FIRST)).await;
            assert!(matches!(reads.next().await, ApiReply::Failed { tag, status: 304, .. } if tag == "wrong"));
            reads.get("later", LIMIT);
            unchanged(reads.accept("alpha", Some(FIRST)).await, None).await;
            reads.replay("later", &active).await;
        }).await.unwrap();
    }
}
