//! Live streaming speech-to-text over WebSocket (`GET /transcribe/live`) backed by
//! Gemini Transcribe Live 1 (`models/gemini-transcribe-live-1`).
//!
//! Enforces Host bearer/query auth (via the edge middleware) and per-agent `hears_locally_only`
//! privacy before contacting Google. Streams client binary PCM16 frames upstream as
//! `realtimeInput.audio`, accumulates all `serverContent.inputTranscription` segments across
//! mid-clip pauses, flushes via `audioStreamEnd` on client `end`, and emits `final`.
//!
//! Gemini listens for what `/transcribe` gives the same engine: the agent names, the glossary
//! and, for the chat the start frame names, that chat's compiled `listen_for` list. The list
//! is compiled while the upstream socket is being opened, and audio a client sends before
//! `ready` is kept and handed on once Gemini has taken the setup, not dropped.

use std::future::pending;
use std::sync::OnceLock;
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use clarp_heard::GEMINI_TRANSCRIBE_LIVE;
use clarp_speech::gemini_transcribe::{encode_base64, language_codes};
use futures_util::future::BoxFuture;
use futures_util::{Sink, SinkExt, StreamExt};
use serde_json::{Map, Value, json};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use crate::edge::{ApiError, App};
use crate::heard::{Ears, hears_locally_only};
use crate::line::{ENDED_WELL, Heard, Line, Socket, Told, WAITING_MOST};

/// Default Gemini Live BidiGenerateContent WebSocket endpoint.
pub const DEFAULT_UPSTREAM_URL: &str = "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";

const MODEL_RESOURCE: &str = "models/gemini-transcribe-live-1";
const START_TIMEOUT: Duration = Duration::from_secs(15);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
const POST_EOF_WAIT: Duration = Duration::from_millis(4_500);
const UPSTREAM_CLOSE_TIMEOUT: Duration = Duration::from_secs(1);

type UpstreamSocket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

type KeyLookup = Box<dyn Fn() -> Option<String> + Send + Sync>;
type LocalOnlyCheck = Box<dyn Fn(&str) -> bool + Send + Sync>;
/// Asked with the chat the start frame names, the stream's trace id and whether it is hands-free.
type VocabularyLookup =
    Box<dyn Fn(String, String, bool) -> BoxFuture<'static, Listening> + Send + Sync>;
/// Told the vocabulary run, the final transcript and the milliseconds from `end` to `final`.
type RunFinish = Box<dyn Fn(i64, String, i64) -> BoxFuture<'static, ()> + Send + Sync>;

/// What Gemini is told to listen for, and the vocabulary run that recorded it (0: none).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Listening {
    pub terms: Vec<String>,
    pub run: i64,
}

/// Dependency hooks for `/transcribe/live`, injectable for deterministic mock-upstream tests.
pub(crate) struct LiveHooks {
    pub upstream_url: String,
    pub api_key: KeyLookup,
    pub is_local_only: LocalOnlyCheck,
    pub vocabulary: VocabularyLookup,
    pub finish_run: RunFinish,
    pub start_timeout: Duration,
    pub handshake_timeout: Duration,
    pub post_eof_wait: Duration,
}

impl LiveHooks {
    fn from_app(app: App) -> Self {
        let upstream_url = if app.config.gemini_live_endpoint.is_empty() {
            DEFAULT_UPSTREAM_URL.to_string()
        } else {
            app.config.gemini_live_endpoint.clone()
        };
        let app_key = app.clone();
        let app_privacy = app.clone();
        let app_vocab = app.clone();
        let app_runs = app;
        Self {
            upstream_url,
            api_key: Box::new(move || app_key.ears.key("gemini")),
            is_local_only: Box::new(move |session| {
                let dir = app_privacy.fleet.directory();
                let target = if session.is_empty() {
                    dir.focus.as_deref().unwrap_or("")
                } else {
                    session
                };
                !target.is_empty() && hears_locally_only(&dir, target)
            }),
            vocabulary: Box::new(move |named, trace, hands_free| {
                let app = app_vocab.clone();
                Box::pin(async move { listening(&app, &named, &trace, hands_free).await })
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
            start_timeout: START_TIMEOUT,
            handshake_timeout: HANDSHAKE_TIMEOUT,
            post_eof_wait: POST_EOF_WAIT,
        }
    }
}

/// The words Gemini Live listens for, as `/transcribe` resolves them for the same engine: the
/// agent names and the glossary, and the compiled `listen_for` list of the chat the client
/// names, when the Host knows that chat. A stream that names no chat, or a chat the Host does
/// not know, is given no chat's words. The compiled list keeps the curator's rules, so the
/// words of an agent bound to a provider of its own reach no other model here either.
async fn listening(app: &App, named: &str, trace: &str, hands_free: bool) -> Listening {
    let directory = app.fleet.directory();
    let known = |name: &str| directory.named(name).is_some();
    let target = clarp_kernel::heard::transcription_session(named, "", known);
    let session = directory
        .named(&target)
        .map(|member| member.record.session.clone());
    let (payload, run) = match session {
        Some(session) => {
            let compiled = crate::vocabulary::compile(
                app,
                &session,
                GEMINI_TRANSCRIBE_LIVE,
                hands_free,
                Some(trace),
            )
            .await
            .unwrap_or_default();
            let payload = compiled.0["payload"].as_str().unwrap_or("").to_string();
            (payload, compiled.1)
        }
        None => (String::new(), 0),
    };
    Listening {
        terms: Ears::gemini_custom_vocabulary(&directory, &payload),
        run,
    }
}

struct StartFrame {
    sample_rate: u32,
    session: String,
    language: String,
    transcription_id: String,
    hands_free: bool,
}

/// What the client says that goes on to Gemini.
enum Said {
    Audio(Vec<u8>),
    End,
}

/// What a client said while Gemini was still taking the setup, in its order.
#[derive(Default)]
struct Early {
    said: Vec<Said>,
    bytes: usize,
    ended: bool,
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

/// `GET /transcribe/live`: WebSocket endpoint for Gemini Transcribe Live 1 streaming STT.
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
    match msg.get("type").and_then(Value::as_str) {
        Some("cancel") => Ok(None),
        Some("start") => {
            let sample_rate = msg
                .get("sample_rate")
                .and_then(Value::as_u64)
                .and_then(|r| u32::try_from(r).ok())
                .filter(|&r| r > 0)
                .unwrap_or(16_000);
            let session = msg
                .get("session")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let language = msg
                .get("language")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let transcription_id = msg
                .get("transcription_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let hands_free = msg
                .get("hands_free")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Ok(Some(StartFrame {
                sample_rate,
                session,
                language,
                transcription_id,
                hands_free,
            }))
        }
        _ => Err(("invalid_start", "First message must be a start frame")),
    }
}

/// Builds the Gemini Live setup frame.
/// CRITICAL: `customVocabulary` and `languageCodes` MUST live inside
/// `setup.inputAudioTranscription`, never under `generationConfig`.
pub(crate) fn build_setup_frame(vocab: &[String], language: &str) -> Value {
    let mut input_transcription = Map::new();
    if !vocab.is_empty() {
        input_transcription.insert("customVocabulary".to_string(), json!(vocab));
    }
    if let Some(codes) = language_codes(Some(language)) {
        input_transcription.insert("languageCodes".to_string(), json!(codes));
    }
    json!({
        "setup": {
            "model": MODEL_RESOURCE,
            "generationConfig": { "responseModalities": ["TEXT"] },
            "inputAudioTranscription": Value::Object(input_transcription),
        }
    })
}

async fn dial_upstream(
    url: &str,
    api_key: &str,
    timeout: Duration,
) -> Result<UpstreamSocket, String> {
    let mut request = url
        .into_client_request()
        .map_err(|_| "invalid upstream endpoint".to_string())?;
    let header_value = api_key
        .parse()
        .map_err(|_| "invalid Gemini API key header".to_string())?;
    request.headers_mut().insert("x-goog-api-key", header_value);
    let dial = tokio_tungstenite::connect_async_tls_with_config(request, None, true, trust());
    match tokio::time::timeout(timeout, dial).await {
        Ok(Ok((socket, _))) => Ok(socket),
        Ok(Err(err)) => Err(safe_ws_error(&err)),
        Err(_) => Err("upstream connection timed out".to_string()),
    }
}

/// One TLS client for every live stream: the web's roots are read once, and a later stream
/// can resume the TLS session of an earlier one.
fn trust() -> Option<tokio_tungstenite::Connector> {
    static TRUST: OnceLock<Option<tokio_tungstenite::Connector>> = OnceLock::new();
    TRUST
        .get_or_init(crate::connector::trust_of_the_web)
        .clone()
}

fn safe_ws_error(err: &tokio_tungstenite::tungstenite::Error) -> String {
    use tokio_tungstenite::tungstenite::Error;
    match err {
        Error::Http(resp) => format!("upstream returned HTTP {}", resp.status().as_u16()),
        Error::Io(io_err) => format!("upstream I/O error: {}", io_err.kind()),
        _ => "could not open upstream WebSocket".to_string(),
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

fn append_segment(accumulated: &mut String, segment: &str) {
    if !accumulated.is_empty() {
        accumulated.push(' ');
    }
    accumulated.push_str(segment);
}

fn format_interim(accumulated: &str, delta: &str) -> String {
    if accumulated.is_empty() {
        delta.to_string()
    } else {
        format!("{accumulated} {delta}")
    }
}

fn audio_frame(mime_type: &str, pcm: &[u8]) -> WsMessage {
    let frame = json!({
        "realtimeInput": {
            "audio": {
                "mimeType": mime_type,
                "data": encode_base64(pcm),
            }
        }
    });
    WsMessage::Text(frame.to_string().into())
}

/// The `type` of a client's text frame.
fn kind_of(raw: &str) -> Option<String> {
    let msg = serde_json::from_str::<Value>(raw).ok()?;
    msg.get("type")?.as_str().map(str::to_string)
}

/// Whether Gemini was told the audio ended, when, and how long it is waited for after that.
struct Eof {
    sent: bool,
    at: Option<Instant>,
    deadline: Option<Instant>,
    wait: Duration,
}

/// Hands one thing the client said on to Gemini. `Err`: the stream to Gemini is over, with
/// `Some` the failure the client is told of, with `None` after an `end` that could not be
/// sent, when the stream ends with what was heard.
async fn pass_on<U>(
    up: &mut U,
    mime_type: &str,
    said: Said,
    eof: &mut Eof,
) -> Result<(), Option<(&'static str, String)>>
where
    U: Sink<WsMessage> + Unpin,
{
    if eof.sent {
        return Ok(());
    }
    match said {
        Said::Audio(pcm) if pcm.is_empty() => Ok(()),
        Said::Audio(pcm) => up.send(audio_frame(mime_type, &pcm)).await.map_err(|_| {
            Some((
                "upstream_closed",
                "Failed to forward audio to Gemini Live".to_string(),
            ))
        }),
        Said::End => {
            let now = Instant::now();
            eof.sent = true;
            eof.at = Some(now);
            eof.deadline = Some(now + eof.wait);
            let end_frame = json!({ "realtimeInput": { "audioStreamEnd": true } });
            up.send(WsMessage::Text(end_frame.to_string().into()))
                .await
                .map_err(|_| None)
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

    if (hooks.is_local_only)(&start.session) {
        send_error_and_close(
            &line,
            "cloud_speech_disabled",
            "Cloud speech is disabled for this agent",
        )
        .await;
        return;
    }

    let Some(api_key) = (hooks.api_key)().filter(|k| !k.trim().is_empty()) else {
        send_error_and_close(&line, "missing_api_key", "Gemini API key is not configured").await;
        return;
    };

    let trace_id = crate::ids::hex(8);
    // Opening the socket to Google and compiling the chat's words wait on different things:
    // neither waits for the other.
    let (dialed, listening) = tokio::join!(
        dial_upstream(&hooks.upstream_url, &api_key, hooks.handshake_timeout),
        (hooks.vocabulary)(start.session.clone(), trace_id.clone(), start.hands_free),
    );
    let upstream = match dialed {
        Ok(socket) => socket,
        Err(why) => {
            send_error_and_close(&line, "upstream_connect_failed", &why).await;
            return;
        }
    };
    let (mut up, mut down) = upstream.split();

    let setup = build_setup_frame(&listening.terms, &start.language);
    if up
        .send(WsMessage::Text(setup.to_string().into()))
        .await
        .is_err()
    {
        send_error_and_close(
            &line,
            "upstream_setup_failed",
            "Failed to send Gemini Live setup frame",
        )
        .await;
        return;
    }

    let Some(early) = await_setup_complete(&mut line, &mut down, hooks.handshake_timeout).await
    else {
        let _ = tokio::time::timeout(UPSTREAM_CLOSE_TIMEOUT, up.close()).await;
        return;
    };

    if !send_json(
        &line,
        &json!({
            "type": "ready",
            "engine": GEMINI_TRANSCRIBE_LIVE,
            "trace_id": trace_id,
        }),
    )
    .await
    {
        let _ = tokio::time::timeout(UPSTREAM_CLOSE_TIMEOUT, up.close()).await;
        return;
    }

    let mime_type = format!("audio/pcm;rate={}", start.sample_rate);
    let mut accumulated_finals = String::new();
    let mut detected_language = String::new();
    let mut eof = Eof {
        sent: false,
        at: None,
        deadline: None,
        wait: hooks.post_eof_wait,
    };
    let mut cancelled = false;
    let mut upstream_failed: Option<(&'static str, String)> = None;

    // What the client said before Gemini took the setup goes first, in its order.
    let mut streaming = true;
    for said in early.said {
        if let Err(failed) = pass_on(&mut up, &mime_type, said, &mut eof).await {
            upstream_failed = failed;
            streaming = false;
            break;
        }
    }

    if streaming {
        loop {
            tokio::select! {
                from_gemini = down.next() => {
                    match from_gemini {
                        Some(Ok(msg)) => {
                            let Some(parsed) = decode_upstream_json(msg) else { continue };
                            let Ok(value) = parsed else {
                                if eof.sent {
                                    break;
                                }
                                upstream_failed = Some((
                                    "upstream_closed",
                                    "Gemini Live stream closed unexpectedly".to_string(),
                                ));
                                break;
                            };
                            if value.get("error").is_some() {
                                upstream_failed = Some((
                                    "upstream_error",
                                    "Gemini Live returned an upstream error".to_string(),
                                ));
                                break;
                            }
                            if let Some(sc) = value.get("serverContent") {
                                if let Some(it) = sc.get("inputTranscription") {
                                    let lang = it
                                        .get("languageCode")
                                        .or_else(|| it.get("language"))
                                        .and_then(Value::as_str)
                                        .unwrap_or("")
                                        .trim();
                                    if !lang.is_empty() {
                                        detected_language = lang.to_string();
                                    }
                                    let seg = it
                                        .get("text")
                                        .and_then(Value::as_str)
                                        .unwrap_or("")
                                        .trim();
                                    if !seg.is_empty() {
                                        append_segment(&mut accumulated_finals, seg);
                                        let sent = send_json(
                                            &line,
                                            &json!({
                                                "type": "segment",
                                                "text": seg,
                                                "full_text": accumulated_finals,
                                                "language": detected_language,
                                            }),
                                        )
                                        .await;
                                        if !sent {
                                            cancelled = true;
                                            break;
                                        }
                                    }
                                }
                                if let Some(interim) = sc.get("interimInputTranscription") {
                                    let delta = interim
                                        .get("text")
                                        .and_then(Value::as_str)
                                        .unwrap_or("")
                                        .trim();
                                    if !delta.is_empty() {
                                        let combined = format_interim(&accumulated_finals, delta);
                                        let sent = send_json(
                                            &line,
                                            &json!({
                                                "type": "interim",
                                                "text": combined,
                                                "delta": delta,
                                            }),
                                        )
                                        .await;
                                        if !sent {
                                            cancelled = true;
                                            break;
                                        }
                                    }
                                }
                                let gen_done = sc
                                    .get("generationComplete")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false);
                                let turn_done = sc
                                    .get("turnComplete")
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false);
                                if eof.sent && (gen_done || turn_done) {
                                    break;
                                }
                            }
                        }
                        Some(Err(_)) | None => {
                            if !eof.sent {
                                upstream_failed = Some((
                                    "upstream_closed",
                                    "Gemini Live stream disconnected unexpectedly".to_string(),
                                ));
                            }
                            break;
                        }
                    }
                }
                heard = line.heard() => {
                    let said = match heard {
                        Some(Heard::Bytes(pcm)) => Said::Audio(pcm),
                        Some(Heard::Text(raw)) => match kind_of(&raw).as_deref() {
                            Some("end") => Said::End,
                            Some("cancel") => {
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
                    if let Err(failed) = pass_on(&mut up, &mime_type, said, &mut eof).await {
                        upstream_failed = failed;
                        break;
                    }
                }
                () = wait_deadline(eof.deadline) => {
                    break;
                }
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
    let _ = send_json(
        &line,
        &json!({
            "type": "final",
            "text": accumulated_finals,
            "language": detected_language,
            "engine": GEMINI_TRANSCRIBE_LIVE,
            "trace_id": trace_id,
            "transcription_id": start.transcription_id,
        }),
    )
    .await;
    let _ = line.tell(Told::Close(ENDED_WELL, String::new())).await;
    // As `/transcribe` does: the run that recorded what Gemini listened for keeps what it heard,
    // and how long the transcript took once the client said the audio ended.
    if listening.run > 0 {
        let latency = i64::try_from(waited.as_millis()).unwrap_or(i64::MAX);
        (hooks.finish_run)(listening.run, accumulated_finals, latency).await;
    }
}

/// Waits for Gemini to take the setup. What the client says meanwhile is kept, in its order,
/// to be handed on once it has: a client may stream before `ready`. `None`: the stream is
/// over, and the client was told why where it is still there.
async fn await_setup_complete<S>(line: &mut Line, down: &mut S, timeout: Duration) -> Option<Early>
where
    S: futures_util::Stream<Item = Result<WsMessage, tokio_tungstenite::tungstenite::Error>>
        + Unpin,
{
    let deadline = Instant::now() + timeout;
    let mut early = Early::default();
    loop {
        tokio::select! {
            () = tokio::time::sleep_until(deadline) => {
                send_error_and_close(line, "upstream_setup_timeout", "Gemini Live setup timed out").await;
                return None;
            }
            heard = line.heard() => {
                match heard {
                    Some(Heard::Text(raw)) => match kind_of(&raw).as_deref() {
                        Some("cancel") => {
                            let _ = line.tell(Told::Close(ENDED_WELL, String::new())).await;
                            return None;
                        }
                        Some("end") => early.end(),
                        _ => {}
                    },
                    Some(Heard::Bytes(pcm)) => early.keep(pcm),
                    None => return None,
                }
            }
            from_gemini = down.next() => {
                match from_gemini {
                    Some(Ok(msg)) => {
                        let Some(parsed) = decode_upstream_json(msg) else { continue };
                        match parsed {
                            Ok(val) if val.get("setupComplete").is_some() => return Some(early),
                            Ok(val) if val.get("error").is_some() => {
                                send_error_and_close(
                                    line,
                                    "upstream_setup_failed",
                                    "Gemini Live rejected setup",
                                )
                                .await;
                                return None;
                            }
                            Ok(_) => continue,
                            Err(()) => {
                                send_error_and_close(
                                    line,
                                    "upstream_setup_failed",
                                    "Gemini Live closed during setup",
                                )
                                .await;
                                return None;
                            }
                        }
                    }
                    Some(Err(_)) | None => {
                        send_error_and_close(
                            line,
                            "upstream_setup_failed",
                            "Gemini Live disconnected during setup",
                        )
                        .await;
                        return None;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "live_tests.rs"]
mod tests;
