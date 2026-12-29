//! Live streaming speech-to-text over WebSocket (`GET /transcribe/live`), heard by Gemini
//! Transcribe Live 1 ([`gemini`]) or ElevenLabs Scribe v3 Live ([`scribe`]).
//!
//! Enforces Host bearer/query auth (via the edge middleware) and per-agent `hears_locally_only`
//! privacy before contacting any provider. The engine is the one the owner chose
//! (`live_streaming_engine`) where its key is there, else Gemini, else Scribe. When that engine
//! cannot be opened (a refused key, a used-up quota, a socket closed during setup, a timeout),
//! the stream is opened with the next engine that has a key; the client learns which engine
//! heard it from `ready` and `final`. Client binary PCM16 frames go upstream; `interim`,
//! `segment` and one `final` come back in the same shape whichever engine hears.
//!
//! Each engine listens for the list a model curated for the chat the start frame names, as the
//! model wrote it (`crate::vocabulary`), and for nothing beside it. The list is read while the
//! socket to the engine is being opened, and audio a client sends before `ready` is kept and
//! handed on once the engine has opened, not dropped, across a fallback too.

mod gemini;
mod scribe;

use std::future::pending;
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use clarp_heard::SCRIBE_V3_LIVE;
use futures_util::future::BoxFuture;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{Sink, SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message as WsMessage;

use crate::calls::stream::Listening as Floor;
use crate::edge::{ApiError, App};
use crate::heard::hears_locally_only;
use crate::line::{ENDED_WELL, Heard, Line, Socket, Told, WAITING_MOST};

mod dial;

const START_TIMEOUT: Duration = Duration::from_secs(15);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
const POST_EOF_WAIT: Duration = Duration::from_millis(4_500);
const UPSTREAM_CLOSE_TIMEOUT: Duration = Duration::from_secs(1);
/// How long an engine has to take one piece of what the client said. One that takes nothing is
/// gone, though its socket does not say so: a send to it waits for ever once the socket is full.
const UPSTREAM_TAKES_WITHIN: Duration = Duration::from_secs(10);

type UpstreamSocket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Asked with a provider's name (`gemini`, `elevenlabs`).
type KeyLookup = Box<dyn Fn(&str) -> Option<String> + Send + Sync>;
/// The live engines a stream is tried with, in order (`clarp_heard::live_engine_order`).
type EngineOrder = Box<dyn Fn() -> Vec<&'static str> + Send + Sync>;
type LocalOnlyCheck = Box<dyn Fn(&str) -> bool + Send + Sync>;
/// Asked with the engine, the chat the start frame names and the stream's trace id.
type VocabularyLookup =
    Box<dyn Fn(&'static str, String, String) -> BoxFuture<'static, Listening> + Send + Sync>;
/// Told the vocabulary run, the final transcript and the milliseconds from `end` to `final`.
type RunFinish = Box<dyn Fn(i64, String, i64) -> BoxFuture<'static, ()> + Send + Sync>;

/// What an engine is told to listen for, and the vocabulary run that recorded it (0: none).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Listening {
    pub terms: Vec<String>,
    pub run: i64,
}

/// Dependency hooks for `/transcribe/live`, injectable for deterministic mock-upstream tests.
pub(crate) struct LiveHooks {
    pub gemini_url: String,
    pub scribe_url: String,
    pub engines: EngineOrder,
    pub api_key: KeyLookup,
    pub is_local_only: LocalOnlyCheck,
    pub vocabulary: VocabularyLookup,
    pub finish_run: RunFinish,
    /// Told how the stream goes, as a sign of whether the user talks.
    pub floor: Floor,
    pub start_timeout: Duration,
    pub handshake_timeout: Duration,
    pub post_eof_wait: Duration,
}

impl LiveHooks {
    fn from_app(app: App) -> Self {
        let or_real =
            |given: &str, real: &str| if given.is_empty() { real } else { given }.to_string();
        let gemini_url = or_real(&app.config.gemini_live_endpoint, gemini::ENDPOINT);
        let scribe_url = or_real(
            &app.config.scribe_live_endpoint,
            clarp_speech::scribe_live::ENDPOINT,
        );
        let app_engines = app.clone();
        let app_key = app.clone();
        let app_privacy = app.clone();
        let app_vocab = app.clone();
        let floor = Floor::on(app.clone());
        let app_runs = app;
        Self {
            gemini_url,
            scribe_url,
            engines: Box::new(move || {
                app_engines
                    .ears
                    .live_engines(&app_engines.fleet.directory())
            }),
            api_key: Box::new(move |provider| app_key.ears.key(provider)),
            is_local_only: Box::new(move |session| {
                let dir = app_privacy.fleet.directory();
                let target = if session.is_empty() {
                    dir.focus.as_deref().unwrap_or("")
                } else {
                    session
                };
                !target.is_empty() && hears_locally_only(&dir, target)
            }),
            vocabulary: Box::new(move |engine, named, trace| {
                let app = app_vocab.clone();
                Box::pin(async move { listening(&app, engine, &named, &trace).await })
            }),
            finish_run: Box::new(move |run, transcript, latency| {
                let app = app_runs.clone();
                Box::pin(async move {
                    let finished = app
                        .ears
                        .vocab
                        .finish(&app.fleet, run, transcript, latency, None)
                        .await;
                    if let Err((_, why)) = finished {
                        app.fleet.unkept("vocabulary run", &why);
                    }
                })
            }),
            floor,
            start_timeout: START_TIMEOUT,
            handshake_timeout: HANDSHAKE_TIMEOUT,
            post_eof_wait: POST_EOF_WAIT,
        }
    }
}

/// The words `engine` listens for: the curated list of the chat the client names, or the whole
/// Host's for a stream that names no chat, or one the Host does not know. The words of an agent
/// bound to a provider of its own reach no other model here either.
async fn listening(app: &App, engine: &'static str, named: &str, trace: &str) -> Listening {
    let directory = app.fleet.directory();
    let known = |name: &str| directory.named(name).is_some();
    let target = clarp_kernel::heard::transcription_session(named, "", known);
    let session = directory
        .named(&target)
        .map_or("", |member| member.record.session.as_str());
    let (audit, run) = crate::vocabulary::compile(app, session, engine, Some(trace))
        .await
        .unwrap_or_default();
    let payload = audit["payload"].as_str().unwrap_or("");
    Listening {
        terms: clarp_speech::gemini_transcribe::parse_custom_vocabulary(payload),
        run,
    }
}

struct StartFrame {
    sample_rate: u32,
    session: String,
    language: String,
    transcription_id: String,
}

/// What the client says that goes on to the engine.
enum Said {
    Audio(Vec<u8>),
    End,
}

/// What a client said while no engine had opened yet, in its order.
#[derive(Default)]
struct Early {
    said: Vec<Said>,
    bytes: usize,
    ended: bool,
    /// The client took the stream back.
    cancelled: bool,
}

impl Early {
    /// Keeps audio up to the most a line holds unheard, and the first `end`. Audio after the
    /// `end` is ignored, as it is once streaming.
    fn keep(&mut self, pcm: Vec<u8>) {
        if self.ended || pcm.is_empty() || self.bytes + pcm.len() > WAITING_MOST {
            return;
        }
        self.bytes += pcm.len();
        self.said.push(Said::Audio(pcm));
    }

    fn end(&mut self) {
        if !self.ended {
            self.ended = true;
            self.said.push(Said::End);
        }
    }
}

/// Why an engine did not open for a stream.
enum Unopened {
    /// It could not be reached or refused the stream: the code and message the client is told
    /// when no other engine is left to try.
    Failed(&'static str, String),
    /// The client left or cancelled meanwhile, and was told what it needed.
    Gone,
}

/// An engine that opened for a stream: the two halves of its socket, its side of the stream,
/// and what it was told to listen for.
struct Open<E> {
    up: SplitSink<UpstreamSocket, WsMessage>,
    down: SplitStream<UpstreamSocket>,
    engine: E,
    listening: Listening,
}

/// What a stream does after a message of its engine, besides telling the client `tell`.
enum Next {
    Go,
    /// The last of the audio was heard: the stream ends soon, taking what still comes.
    Settle,
    Done,
    Failed(&'static str, String),
}

struct Step {
    tell: Vec<Value>,
    next: Next,
}

impl Step {
    fn go(tell: Vec<Value>) -> Self {
        Self {
            tell,
            next: Next::Go,
        }
    }

    fn failed(code: &'static str, message: String) -> Self {
        Self {
            tell: Vec::new(),
            next: Next::Failed(code, message),
        }
    }
}

/// One engine's side of a stream once it has opened.
trait Engine {
    /// Its name in `ready` and `final`.
    const ID: &'static str;
    /// Its name in what the client is told of a failure.
    const NAME: &'static str;
    fn audio(&self, pcm: &[u8]) -> WsMessage;
    fn end(&self) -> WsMessage;
    /// What one message of it says; `ended` once the end of the audio was sent.
    fn read(&mut self, message: &Value, ended: bool) -> Step;
    /// What it heard: the text, and the language it named.
    fn heard(&self) -> (String, String);
}

/// `GET /transcribe/live`: WebSocket endpoint for live streaming STT.
pub(super) async fn transcribe_live(State(app): State<App>, socket: Socket) -> Response {
    if !socket.asked() {
        return ApiError::new(StatusCode::UPGRADE_REQUIRED, "upgrade required (websocket)")
            .into_response();
    }
    let hooks = LiveHooks::from_app(app);
    socket.open(move |line| serve_live(line, hooks))
}

async fn send_json(line: &Line, value: &Value) -> bool {
    line.tell(Told::Text(value.to_string())).await
}

async fn send_error_and_close(line: &Line, code: &str, message: &str) {
    let _ = send_json(
        line,
        &json!({
            "type": "error",
            "code": code,
            "message": message,
        }),
    )
    .await;
    let _ = line.tell(Told::Close(ENDED_WELL, String::new())).await;
}

fn parse_start_frame(raw: &str) -> Result<Option<StartFrame>, (&'static str, &'static str)> {
    let msg: Value =
        serde_json::from_str(raw).map_err(|_| ("invalid_start", "Invalid JSON in start frame"))?;
    let text = |key: &str| msg[key].as_str().unwrap_or("").trim().to_string();
    match msg.get("type").and_then(Value::as_str) {
        Some("cancel") => Ok(None),
        Some("start") => Ok(Some(StartFrame {
            sample_rate: msg["sample_rate"]
                .as_u64()
                .and_then(|r| u32::try_from(r).ok())
                .filter(|&r| r > 0)
                .unwrap_or(16_000),
            session: text("session"),
            language: text("language"),
            transcription_id: text("transcription_id"),
        })),
        _ => Err(("invalid_start", "First message must be a start frame")),
    }
}

fn decode_upstream_json(msg: WsMessage) -> Option<Result<Value, ()>> {
    match msg {
        WsMessage::Text(text) => Some(serde_json::from_str::<Value>(text.as_str()).map_err(|_| ())),
        WsMessage::Binary(bytes) => Some(serde_json::from_slice::<Value>(&bytes).map_err(|_| ())),
        WsMessage::Ping(_) | WsMessage::Pong(_) => None,
        WsMessage::Close(_) | WsMessage::Frame(_) => Some(Err(())),
    }
}

async fn wait_deadline(deadline: Option<Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at).await,
        None => pending().await,
    }
}

/// The `type` of a client's text frame.
fn kind_of(raw: &str) -> Option<String> {
    let msg = serde_json::from_str::<Value>(raw).ok()?;
    msg.get("type")?.as_str().map(str::to_string)
}

/// The key of `provider`, or why the engine cannot open without one.
fn key_for(hooks: &LiveHooks, provider: &str, missing: &str) -> Result<String, Unopened> {
    (hooks.api_key)(provider)
        .filter(|key| !key.trim().is_empty())
        .ok_or_else(|| Unopened::Failed("missing_api_key", missing.to_string()))
}

/// Whether the engine was told the audio ended, when, and how long it is waited for after.
struct Eof {
    sent: bool,
    at: Option<Instant>,
    deadline: Option<Instant>,
    wait: Duration,
    /// How long the engine has to take one piece of the audio, or the word that it ended.
    takes: Duration,
}

/// Hands one thing the client said on to the engine. `Err`: the stream to the engine is over,
/// with `Some` the failure the client is told of, with `None` after an `end` that could not be
/// sent, when the stream ends with what was heard.
async fn pass_on<U, E>(
    up: &mut U,
    engine: &E,
    said: Said,
    eof: &mut Eof,
) -> Result<(), Option<(&'static str, String)>>
where
    U: Sink<WsMessage> + Unpin,
    E: Engine,
{
    if eof.sent {
        return Ok(());
    }
    match said {
        Said::Audio(pcm) if pcm.is_empty() => Ok(()),
        Said::Audio(pcm) => {
            let sent = tokio::time::timeout(eof.takes, up.send(engine.audio(&pcm))).await;
            if matches!(sent, Ok(Ok(()))) {
                return Ok(());
            }
            let why = format!("Failed to forward audio to {}", E::NAME);
            Err(Some(("upstream_closed", why)))
        }
        Said::End => {
            let now = Instant::now();
            eof.sent = true;
            eof.at = Some(now);
            eof.deadline = Some(now + eof.wait);
            let sent = tokio::time::timeout(eof.takes, up.send(engine.end())).await;
            if matches!(sent, Ok(Ok(()))) {
                Ok(())
            } else {
                Err(None)
            }
        }
    }
}

pub(crate) async fn serve_live(mut line: Line, hooks: LiveHooks) {
    let start_msg = match tokio::time::timeout(hooks.start_timeout, line.heard()).await {
        Ok(Some(Heard::Text(raw))) => raw,
        Ok(Some(Heard::Bytes(_))) => {
            send_error_and_close(&line, "invalid_start", "First frame must be JSON start").await;
            return;
        }
        Ok(None) => return,
        Err(_) => {
            send_error_and_close(&line, "start_timeout", "Timed out waiting for start frame").await;
            return;
        }
    };
    let start = match parse_start_frame(&start_msg) {
        Ok(Some(start)) => start,
        Ok(None) => {
            let _ = line.tell(Told::Close(ENDED_WELL, String::new())).await;
            return;
        }
        Err((code, message)) => {
            send_error_and_close(&line, code, message).await;
            return;
        }
    };

    hooks.floor.opened(&start.session);
    if (hooks.is_local_only)(&start.session) {
        send_error_and_close(
            &line,
            "cloud_speech_disabled",
            "Cloud speech is disabled for this agent",
        )
        .await;
        return;
    }

    let order = (hooks.engines)();
    if order.is_empty() {
        let why = "No live transcription engine has an API key configured";
        send_error_and_close(&line, "missing_api_key", why).await;
        return;
    }
    let trace_id = crate::ids::hex(8);
    let mut early = Early::default();
    for (at, engine) in order.iter().enumerate() {
        let unopened = if *engine == SCRIBE_V3_LIVE {
            match scribe::open(&mut line, &hooks, &start, &trace_id, &mut early).await {
                Ok(open) => return stream(line, &hooks, &start, &trace_id, open, early).await,
                Err(why) => why,
            }
        } else {
            match gemini::open(&mut line, &hooks, &start, &trace_id, &mut early).await {
                Ok(open) => return stream(line, &hooks, &start, &trace_id, open, early).await,
                Err(why) => why,
            }
        };
        if early.ended {
            hooks.floor.ended();
        }
        match unopened {
            Unopened::Gone if early.cancelled => return hooks.floor.taken_back(),
            Unopened::Gone => return,
            Unopened::Failed(code, message) => match order.get(at + 1) {
                Some(next) => eprintln!(
                    "clarp-host: live transcription could not open {engine} ({code}: {message}); \
                     {next} hears the stream"
                ),
                None => {
                    send_error_and_close(&line, code, &message).await;
                    return;
                }
            },
        }
    }
}

/// What an engine says while it opens: whether it has, refused (with what it said), or not yet.
enum Opening {
    Open,
    Refused(String),
    Wait,
}

/// Waits for the engine to open. What the client says meanwhile is kept in `early`, in its
/// order, to be handed on once an engine has: a client may stream before `ready`.
async fn wait_open<S>(
    line: &mut Line,
    down: &mut S,
    timeout: Duration,
    early: &mut Early,
    name: &str,
    opening: impl Fn(&Value) -> Opening,
) -> Result<(), Unopened>
where
    S: futures_util::Stream<Item = Result<WsMessage, tokio_tungstenite::tungstenite::Error>>
        + Unpin,
{
    let deadline = Instant::now() + timeout;
    let failed = |why: String| Unopened::Failed("upstream_setup_failed", why);
    loop {
        tokio::select! {
            () = tokio::time::sleep_until(deadline) => {
                return Err(Unopened::Failed(
                    "upstream_setup_timeout",
                    format!("{name} setup timed out"),
                ));
            }
            heard = line.heard() => {
                match heard {
                    Some(Heard::Text(raw)) => match kind_of(&raw).as_deref() {
                        Some("cancel") => {
                            early.cancelled = true;
                            let _ = line.tell(Told::Close(ENDED_WELL, String::new())).await;
                            return Err(Unopened::Gone);
                        }
                        Some("end") => early.end(),
                        _ => {}
                    },
                    Some(Heard::Bytes(pcm)) => early.keep(pcm),
                    None => return Err(Unopened::Gone),
                }
            }
            from_engine = down.next() => {
                let Some(Ok(msg)) = from_engine else {
                    return Err(failed(format!("{name} disconnected during setup")));
                };
                let Some(parsed) = decode_upstream_json(msg) else { continue };
                let Ok(value) = parsed else {
                    return Err(failed(format!("{name} closed during setup")));
                };
                match opening(&value) {
                    Opening::Open => return Ok(()),
                    Opening::Refused(said) if said.is_empty() => {
                        return Err(failed(format!("{name} rejected setup")));
                    }
                    Opening::Refused(said) => {
                        return Err(failed(format!("{name} rejected setup ({said})")));
                    }
                    Opening::Wait => {}
                }
            }
        }
    }
}

/// How long a stream still takes what its engine says once the last of the audio was heard.
const SETTLE: Duration = Duration::from_millis(200);

/// Serves a stream whose engine has opened: `ready`, what the client said early, then audio
/// up and words down until the engine heard the end, and one `final`.
async fn stream<E: Engine>(
    mut line: Line,
    hooks: &LiveHooks,
    start: &StartFrame,
    trace_id: &str,
    open: Open<E>,
    early: Early,
) {
    let Open {
        mut up,
        mut down,
        mut engine,
        listening,
    } = open;
    let ready = json!({ "type": "ready", "engine": E::ID, "trace_id": trace_id });
    if !send_json(&line, &ready).await {
        let _ = tokio::time::timeout(UPSTREAM_CLOSE_TIMEOUT, up.close()).await;
        return;
    }
    let mut eof = Eof {
        sent: false,
        at: None,
        deadline: None,
        wait: hooks.post_eof_wait,
        takes: UPSTREAM_TAKES_WITHIN,
    };
    let mut cancelled = false;
    let mut upstream_failed: Option<(&'static str, String)> = None;

    if early.ended {
        hooks.floor.ended();
    }
    // What the client said before the engine opened goes first, in its order.
    let mut streaming = true;
    for said in early.said {
        if let Err(failed) = pass_on(&mut up, &engine, said, &mut eof).await {
            upstream_failed = failed;
            streaming = false;
            break;
        }
    }

    if streaming {
        'streaming: loop {
            tokio::select! {
                from_engine = down.next() => {
                    let Some(Ok(msg)) = from_engine else {
                        if !eof.sent {
                            upstream_failed = Some((
                                "upstream_closed",
                                format!("{} stream disconnected unexpectedly", E::NAME),
                            ));
                        }
                        break;
                    };
                    let Some(parsed) = decode_upstream_json(msg) else { continue };
                    let Ok(value) = parsed else {
                        if !eof.sent {
                            upstream_failed = Some((
                                "upstream_closed",
                                format!("{} stream closed unexpectedly", E::NAME),
                            ));
                        }
                        break;
                    };
                    let step = engine.read(&value, eof.sent);
                    for told in step.tell {
                        if !send_json(&line, &told).await {
                            cancelled = true;
                            break 'streaming;
                        }
                    }
                    match step.next {
                        Next::Go => {}
                        Next::Settle => {
                            let soon = Instant::now() + SETTLE;
                            eof.deadline = Some(eof.deadline.map_or(soon, |at| at.min(soon)));
                        }
                        Next::Done => break,
                        Next::Failed(code, message) => {
                            upstream_failed = Some((code, message));
                            break;
                        }
                    }
                }
                heard = line.heard() => {
                    let said = match heard {
                        Some(Heard::Bytes(pcm)) => Said::Audio(pcm),
                        Some(Heard::Text(raw)) => match kind_of(&raw).as_deref() {
                            Some("end") => {
                                hooks.floor.ended();
                                Said::End
                            }
                            Some("cancel") => {
                                hooks.floor.taken_back();
                                cancelled = true;
                                break;
                            }
                            _ => continue,
                        },
                        None => {
                            cancelled = true;
                            break;
                        }
                    };
                    if let Err(failed) = pass_on(&mut up, &engine, said, &mut eof).await {
                        upstream_failed = failed;
                        break;
                    }
                }
                () = wait_deadline(eof.deadline) => break,
            }
        }
    }

    let _ = tokio::time::timeout(UPSTREAM_CLOSE_TIMEOUT, up.close()).await;
    if cancelled {
        let _ = line.tell(Told::Close(ENDED_WELL, String::new())).await;
        return;
    }
    if let Some((code, message)) = upstream_failed {
        send_error_and_close(&line, code, &message).await;
        return;
    }
    let waited = eof.at.map_or(Duration::ZERO, |at| at.elapsed());
    let (text, language) = engine.heard();
    let _ = send_json(
        &line,
        &json!({
            "type": "final",
            "text": text,
            "language": language,
            "engine": E::ID,
            "trace_id": trace_id,
            "transcription_id": start.transcription_id,
        }),
    )
    .await;
    let _ = line.tell(Told::Close(ENDED_WELL, String::new())).await;
    // As `/transcribe` does: the run that recorded what the engine listened for keeps what it
    // heard, and how long the transcript took once the client said the audio ended.
    if listening.run > 0 {
        let latency = i64::try_from(waited.as_millis()).unwrap_or(i64::MAX);
        (hooks.finish_run)(listening.run, text, latency).await;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod scribe_tests;
