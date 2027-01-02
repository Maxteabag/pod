//! Apple's push service itself, with a key of the operator's own. It takes HTTP/2 alone, and wants
//! one connection and one token to be used for long.
use super::{missing, refused, wait, word, APPLE_RECOVERS};
use super::{Address, Kind, Notification, Outcome, Push, Sending, Settings};
use crate::crypto::{compact_token, private_file};
use crate::net::operator_url;
use crate::{now_ms, ApiError};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use http::{Request, Response, Uri};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::client::conn::http2::{self, SendRequest};
use hyper_util::rt::{TokioExecutor, TokioIo};
use ring::rand::SystemRandom;
use ring::signature::{EcdsaKeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
use serde_json::{json, Value};
use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_rustls::rustls::{self, pki_types::ServerName};
use tokio_rustls::TlsConnector;

const PRODUCTION: &str = "https://api.push.apple.com";
const SANDBOX: &str = "https://api.sandbox.push.apple.com";
/// Apple takes a token for an hour.
const TOKEN_USED_FOR_S: i64 = 50 * 60;
const PATIENCE: Duration = Duration::from_secs(20);
/// A connection that nothing went over for longer than this is not used again. Whatever is between
/// here and Apple may have forgotten it, and the first push over it would be lost.
const IDLE: Duration = Duration::from_secs(60);
/// Its answers are a word long.
const ANSWER_BYTES: usize = 4096;

type Connection = SendRequest<Full<Bytes>>;

/// One side of the service: that of apps as they are given out, or of apps under development.
struct Side {
    base: Uri,
    /// The connection in use, and when it last was.
    open: tokio::sync::Mutex<Option<(Connection, Instant)>>,
}

pub(super) struct Apns {
    key: EcdsaKeyPair,
    key_id: String,
    team_id: String,
    bundle_id: String,
    /// The token in use, and the second it was signed in.
    token: Mutex<Option<(String, i64)>>,
    tls: TlsConnector,
    production: Side,
    sandbox: Side,
}

impl Side {
    /// `other`: an address to use in place of Apple's own.
    fn new(other: Option<&str>, own: &str) -> Result<Self, ApiError> {
        let base = operator_url(other.unwrap_or(own))?;
        let base = base.as_str().parse();
        Ok(Self {
            base: base.map_err(|_| ApiError::internal("the address of Apple is not one"))?,
            open: tokio::sync::Mutex::default(),
        })
    }
}

impl Apns {
    pub(super) fn new(settings: &Settings) -> Result<Self, ApiError> {
        let text = |value: &Option<String>, field: &str| {
            let value = value.as_deref().map(str::trim).unwrap_or_default();
            if value.is_empty() {
                return Err(missing(field));
            }
            Ok(value.to_string())
        };
        let file = settings.key_file.as_deref();
        let key = private_file(file.ok_or_else(|| missing("key_file"))?)?;
        let other = settings.url.as_deref();
        Ok(Self {
            key: signing_key(&key)
                .ok_or_else(|| ApiError::internal("key_file is not a key as Apple gives it out"))?,
            key_id: text(&settings.key_id, "key_id")?,
            team_id: text(&settings.team_id, "team_id")?,
            bundle_id: text(&settings.bundle_id, "bundle_id")?,
            token: Mutex::default(),
            tls: tls(),
            production: Side::new(other, PRODUCTION)?,
            sandbox: Side::new(other, SANDBOX)?,
        })
    }

    fn token(&self) -> Result<String, ApiError> {
        let now = now_ms() / 1000;
        let mut token = self.token.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((token, at)) = &*token {
            if (0..TOKEN_USED_FOR_S).contains(&(now - at)) {
                return Ok(token.clone());
            }
        }
        let head = json!({"alg": "ES256", "kid": self.key_id, "typ": "JWT"});
        let claims = json!({"iss": self.team_id, "iat": now});
        let new = compact_token(&head, &claims, |said| {
            let signature = self.key.sign(&SystemRandom::new(), said);
            let signature = signature.map_err(|_| ApiError::internal("cannot sign for Apple"))?;
            Ok(signature.as_ref().to_vec())
        })?;
        *token = Some((new.clone(), now));
        Ok(new)
    }

    fn request(
        &self,
        base: &Uri,
        to: Address<'_>,
        push: &Notification,
    ) -> Result<Request<Full<Bytes>>, ApiError> {
        let (kind, topic) = match push.push_type {
            Kind::Alert => ("alert", self.bundle_id.clone()),
            // Calls have a topic of their own.
            Kind::Voip => ("voip", format!("{}.voip", self.bundle_id)),
            Kind::Data => return Err(ApiError::internal("Apple reaches no Android phone")),
        };
        let mut request = Request::post(format!("{base}3/device/{}", to.address))
            .header("authorization", format!("bearer {}", self.token()?))
            .header("apns-topic", topic)
            .header("apns-push-type", kind)
            .header("apns-priority", push.priority)
            .header("apns-collapse-id", &push.collapse_id);
        if let Some(until) = push.expiration {
            request = request.header("apns-expiration", until);
        }
        request
            .body(Full::new(Bytes::from(push.payload.to_string())))
            .map_err(|_| ApiError::internal("not a push that Apple could be given"))
    }

    async fn connection(&self, side: &Side) -> io::Result<Connection> {
        let mut open = side.open.lock().await;
        let connection = match open.take() {
            Some((open, used)) if !open.is_closed() && used.elapsed() < IDLE => open,
            _ => connect(&side.base, &self.tls).await?,
        };
        *open = Some((connection.clone(), Instant::now()));
        Ok(connection)
    }

    /// Sends it, a second time where the connection ended before anything of it went out. `None`
    /// where Apple could not be reached.
    async fn exchange(
        &self,
        side: &Side,
        mut request: Request<Full<Bytes>>,
    ) -> Option<hyper::Result<Response<Incoming>>> {
        for _ in 0..2 {
            let mut connection = self.connection(side).await.ok()?;
            match connection.try_send_request(request).await {
                Ok(response) => return Some(Ok(response)),
                Err(mut failed) => match failed.take_message() {
                    Some(unsent) => request = unsent,
                    None => return Some(Err(failed.into_error())),
                },
            }
        }
        None
    }

    async fn post(&self, to: Address<'_>, push: &Notification) -> Outcome {
        let side = if to.sandbox {
            &self.sandbox
        } else {
            &self.production
        };
        let Ok(request) = self.request(&side.base, to, push) else {
            return Outcome::Refused("not_a_push".to_string());
        };
        let response = match self.exchange(side, request).await {
            Some(Ok(response)) => response,
            Some(Err(_)) => return Outcome::Refused("no_answer".to_string()),
            None => return Outcome::Later(Duration::ZERO),
        };
        let status = response.status().as_u16();
        let wait = wait(response.headers());
        let body = Limited::new(response.into_body(), ANSWER_BYTES).collect();
        let body = body.await.map(|body| body.to_bytes()).unwrap_or_default();
        let answer: Value = serde_json::from_slice(&body).unwrap_or_default();
        self.answered(status, word(&answer["reason"]), wait)
    }

    fn answered(&self, status: u16, reason: String, wait: Duration) -> Outcome {
        match (status, reason.as_str()) {
            (200, _) => Outcome::Sent,
            (410, _) | (_, "BadDeviceToken" | "DeviceTokenNotForTopic" | "Unregistered") => {
                Outcome::Gone
            }
            (403, "ExpiredProviderToken" | "InvalidProviderToken") => {
                // The next try signs one anew.
                *self.token.lock().unwrap_or_else(PoisonError::into_inner) = None;
                Outcome::Later(wait)
            }
            (429, _) => Outcome::Later(wait),
            (500..=599, _) => Outcome::Later(wait.max(APPLE_RECOVERS)),
            _ => refused(status, reason),
        }
    }
}

impl Push for Apns {
    fn by_token(&self) -> bool {
        true
    }

    fn send<'a>(&'a self, to: Address<'a>, push: &'a Notification) -> Sending<'a> {
        Box::pin(async move {
            let sent = tokio::time::timeout(PATIENCE, self.post(to, push)).await;
            sent.unwrap_or_else(|_| Outcome::Refused("no_answer".to_string()))
        })
    }
}

/// The key in a `.p8` file, which is PKCS#8 between two lines that say so.
fn signing_key(file: &[u8]) -> Option<EcdsaKeyPair> {
    let text = std::str::from_utf8(file).ok()?;
    let lines = text.lines().filter(|line| !line.starts_with("-----"));
    let key = STANDARD.decode(lines.collect::<String>().trim()).ok()?;
    let random = SystemRandom::new();
    EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &key, &random).ok()
}

fn tls() -> TlsConnector {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let mut config = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"h2".to_vec()];
    TlsConnector::from(Arc::new(config))
}

async fn connect(base: &Uri, tls: &TlsConnector) -> io::Result<Connection> {
    let host = base.host().unwrap_or_default().to_string();
    let secure = base.scheme_str() == Some("https");
    let port = base.port_u16().unwrap_or(if secure { 443 } else { 80 });
    let stream = TcpStream::connect((host.as_str(), port)).await?;
    stream.set_nodelay(true)?;
    if !secure {
        return shake_hands(stream).await;
    }
    let name = ServerName::try_from(host).map_err(io::Error::other)?;
    shake_hands(tls.connect(name, stream).await?).await
}

async fn shake_hands<S>(stream: S) -> io::Result<Connection>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let hands = http2::Builder::new(TokioExecutor::new()).handshake(TokioIo::new(stream));
    let (sender, connection) = hands.await.map_err(io::Error::other)?;
    // It ends with the service or with its last sender.
    tokio::spawn(connection);
    Ok(sender)
}
