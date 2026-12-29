use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use clarp_kernel::live_call;
use clarp_kernel::live_session::{self as rules, Session};
use clarp_kernel::python;
use clarp_kernel::rings::{self, Joined};
use futures_util::{FutureExt, SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{Error, Message};

use crate::calls::{caller, tools, transcript};
use crate::edge::{App, Principal};
use crate::ids;
use crate::line::{ENDED_WELL, Heard, Line, Socket, Told};

use super::{
    PhoneAudioAppend, ReadOnlyHoldBook, Running, Said, ToTell, VOICE_ENDS_WITHIN,
    VOICE_OPENS_WITHIN, VOICE_URL, VoiceAudioDelta, decode_b64_into, drain,
    encode_phone_audio_append, encode_voice_audio_delta, valid_b64_pcm, valid_phone_audio,
};

// ---- the socket of a call --------------------------------------------------------------

/// The voice's end of a call.
pub(crate) type Voice =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// Reaches the voice with the owner's key. `None`: it could not be reached.
pub(crate) async fn dial(app: &App, key: &str) -> Option<Voice> {
    dial_live(app, key).await.ok()
}

pub(crate) async fn dial_live(app: &App, key: &str) -> Result<Voice, Error> {
    let address = match app.config.live_endpoint.as_str() {
        "" => VOICE_URL,
        stand_in => stand_in,
    };
    dial_at(address, key).await
}

pub(crate) async fn dial_at(address: &str, key: &str) -> Result<Voice, Error> {
    let mut request = address.into_client_request()?;
    let mut token: axum::http::HeaderValue = format!("Bearer {key}")
        .parse()
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    token.set_sensitive(true);
    request.headers_mut().insert("Authorization", token);
    let trust = crate::connector::trust_of_the_web();
    let dial = tokio_tungstenite::connect_async_tls_with_config(request, None, true, trust);
    tokio::time::timeout(VOICE_OPENS_WITHIN, dial)
        .await
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))?
        .map(|(voice, _)| voice)
}

/// What a phone is told on the socket of a call: without a blank, as the Python Host writes
/// it there.
fn written(said: &Value) -> Told {
    Told::Text(python::compact_ascii(said))
}

/// The refusal of a socket that is not opened: one form, with the code and no `ok`.
fn refused(status: StatusCode, code: &str) -> Response {
    let mut response = (status, Json(json!({ "error": code }))).into_response();
    let close = axum::http::HeaderValue::from_static("close");
    response
        .headers_mut()
        .insert(axum::http::header::CONNECTION, close);
    response
}

/// `GET /calls/ring/live`: the socket of a live call. A paired phone with all rights opens
/// it, one at a time, and says its join first: the grant of its answer, which is held
/// against the ring and used up before the voice is reached.
pub(super) async fn socket(
    State(app): State<App>,
    Extension(principal): Extension<Principal>,
    socket: Socket,
) -> Response {
    if !socket.asked() {
        return refused(StatusCode::UPGRADE_REQUIRED, "live_websocket_required");
    }
    let Ok(caller) = caller(&principal) else {
        return refused(StatusCode::UNAUTHORIZED, "live_auth");
    };
    let paired = caller.starts_with("device_") && app.fleet.directory().can_receive(&caller);
    if !paired {
        return refused(StatusCode::FORBIDDEN, "live_auth");
    }
    let desk = app.calls.clone();
    // One phone holds one live call's socket: a second is never put in the first one's place.
    if !desk.claim_voice(&app, &caller).await {
        return refused(StatusCode::CONFLICT, "live_owner_conflict");
    }
    let held = Held {
        app: app.clone(),
        principal: caller.clone(),
    };
    socket.open(move |line| async move {
        carried(&app, line, &caller, held).await;
    })
}

/// A phone's hold on the socket of a live call: let go of when the socket is done with,
/// however that comes about, also where it was never opened.
struct Held {
    app: App,
    principal: String,
}

impl Drop for Held {
    fn drop(&mut self) {
        let (app, principal) = (self.app.clone(), std::mem::take(&mut self.principal));
        tokio::spawn(async move { app.calls.release_voice(&principal).await });
    }
}

/// What a phone is told when its join is refused: the names it claimed, where they are well
/// made, and the code.
fn join_refused(event: &Value, code: &str) -> Value {
    let mut said = json!({ "type": "agent_live.error" });
    if let (Some(said), Value::Object(claimed)) = (said.as_object_mut(), rings::claimed(event)) {
        said.extend(claimed);
    }
    said["code"] = json!(code);
    said["message"] = json!(code);
    said["retryable"] = json!(false);
    said
}

/// The time a session counts by.
fn seconds(since: Instant) -> f64 {
    since.elapsed().as_secs_f64()
}

/// Tells the phone something. `false`: it took nothing for that long, and is gone. A phone
/// that left the network says nothing of it, its socket fills up, and what is told it then
/// waits for ever, with the call and the phone's one place for a call.
async fn phone_takes(line: &Line, said: Told, within: Duration) -> bool {
    tokio::time::timeout(within, line.tell(said)).await.is_ok()
}

/// Tells the voice something: `None` when it could not be. One that takes nothing for that
/// long is let go of, and `deaf` says so: its socket says no more of its end.
async fn voice_takes(
    voice: &mut Option<Voice>,
    said: String,
    within: Duration,
    deaf: &mut bool,
) -> Option<()> {
    let sent = voice.as_mut()?.send(Message::Text(said.into()));
    match tokio::time::timeout(within, sent).await {
        Ok(sent) => sent.ok(),
        Err(_) => {
            *voice = None;
            *deaf = true;
            None
        }
    }
}

/// Carries one call on its socket: the join, then the session until it is over.
async fn carried(app: &App, mut line: Line, principal: &str, held: Held) {
    let desk = app.calls.clone();
    let idle = Duration::from_millis(app.config.phone_idle_ms);
    // The join: the first thing said, within its time, and a text.
    let join_within = Duration::from_secs_f64(rules::JOIN_WITHIN_S);
    let first = tokio::time::timeout(join_within, line.heard()).await;
    let event: Result<Value, &'static str> = match first {
        Ok(Some(Heard::Text(text))) => {
            serde_json::from_str(&text).map_err(|_| "live_owner_conflict")
        }
        _ => Err("live_join_expired"),
    };
    let joined = match &event {
        Err(code) => Err((*code, Value::Null)),
        Ok(event) => {
            let joined = desk.rings_light(app, |rings, _, with, (out, _)| {
                rings.join(principal, event, &with.world, with.at.now_ms, out)
            });
            match joined.await {
                Ok(Ok(joined)) => Ok(joined),
                Ok(Err(code)) => Err((code, event.clone())),
                Err(_) => Err(("live_unavailable", event.clone())),
            }
        }
    };
    let joined = match joined {
        Ok(joined) => joined,
        Err((code, event)) => {
            let told = phone_takes(&line, written(&join_refused(&event, code)), idle).await;
            if told {
                phone_takes(&line, Told::Close(ENDED_WELL, String::new()), idle).await;
            }
            return;
        }
    };
    let mut held = Some(held);
    if session(app, &mut line, joined, &mut held).await {
        phone_takes(&line, Told::Close(ENDED_WELL, String::new()), idle).await;
    }
}

/// The user's sound that came before the call ended and was not looked at yet, as it is written
/// to the voice.
fn left_of(line: &mut Line) -> Vec<String> {
    let mut left = Vec::new();
    while let Some(Some(heard)) = line.heard().now_or_never() {
        if let Heard::Text(text) = heard
            && let Ok(frame) = serde_json::from_str::<PhoneAudioAppend<'_>>(&text)
            && frame.kind == "session.input_audio.append"
            && let Some(audio) = frame.audio
            && valid_b64_pcm(audio)
        {
            left.push(encode_phone_audio_append(audio));
        }
    }
    left
}

/// One session, owned by this one task from the join to its end. `false`: the phone no longer
/// takes what it is told. `held`: the phone's hold on its one live call, let go of as soon as
/// the user has hung up.
async fn session(app: &App, line: &mut Line, joined: Joined, held: &mut Option<Held>) -> bool {
    let desk = app.calls.clone();
    let began = Instant::now();
    let call_id = joined.call_id.clone();
    let call = (call_id.as_str(), joined.call_epoch);
    let principal = joined.principal.clone();
    let active = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let configured = joined.snapshot["live_tools"].is_object()
        && joined.snapshot["live_tools"]["from"] == joined.snapshot["agent"]["session"]
        && joined.principal != joined.snapshot["agent"]["session"]
        && !joined.principal.is_empty();
    let (reconciled, mut confirmations) = mpsc::unbounded_channel();
    let (replay, mut replays) = mpsc::unbounded_channel();
    let (pacing, mut pacing_events) = mpsc::unbounded_channel();
    let mut worker = configured.then(|| tools::Worker {
        app: app.clone(),
        call: joined.clone(),
        active: active.clone(),
        team: Default::default(),
        began,
        replay,
        taken: Vec::new(),
        asked: Default::default(),
        answers: Default::default(),
        auto_decided: false,
        pacing,
        reconciled,
    });
    let mut routing = clarp_kernel::live_call::routing::Routing::default();
    let (completed, mut results) = mpsc::unbounded_channel::<(
        tools::Worker,
        clarp_kernel::live_call::routing::Route,
        Option<Vec<Value>>,
    )>();
    let transcript = transcript::Transcript::start(app, &joined);
    let agent_id = joined.agent_id.clone();
    let mut machine = Session::new(joined, &ids::hex(16), seconds(began));
    let (stops, mut stopped) = mpsc::unbounded_channel::<String>();
    let (asides, mut new_asides) = mpsc::unbounded_channel::<(String, String, Option<String>)>();
    // What the agent came to think of beside the call, said in its pauses.
    let mut afterthoughts = live_call::answers::Answers::default();
    let words = std::sync::Arc::<super::Words>::default();
    let sound = desk.sound_of(&call_id, app.clock.now_ms());
    let (is_over, over) = watch::channel(false);
    // Register the running session and dial the voice endpoint concurrently.
    let key = app.ears.key("openai");
    let (_, mut voice) = tokio::join!(
        desk.began(
            &call_id,
            Running {
                agent_id,
                stops,
                over,
                active: active.clone(),
                asides,
                words: words.clone(),
            },
        ),
        async {
            match &key {
                Some(key) => dial(app, key).await,
                None => None,
            }
        }
    );
    let mut told = ToTell::default();
    let reached = (key.is_some(), voice.is_some());
    let host_id = app.server_id.clone();
    let started = desk.step_with_gen(app, call, |book| {
        machine.start(reached, &host_id, book, &mut told)
    });
    let mut last_verified_gen = match started.await {
        Ok((_, generation)) => generation,
        Err(_) => {
            told.said.push(Said::PhoneOver);
            0
        }
    };
    let mut phone_forwarding = false;
    let mut tick = tokio::time::interval(Duration::from_secs_f64(rules::TICK_S));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let idle = Duration::from_millis(app.config.phone_idle_ms);
    let mut phone_spoke = Instant::now();
    let mut signs_seen = line.signs_of_life();
    let (found, mut discoveries) = mpsc::channel(1);
    let mut polling = false;
    let mut last_poll = 0.0;
    let mut last_user = f64::NEG_INFINITY;
    // The kinds of event of the voice no part of this Host reads, said once a call.
    let mut unread: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut last_output = f64::NEG_INFINITY;
    let mut audible_scratch: Vec<u8> = Vec::new();
    // Which side took nothing of what it was told for as long as a silent phone is waited for.
    let (mut phone_deaf, mut voice_deaf) = (false, false);
    loop {
        // What the step before this told is said now, in its order, the books let go of.
        for said in std::mem::take(&mut told.said) {
            match said {
                Said::Phone(said) => {
                    // The user hung up, or their phone was lost. Nothing is done for this call
                    // any more, and the phone may make another; but what the user was saying is
                    // kept before anybody is told that the call is over.
                    if said["type"] == "agent_live.closed"
                        && phone_forwarding
                        && !told.voice_gone
                        && live_call::CLOSE_REASONS.contains(&machine.reason())
                        && let Some(mut voice) = voice.take()
                    {
                        active.store(false, Ordering::Release);
                        drop(held.take());
                        let left = left_of(line);
                        drain::drain(&mut voice, left, drain::WITHIN, |delta| {
                            words.add("User", delta);
                            if let Some(transcript) = &transcript {
                                let said = json!({"role":"user","text":delta});
                                transcript.add("text", said, app.clock.now_ms());
                            }
                        })
                        .await;
                    }
                    phone_deaf = phone_deaf || !phone_takes(line, written(&said), idle).await;
                }
                Said::PhoneRaw(raw) => {
                    phone_deaf = phone_deaf || !phone_takes(line, Told::Text(raw), idle).await;
                }
                Said::Voice(said) => {
                    let said = python::dumps_ascii(&said);
                    let sent = voice_takes(&mut voice, said, idle, &mut voice_deaf).await;
                    told.voice_gone |= sent.is_none();
                }
                Said::VoiceRaw(raw) => {
                    let sent = voice_takes(&mut voice, raw, idle, &mut voice_deaf).await;
                    told.voice_gone |= sent.is_none();
                }
                Said::VoiceOver => {
                    if let Some(mut voice) = voice.take() {
                        let bye = async {
                            let _ = voice
                                .send(Message::Text(r#"{"type": "session.close"}"#.into()))
                                .await;
                            let _ = voice.close(None).await;
                        };
                        let _ = tokio::time::timeout(VOICE_ENDS_WITHIN, bye).await;
                    }
                }
                Said::PhoneOver => {}
            }
        }
        if machine.is_over() {
            break;
        }
        if phone_deaf || voice_deaf {
            let gone = desk.step(app, call, |book| {
                if phone_deaf {
                    machine.phone_gone(book, &mut told);
                } else {
                    machine.voice_gone(book, &mut told);
                }
            });
            let ended = gone.await;
            if ended.is_err() && !machine.is_over() {
                break;
            }
            continue;
        }
        let now = seconds(began);
        if let (Some(owned), Some(key)) = (&worker, &key)
            && let Some(route) = routing.begin(&owned.call.snapshot, now, || {
                tools::time(app.clock.now_ms())
            })
            && let Some(mut owned) = worker.take()
        {
            let completed = completed.clone();
            let key = key.clone();
            tokio::spawn(async move {
                let receipts = owned.route(&key, &route).await;
                let _ = completed.send((owned, route, receipts));
            });
        }
        if let Some(owned) = worker.as_mut() {
            if !polling && !owned.asked.is_empty() && now - last_poll >= 2.0 {
                polling = true;
                last_poll = now;
                let (app, ids, found) = (app.clone(), owned.asked.clone(), found.clone());
                tokio::spawn(async move {
                    let rows = crate::oracle::live_rows(&app, &ids)
                        .await
                        .unwrap_or_default();
                    let _ = found.send(rows).await;
                });
            }
            if let Some(append) = owned.answers.due(now, last_user, last_output) {
                let sent = if machine.accepts_tool_note()
                    && owned.current().await
                    && voice.is_some()
                {
                    let msg = json!({"type":format!("session.{}.append",append.channel),"content":append.text,"delegation_id":Value::Null});
                    voice_takes(&mut voice, python::dumps_ascii(&msg), idle, &mut voice_deaf)
                        .await
                        .map(|()| true)
                } else {
                    Some(false)
                };
                if owned.answers.delivered(&append, sent, seconds(began))
                    && owned.current().await
                    && crate::oracle::acknowledge_live(app, &append.id, &principal)
                        .await
                        .unwrap_or(false)
                {
                    owned.answers.acknowledged(&append.id);
                }
            }
        }
        if let Some(append) = afterthoughts.due(now, last_user, last_output) {
            let sent = if machine.accepts_tool_note() && voice.is_some() {
                let msg = json!({"type":format!("session.{}.append",append.channel),"content":append.text,"delegation_id":Value::Null});
                voice_takes(&mut voice, python::dumps_ascii(&msg), idle, &mut voice_deaf)
                    .await
                    .map(|()| true)
            } else {
                Some(false)
            };
            afterthoughts.delivered(&append, sent, seconds(began));
            if sent == Some(true) && afterthoughts.given(&append.id) {
                sound.handed(&append.id, app.clock.now_ms());
            }
        }
        let from_voice = async {
            match voice.as_mut() {
                Some(voice) => voice.next().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            // A request ended the call on its ring: that is why the session is over.
            Some(reason) = stopped.recv() => machine.stopped(&mut told, &reason),
            Some((id, text, lang)) = new_asides.recv() => {
                // Who spoke last is only followed while something waits for a pause.
                if !configured && !afterthoughts.waits() {
                    (last_user, last_output) = (seconds(began), seconds(began));
                }
                if afterthoughts.queue_aside(&id, &text, lang.as_deref()).is_err() {
                    eprintln!("agentLiveAfterthoughtNotSaid id={id}");
                }
            }
            Some((msg,done))=replays.recv()=> {
                let sent=if machine.accepts_tool_note() && active.load(std::sync::atomic::Ordering::Acquire) && voice.is_some() {
                    voice_takes(&mut voice,python::dumps_ascii(&msg),idle,&mut voice_deaf).await.map(|()|true)
                }else{Some(false)};
                let _=done.send(sent);
            }
            Some((event,detail))=pacing_events.recv()=> {
                if let Some(t)=&transcript {t.add("pacing",json!({"event":event,"detail":detail}),app.clock.now_ms());}
            }
            Some(note)=confirmations.recv()=> {
                if machine.accepts_tool_note() && active.load(std::sync::atomic::Ordering::Acquire) {
                    told.said.push(Said::Voice(json!({"type":"session.thinking.append","content":note,"delegation_id":Value::Null})));
                }
            }
            Some(rows)=discoveries.recv(), if worker.is_some()=>{
                polling=false;
                if let Some(owned)=worker.as_mut() && owned.current().await{owned.adopt(rows);}
            }
            Some((owned,route,results))=results.recv()=>{
                routing.taken=owned.taken.clone();
                let failed=results.is_none();let receipts=results.unwrap_or_default();
                if let Some(transcript)=&transcript {
                    for r in &receipts {transcript.add("receipt",json!({"receipt":r}),app.clock.now_ms());}
                }
                let notes=routing.finish(route,&receipts,failed);
                if machine.accepts_tool_note() && owned.current().await {
                    for (kind,text) in notes {told.said.push(Said::Voice(json!({"type":format!("session.{kind}.append"),"content":text,"delegation_id":Value::Null})));}
                }
                worker=Some(owned);
            }
            said = from_voice => {
                let raw_text = match said {
                    Some(Ok(Message::Text(text))) => Some(text),
                    Some(Ok(Message::Close(_)) | Err(_)) | None => {
                        voice = None;
                        told.voice_gone = true;
                        let gone = desk.step(app, call, |book| machine.voice_gone(book, &mut told));
                        let _ = gone.await;
                        continue;
                    }
                    Some(Ok(_)) => None,
                };
                if let Some(text) = raw_text {
                    let steady = machine.accepts_tool_note()
                        && !told.voice_gone
                        && active.load(Ordering::Acquire)
                        && desk.rings_generation() == last_verified_gen;
                    // Zero-DOM steady-state fast path for 50/sec output audio delta frames.
                    if steady
                        && text.as_str().contains("\"session.output_audio.delta\"")
                        && let Ok(frame) = serde_json::from_str::<VoiceAudioDelta<'_>>(text.as_str())
                        && frame.kind == "session.output_audio.delta"
                        && let Some(piece) = frame.delta
                    {
                        if (configured || afterthoughts.waits() || sound.awaits_the_voice())
                            && decode_b64_into(piece, &mut audible_scratch)
                            && clarp_kernel::oracle::conversation::audible(&audible_scratch)
                        {
                            last_output = seconds(began);
                            sound.voice(app.clock.now_ms());
                        }
                        told.said.push(Said::PhoneRaw(encode_voice_audio_delta(piece)));
                        continue;
                    }
                    let event = serde_json::from_str::<Value>(text.as_str()).ok();
                    if let Some(event) = event.filter(Value::is_object) {
                        // A kind of event nothing here reads (a session's standby, a kind to come)
                        // is passed over, and said once by its type alone.
                        if let Some(kind) = live_call::unread_voice_event(&event)
                            && unread.insert(kind.clone())
                        {
                            eprintln!("agentLiveEventUnread type={kind}");
                        }
                        if configured {
                            routing.observe(&event, seconds(began));
                        }
                        if configured || afterthoughts.waits() || sound.awaits_the_voice() {
                            if event["type"] == "session.input_transcript.delta"
                                && event["delta"]
                                    .as_str()
                                    .is_some_and(|s| !python::strip(s).is_empty())
                            {
                                last_user = seconds(began);
                            }
                            if event["type"] == "session.output_audio.delta"
                                && event["delta"]
                                    .as_str()
                                    .is_some_and(|s| decode_b64_into(s, &mut audible_scratch))
                                && clarp_kernel::oracle::conversation::audible(&audible_scratch)
                            {
                                last_output = seconds(began);
                                sound.voice(app.clock.now_ms());
                            }
                        }
                        if let Some(delta) = event["delta"]
                            .as_str()
                            .filter(|text| !python::strip(text).is_empty())
                        {
                            let role = match event["type"].as_str() {
                                Some("session.input_transcript.delta") => Some("user"),
                                Some("session.output_transcript.delta") => Some("assistant"),
                                _ => None,
                            };
                            match role {
                                Some("user") => sound.user(app.clock.now_ms()),
                                Some(_) => sound.voice(app.clock.now_ms()),
                                None => {}
                            }
                            if let Some(role) = role {
                                words.add(if role == "user" { "User" } else { "Agent" }, delta);
                            }
                            if let (Some(role), Some(transcript)) = (role, &transcript) {
                                transcript.add(
                                    "text",
                                    json!({"role":role,"text":delta}),
                                    app.clock.now_ms(),
                                );
                            }
                        }
                        let kind = event["type"].as_str().unwrap_or("");
                        if steady {
                            match kind {
                                "session.output_audio.delta"
                                | "session.output_audio.interrupted" => {
                                    machine.voice(&event, &mut ReadOnlyHoldBook, &mut told, now);
                                }
                                "session.started"
                                | "session.instructions.appended"
                                | "session.closed"
                                | "error" => {
                                    let said = desk.step_with_gen(app, call, |book| {
                                        machine.voice(&event, book, &mut told, now)
                                    });
                                    if let Ok((_, generation)) = said.await {
                                        last_verified_gen = generation;
                                    }
                                }
                                _ => {}
                            }
                        } else {
                            let said = desk.step_with_gen(app, call, |book| {
                                machine.voice(&event, book, &mut told, now)
                            });
                            if let Ok((_, generation)) = said.await {
                                last_verified_gen = generation;
                            }
                        }
                    }
                }
            }
            heard = tokio::time::timeout_at(phone_spoke + idle, line.heard()) => {
                phone_spoke = Instant::now();
                // A sign of life since the last look: what it said, or its socket's own
                // asking whether the Host is there.
                let signs = line.signs_of_life();
                let alive = signs != signs_seen;
                signs_seen = signs;
                match heard {
                    Ok(Some(Heard::Text(text))) => {
                        let steady = machine.accepts_tool_note()
                            && !told.voice_gone
                            && active.load(Ordering::Acquire)
                            && desk.rings_generation() == last_verified_gen;
                        // Zero-DOM, zero-decode-alloc steady-state fast path for 50/sec mic frames.
                        if steady
                            && phone_forwarding
                            && text.contains("\"session.input_audio.append\"")
                            && let Ok(frame) = serde_json::from_str::<PhoneAudioAppend<'_>>(&text)
                            && frame.kind == "session.input_audio.append"
                            && let Some(audio) = frame.audio
                            && valid_b64_pcm(audio)
                        {
                            told.said.push(Said::VoiceRaw(encode_phone_audio_append(audio)));
                            continue;
                        }
                        let event = serde_json::from_str::<Value>(&text).ok();
                        if let Some(event) = event.filter(Value::is_object) {
                            let kind = event["type"].as_str().unwrap_or("");
                            if steady
                                && (kind == "oracle_v2.interrupt"
                                    || (phone_forwarding
                                        && kind == "session.input_audio.append"
                                        && valid_phone_audio(&event)))
                            {
                                machine.phone(&event, &mut ReadOnlyHoldBook, &mut told, now);
                            } else {
                                let before_voice = told.said.len();
                                let said = desk.step_with_gen(app, call, |book| {
                                    machine.phone(&event, book, &mut told, now)
                                });
                                if let Ok((_, generation)) = said.await {
                                    last_verified_gen = generation;
                                    if !phone_forwarding
                                        && kind == "session.input_audio.append"
                                        && machine.accepts_tool_note()
                                        && told.said[before_voice..]
                                            .iter()
                                            .any(|item| matches!(item, Said::Voice(_)))
                                    {
                                        phone_forwarding = true;
                                    }
                                }
                            }
                        }
                    }
                    Ok(Some(Heard::Bytes(_))) => {}
                    // It said nothing for a while, and was there all the same: a phone whose
                    // microphone is paused asks now and then whether the Host is there.
                    Err(_) if alive => {}
                    // The phone is gone, or it gave no sign of life for too long.
                    Ok(None) | Err(_) => {
                        let gone = desk.step(app, call, |book| machine.phone_gone(book, &mut told));
                        let _ = gone.await;
                    }
                }
            }
            _ = tick.tick() => {
                // What waits of a call that was ended beside the session is taken first.
                if let Ok(reason) = stopped.try_recv() {
                    machine.stopped(&mut told, &reason);
                    continue;
                }
                let paired = app.fleet.directory().can_receive(&principal);
                let steady = paired
                    && phone_forwarding
                    && machine.accepts_tool_note()
                    && !told.voice_gone
                    && active.load(Ordering::Acquire)
                    && desk.rings_generation() == last_verified_gen;
                if steady {
                    machine.tick(true, &mut ReadOnlyHoldBook, &mut told, now);
                } else {
                    let ticked = desk.step_with_gen(app, call, |book| {
                        machine.tick(paired, book, &mut told, now)
                    });
                    if let Ok((_, generation)) = ticked.await {
                        last_verified_gen = generation;
                    }
                }
            }
        }
    }
    active.store(false, std::sync::atomic::Ordering::Release);
    drop(voice);
    if let Some(transcript) = transcript {
        while let Ok((event, detail)) = pacing_events.try_recv() {
            transcript.add(
                "pacing",
                json!({"event":event,"detail":detail}),
                app.clock.now_ms(),
            );
        }
        if let Some(owned) = worker
            && !owned.asked.is_empty()
        {
            let ids = owned.asked.into_iter().collect::<Vec<_>>().join(",");
            transcript.add("pacing",json!({"event":"agentLiveAskDropped","detail":format!("call={call_id} ops={ids} reason=call ended")}),app.clock.now_ms());
        }
        transcript.finish().await;
    }
    desk.ended(&call_id).await;
    let _ = is_over.send(true);
    !phone_deaf
}
