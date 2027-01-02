//! The two ways to a phone, each against a service that writes down what it is given and answers
//! what a test wants it to.
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use org_core::push::{configured, Address, Kind, Notification, Outcome, Push};
use ring::rand::SystemRandom;
use ring::signature::{
    EcdsaKeyPair, KeyPair, UnparsedPublicKey, ECDSA_P256_SHA256_FIXED,
    ECDSA_P256_SHA256_FIXED_SIGNING,
};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::convert::Infallible;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;
use tokio::sync::Notify;

const GRANT: &str = "pg1.synthetic.grant";
const PHONE: &str = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

/// A request as it came in.
struct Given {
    connection: usize,
    path: String,
    headers: http::HeaderMap,
    body: Value,
}

/// What it answers next: a status, a `Retry-After` and a body.
type Answer = (u16, &'static str, Value);

/// A service on a port of its own. It takes HTTP/1 as the relay does, or HTTP/2 as Apple does.
#[derive(Default)]
struct Service {
    given: Mutex<Vec<Given>>,
    answers: Mutex<VecDeque<Answer>>,
    hang_up: Notify,
}

impl Service {
    async fn start(http2: bool) -> (Arc<Self>, String) {
        let service = Arc::new(Self::default());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let own = service.clone();
        tokio::spawn(async move {
            let mut connection = 0;
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                connection += 1;
                let own = own.clone();
                tokio::spawn(async move {
                    let taken = own.clone();
                    let answer = service_fn(move |request| {
                        let taken = taken.clone();
                        async move { Ok::<_, Infallible>(taken.take(connection, request).await) }
                    });
                    let stream = TokioIo::new(stream);
                    if http2 {
                        let server = hyper::server::conn::http2::Builder::new(TokioExecutor::new());
                        tokio::select! {
                            _ = server.serve_connection(stream, answer) => {}
                            () = own.hang_up.notified() => {}
                        }
                    } else {
                        let server = hyper::server::conn::http1::Builder::new();
                        let _ = server.serve_connection(stream, answer).await;
                    }
                });
            }
        });
        (service, url)
    }

    async fn take(
        &self,
        connection: usize,
        request: http::Request<Incoming>,
    ) -> http::Response<Full<Bytes>> {
        let (head, body) = request.into_parts();
        let body = body.collect().await.unwrap().to_bytes();
        self.given.lock().unwrap().push(Given {
            connection,
            path: head.uri.path().to_string(),
            headers: head.headers,
            body: serde_json::from_slice(&body).unwrap(),
        });
        let next = self.answers.lock().unwrap().pop_front();
        let (status, wait, body) = next.unwrap_or((200, "", json!({"results":[{"status":200}]})));
        let mut answer = http::Response::builder()
            .status(status)
            .header("location", "http://127.0.0.1:9/elsewhere");
        if !wait.is_empty() {
            answer = answer.header("retry-after", wait);
        }
        answer
            .body(Full::new(Bytes::from(body.to_string())))
            .unwrap()
    }

    fn answers(&self, status: u16, wait: &'static str, body: Value) {
        self.answers.lock().unwrap().push_back((status, wait, body));
    }
}

fn way(settings: &Value) -> Arc<dyn Push> {
    configured(Some(settings.to_string())).unwrap().unwrap()
}

fn message() -> Notification {
    Notification::alert(
        "org-message:room_example".to_string(),
        json!({"aps":{"alert":{"body":"New message from alice"}},"kind":"org-message"}),
    )
}

fn call() -> Notification {
    Notification::call(
        "org-call:call_example".to_string(),
        1_767_225_645,
        json!({"kind":"org-call","call_id":"call_example"}),
    )
}

/// What an Android phone is given.
fn news() -> Notification {
    Notification {
        push_type: Kind::Data,
        payload: json!({"kind":"org-message","seq":42}),
        ..message()
    }
}

fn to(address: &str) -> Address<'_> {
    Address {
        address,
        sandbox: false,
    }
}

const SOON: Outcome = Outcome::Later(Duration::ZERO);

fn refused(reason: &str) -> Outcome {
    Outcome::Refused(reason.to_string())
}

#[tokio::test]
async fn the_relay_is_given_the_push_and_the_leave_of_the_phone() {
    let (relay, url) = Service::start(false).await;
    // The relay is what is meant where nothing else is said.
    let way = way(&json!({ "url": url }));
    assert!(!way.by_token());
    assert_eq!(way.send(to(GRANT), &message()).await, Outcome::Sent);
    assert_eq!(way.send(to(GRANT), &call()).await, Outcome::Sent);
    assert_eq!(way.send(to(GRANT), &news()).await, Outcome::Sent);
    let given = relay.given.lock().unwrap();
    for push in given.iter() {
        assert_eq!(push.path, "/v1/push/send");
        assert_eq!(push.headers["authorization"], format!("Bearer {GRANT}"));
    }
    let bodies: Vec<_> = given.iter().map(|push| &push.body).collect();
    let expected = [
        json!({"notifications":[{"pushType":"alert","priority":"10",
            "collapseId":"org-message:room_example",
            "payload":{"aps":{"alert":{"body":"New message from alice"}},"kind":"org-message"}}]}),
        json!({"notifications":[{"pushType":"voip","priority":"10",
            "collapseId":"org-call:call_example","expiration":1_767_225_645,
            "payload":{"kind":"org-call","call_id":"call_example"}}]}),
        json!({"notifications":[{"pushType":"data","priority":"10",
            "collapseId":"org-message:room_example",
            "payload":{"kind":"org-message","seq":42}}]}),
    ];
    assert_eq!(bodies, expected.iter().collect::<Vec<_>>());
}

#[tokio::test]
async fn what_the_relay_answers_says_whether_to_send_it_again() {
    let (relay, url) = Service::start(false).await;
    let way = way(&json!({ "url": url }));
    let result = |status: u16, reason: &str| json!({"results":[{"status":status,"reason":reason}]});
    let code = |code: &str| json!({"error":{"code":code}});
    let quarter = Outcome::Later(Duration::from_secs(900));
    for (status, wait, body, expected) in [
        // The phone took its leave back.
        (401, "", code("invalid_grant"), Outcome::Gone),
        // Its token is dead, and its leave stays good for the next one.
        (
            200,
            "",
            result(410, "Unregistered"),
            refused("Unregistered"),
        ),
        (
            409,
            "",
            code("device_token_missing"),
            refused("device_token_missing"),
        ),
        // Nothing was sent.
        (200, "", result(503, "RelayNotSent"), SOON),
        (503, "", code("push_authorization_unavailable"), SOON),
        (
            429,
            "7",
            code("rate_limited"),
            Outcome::Later(Duration::from_secs(7)),
        ),
        (
            200,
            "",
            json!({"results":[{"status":429,"reason":"TooManyRequests","retryAfter":30}]}),
            Outcome::Later(Duration::from_secs(30)),
        ),
        (200, "", result(500, "InternalServerError"), quarter),
        // It may have been sent.
        (
            200,
            "",
            result(503, "RelayDeliveryFailed"),
            refused("RelayDeliveryFailed"),
        ),
        (200, "", json!({}), refused("0")),
        (502, "", json!("a page of a gateway"), refused("502")),
        // Nobody sends the leave on to another address.
        (307, "", json!({}), refused("307")),
        // What is not a word does not get into the log.
        (
            400,
            "",
            code("bad\u{1b}[31m payload, said alice"),
            refused("bad31mpayloadsaidalice"),
        ),
    ] {
        relay.answers(status, wait, body.clone());
        let outcome = way.send(to(GRANT), &message()).await;
        assert_eq!(outcome, expected, "{status} {body}");
    }
    let given = relay.given.lock().unwrap().len();
    assert_eq!(given, 13);
}

/// For calls a phone gives a leave of its own, with the token that it is for. Neither outlives the
/// other, and whoever gets no ring has to be told in another way at once. An Android phone with
/// another token registers again.
#[tokio::test]
async fn a_leave_for_calls_or_of_an_android_phone_is_given_up_once_it_is_dead() {
    let (relay, url) = Service::start(false).await;
    let way = way(&json!({ "url": url }));
    let result = |status: u16, reason: &str| json!({"results":[{"status":status,"reason":reason}]});
    let code = |code: &str| json!({"error":{"code":code}});
    for (status, body, expected) in [
        (401, code("invalid_grant"), Outcome::Gone),
        (403, code("grant_kind_mismatch"), Outcome::Gone),
        (409, code("device_token_missing"), Outcome::Gone),
        (200, result(410, "Unregistered"), Outcome::Gone),
        (200, result(400, "BadDeviceToken"), Outcome::Gone),
        (200, result(400, "DeviceTokenNotForTopic"), Outcome::Gone),
        // Of these the next call may still ring.
        (
            200,
            result(400, "BadExpirationDate"),
            refused("BadExpirationDate"),
        ),
        (503, code("voip_unavailable"), SOON),
        (200, result(503, "RelayNotSent"), SOON),
        (
            200,
            result(503, "RelayDeliveryFailed"),
            refused("RelayDeliveryFailed"),
        ),
        (200, result(200, ""), Outcome::Sent),
    ] {
        for push in [call(), news()] {
            relay.answers(status, "", body.clone());
            let outcome = way.send(to(GRANT), &push).await;
            assert_eq!(outcome, expected, "{status} {body}");
        }
    }
}

/// An Android app goes by what it then reads, so to tell it twice does no harm. A person would be
/// shown the same words twice.
#[tokio::test]
async fn what_may_have_been_told_is_told_again_on_android_alone() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    // It hangs up as soon as it has heard something.
    tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _ = stream.read(&mut [0]).await;
        }
    });
    let way = way(&json!({ "url": url }));
    for (push, expected) in [
        (message(), refused("no_answer")),
        (call(), refused("no_answer")),
        (news(), SOON),
    ] {
        assert_eq!(way.send(to(GRANT), &push).await, expected);
    }
}

#[tokio::test]
async fn a_service_that_is_not_there_is_asked_again_later() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let key = Key::new();
    for settings in [json!({ "url": url }), key.settings(&url)] {
        assert_eq!(way(&settings).send(to(PHONE), &message()).await, SOON);
    }
}

/// A key as Apple gives it out, in a file.
struct Key {
    path: PathBuf,
    public: Vec<u8>,
}

impl Key {
    fn new() -> Self {
        let random = SystemRandom::new();
        let made = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &random).unwrap();
        let pair =
            EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, made.as_ref(), &random);
        let lines = STANDARD.encode(made.as_ref());
        let lines = lines.as_bytes().chunks(64).map(String::from_utf8_lossy);
        let lines = lines.collect::<Vec<_>>().join("\n");
        let name = format!("org-push-{}.p8", uuid::Uuid::new_v4().simple());
        let path = std::env::temp_dir().join(name);
        let begin = concat!("-----", "BEGIN PRIVATE KEY", "-----");
        let end = concat!("-----", "END PRIVATE KEY", "-----");
        let text = format!("{begin}\n{lines}\n{end}\n");
        std::fs::write(&path, text).unwrap();
        let key = Self {
            path,
            public: pair.unwrap().public_key().as_ref().to_vec(),
        };
        key.mode(0o600);
        key
    }

    fn mode(&self, mode: u32) {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(&self.path, mode).unwrap();
    }

    fn settings(&self, url: &str) -> Value {
        json!({"mode":"apns_direct","url":url,"key_file":self.path,"key_id":"KEY1234567",
            "team_id":"TEAM123456","bundle_id":"test.example.app"})
    }

    /// What a token of the server's says, which was signed with this key.
    fn read(&self, authorization: &http::HeaderValue) -> (Value, Value) {
        let token = authorization.to_str().unwrap().strip_prefix("bearer ");
        let token = token.unwrap();
        let (said, signature) = token.rsplit_once('.').unwrap();
        let signature = URL_SAFE_NO_PAD.decode(signature).unwrap();
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, &self.public)
            .verify(said.as_bytes(), &signature)
            .unwrap();
        let (head, claims) = said.split_once('.').unwrap();
        let read = |part| serde_json::from_slice(&URL_SAFE_NO_PAD.decode(part).unwrap()).unwrap();
        (read(head), read(claims))
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[tokio::test]
async fn apple_is_given_the_push_with_a_token_of_the_operators_key() {
    let (apple, url) = Service::start(true).await;
    let key = Key::new();
    let way = way(&key.settings(&url));
    assert!(way.by_token());
    for push in [message(), call()] {
        assert_eq!(way.send(to(PHONE), &push).await, Outcome::Sent);
    }
    let given = apple.given.lock().unwrap();
    let header = |push: &Given, name: &str| {
        let value = push.headers.get(name);
        value
            .map_or("", |value| value.to_str().unwrap())
            .to_string()
    };
    let expected = [
        (
            "test.example.app",
            "alert",
            "org-message:room_example",
            "",
            message(),
        ),
        (
            "test.example.app.voip",
            "voip",
            "org-call:call_example",
            "1767225645",
            call(),
        ),
    ];
    assert_eq!(given.len(), expected.len());
    for (push, (topic, kind, collapse, until, sent)) in given.iter().zip(expected) {
        assert_eq!(push.path, format!("/3/device/{PHONE}"));
        assert_eq!(header(push, "apns-topic"), topic);
        assert_eq!(header(push, "apns-push-type"), kind);
        assert_eq!(header(push, "apns-priority"), "10");
        assert_eq!(header(push, "apns-collapse-id"), collapse);
        assert_eq!(header(push, "apns-expiration"), until);
        assert_eq!(push.body, sent.payload);
        let (head, claims) = key.read(&push.headers["authorization"]);
        assert_eq!(head, json!({"alg":"ES256","kid":"KEY1234567","typ":"JWT"}));
        assert_eq!(claims["iss"], "TEAM123456");
        let age = org_core::now_ms() / 1000 - claims["iat"].as_i64().unwrap();
        assert!((0..60).contains(&age), "{age}");
    }
    // Apple takes many connections and many tokens for an attack.
    assert_eq!(given[0].connection, given[1].connection);
    assert_eq!(
        given[0].headers["authorization"],
        given[1].headers["authorization"]
    );
}

#[tokio::test]
async fn what_apple_answers_says_whether_to_send_it_again() {
    let (apple, url) = Service::start(true).await;
    let key = Key::new();
    let way = way(&key.settings(&url));
    let reason = |reason: &str| json!({ "reason": reason });
    let quarter = Outcome::Later(Duration::from_secs(900));
    for (status, wait, body, expected) in [
        (410, "", reason("Unregistered"), Outcome::Gone),
        (400, "", reason("BadDeviceToken"), Outcome::Gone),
        (400, "", reason("DeviceTokenNotForTopic"), Outcome::Gone),
        (400, "", reason("BadCollapseId"), refused("BadCollapseId")),
        (
            429,
            "3",
            reason("TooManyRequests"),
            Outcome::Later(Duration::from_secs(3)),
        ),
        (503, "", reason("ServiceUnavailable"), quarter),
        (403, "", reason("ExpiredProviderToken"), SOON),
    ] {
        apple.answers(status, wait, body.clone());
        assert_eq!(way.send(to(PHONE), &message()).await, expected, "{body}");
    }
    // It did not take the token any more, so it gets a new one.
    assert_eq!(way.send(to(PHONE), &message()).await, Outcome::Sent);
    let given = apple.given.lock().unwrap();
    let tokens: Vec<_> = given
        .iter()
        .map(|push| &push.headers["authorization"])
        .collect();
    let (last, before) = tokens.split_last().unwrap();
    assert!(before
        .iter()
        .all(|token| *token == before[0] && token != last));
}

#[tokio::test]
async fn a_connection_that_ended_is_made_anew() {
    let (apple, url) = Service::start(true).await;
    let key = Key::new();
    let way = way(&key.settings(&url));
    assert_eq!(way.send(to(PHONE), &message()).await, Outcome::Sent);
    apple.hang_up.notify_waiters();
    // What is sent while the end of it is still on its way is lost, and what is sent then is not.
    let mut outcome = refused("no_answer");
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        outcome = way.send(to(PHONE), &message()).await;
        if outcome == Outcome::Sent {
            break;
        }
    }
    assert_eq!(outcome, Outcome::Sent);
    let given = apple.given.lock().unwrap();
    assert_ne!(given[0].connection, given.last().unwrap().connection);
}

#[test]
fn only_the_operator_says_where_pushes_go() {
    for off in [
        None,
        Some(" ".to_string()),
        Some(json!({"mode":"off"}).to_string()),
    ] {
        assert!(configured(off).unwrap().is_none());
    }
    let key = Key::new();
    let direct = |field: &str, value: Value| {
        let mut settings = key.settings("https://push.example.test");
        settings[field] = value;
        settings
    };
    for taken in [
        json!({"mode":"relay","url":"https://relay.example.test"}),
        json!({"url":"http://10.0.0.7:8080/"}),
        json!({"url":"http://relay:8080"}),
        direct("url", Value::Null),
    ] {
        assert!(configured(Some(taken.to_string())).unwrap().is_some());
    }
    for wrong in [
        json!({}),
        json!({"mode":"relay","url":"http://relay.example.test"}),
        json!({"url":"https://user:word@relay.example.test"}),
        json!({"url":"https://relay.example.test","key":"what is this"}),
        json!({"mode":"carrier-pigeon","url":"https://relay.example.test"}),
        direct("key_id", Value::Null),
        direct("key_file", json!("/nowhere/key.p8")),
    ] {
        let said = configured(Some(wrong.to_string())).err().expect("refused");
        assert!(said.to_string().contains("POD_ORG_PUSH"), "{said}");
    }
    key.mode(0o640);
    let open = configured(Some(direct("url", Value::Null).to_string()));
    assert!(open.err().unwrap().to_string().contains("0600"));
}
