//! What a person does with their app, and what the app does by itself.
use crate::server::{text, write_private, Answer, Server};
use livekit::prelude::*;
use livekit::DisconnectReason;
use pod_org_scribe::flac;
use pod_org_scribe::peer::{self, Peer, Tones};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::time::{interval, sleep, MissedTickBehavior};

/// How often it looks whether something of the other one arrived.
const LOOK: Duration = Duration::from_millis(100);

/// Writes a line. Whoever reads them has the time of each.
fn say(what: &str, more: Value) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    let mut line = Map::new();
    line.insert(
        "at".into(),
        json!(now.unwrap_or_default().as_millis() as u64),
    );
    line.insert("say".into(), json!(what));
    if let Value::Object(more) = more {
        line.extend(more);
    }
    println!("{}", Value::Object(line));
}

/// The call that this device is in.
struct Talk {
    call_id: String,
    media: String,
    peer: Peer,
    events: UnboundedReceiver<RoomEvent>,
    measured: Instant,
    heard: bool,
    seen: bool,
}

impl Talk {
    async fn leave(self) {
        if !self.peer.leave(self.events).await {
            say("hung", json!({"call_id": self.call_id}));
        }
    }
}

/// Another way into a call that this device was cut off from, as the server answered.
struct Way {
    call_id: String,
    media: String,
    answer: Answer,
}

pub struct Person {
    server: Arc<Server>,
    number: u8,
    tones: Tones,
    speech: Option<PathBuf>,
    media_url: Option<String>,
    talk: Option<Talk>,
    /// The calls that ring on this device.
    ringing: HashSet<String>,
    /// The latest that it knows of each call. Something older says nothing.
    revisions: HashMap<String, i64>,
    /// Whether it shows that a call is recorded.
    sign: bool,
    /// Whether it told the server so since it came in.
    told_sign: bool,
    /// Whether it can. An app that cannot does not say that it does.
    signs: bool,
    /// Whether its next call hears nothing of it but words.
    hushed: bool,
    ways: UnboundedSender<Way>,
    new_ways: Option<UnboundedReceiver<Way>>,
}

impl Person {
    pub fn new(
        server: Arc<Server>,
        number: u8,
        tones: Tones,
        speech: Option<PathBuf>,
        media_url: Option<String>,
    ) -> Self {
        let (ways, new_ways) = unbounded_channel();
        Self {
            server,
            number,
            tones,
            speech,
            media_url,
            talk: None,
            ringing: HashSet::new(),
            revisions: HashMap::new(),
            sign: false,
            told_sign: false,
            signs: true,
            hushed: false,
            ways,
            new_ways: Some(new_ways),
        }
    }

    /// Does what it is told until nobody tells it anything any more.
    pub async fn live(mut self) {
        let mut lines = BufReader::new(tokio::io::stdin()).lines();
        let (tell, mut told) = unbounded_channel();
        let mut tell = Some(tell);
        let mut ways = self.new_ways.take().expect("it lives once");
        let mut look = interval(LOOK);
        look.set_missed_tick_behavior(MissedTickBehavior::Skip);
        say("here", json!({"user_id": self.server.me()}));
        loop {
            let happens = async {
                match &mut self.talk {
                    Some(talk) => talk.events.recv().await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                line = lines.next_line() => {
                    let Ok(Some(line)) = line else { return };
                    let order: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
                    match order["do"].as_str() {
                        Some("quit") => {
                            self.leave().await;
                            say("done", json!({"do": "quit"}));
                            return;
                        }
                        Some("listen") => {
                            if let Some(tell) = tell.take() {
                                tokio::spawn(Arc::clone(&self.server).listen(tell));
                            }
                        }
                        _ => self.obey(&order).await,
                    }
                }
                Some(event) = told.recv() => match event {
                    Some((name, event)) if name == "call_updated" => self.hear(&event).await,
                    Some((name, event)) => say("event", json!({"event": name, "data": event})),
                    None => self.look_at_calls().await,
                },
                event = happens => self.happened(event).await,
                Some(way) = ways.recv() => {
                    let Way { call_id, media, answer } = way;
                    self.enter(&call_id, &media, answer).await;
                }
                _ = look.tick() => self.look(),
            }
        }
    }

    async fn obey(&mut self, order: &Value) {
        let what = text(&order["do"]);
        let done = match self.act(&what, order).await {
            Ok(Value::Object(mut done)) => {
                done.insert("do".into(), json!(what));
                Value::Object(done)
            }
            Ok(_) => json!({"do": what}),
            Err(why) => return say("error", json!({"do": what, "why": why})),
        };
        say("done", done);
    }

    async fn act(&mut self, what: &str, order: &Value) -> Result<Value, String> {
        let on = order["on"].as_bool().unwrap_or(true);
        let call_id = match order["call_id"].as_str() {
            Some(id) => id.to_string(),
            None => self
                .talk
                .as_ref()
                .map_or_else(String::new, |talk| talk.call_id.clone()),
        };
        let path = format!("/v1/calls/{call_id}/{what}");
        match what {
            "sign_in" => {
                let mut with = order.clone();
                if let Some(with) = with.as_object_mut() {
                    with.remove("do");
                }
                let answer = self.server.sign_in(&with).await?;
                let device = self.server.session().map(|now| now.device_id);
                Ok(json!({
                    "status": answer.status,
                    "error": answer.body["error"],
                    "user_id": self.server.me(),
                    "device_id": device,
                    "private_from_ms": answer.body["private_from_ms"],
                }))
            }
            "request" => {
                let path = text(&order["path"]);
                let method = order["method"].as_str().unwrap_or("GET");
                let mut answer = self.server.ask(method, &path, &order["body"]).await?;
                if answer.body["join"].is_object() {
                    answer.body["join"]["token"] = json!("(not told)");
                }
                Ok(json!({"path": path, "status": answer.status, "body": answer.body}))
            }
            "download" => {
                let path = text(&order["path"]);
                let file = self.server.fetch("GET", &path, &Value::Null).await?;
                write_private(Path::new(&text(&order["file"])), &file.bytes)?;
                Ok(json!({
                    "path": path,
                    "status": file.status,
                    "kind": file.kind,
                    "bytes": file.bytes.len(),
                }))
            }
            "call" => {
                let media = text(&order["media"]);
                let nonce = format!("{:?}", Instant::now());
                let nonce = order["client_nonce"].as_str().unwrap_or(&nonce).to_string();
                let body = json!({"media": media, "client_nonce": nonce.replace(' ', "")});
                let path = format!("/v1/rooms/{}/calls", text(&order["room_id"]));
                let answer = self.server.post(&path, body).await?;
                let call_id = text(&answer.body["call"]["call_id"]);
                Ok(self.enter(&call_id, &media, answer).await)
            }
            "answer" | "join" => {
                self.ringing.remove(&call_id);
                let answer = self.server.post(&path, json!({})).await?;
                let media = text(&answer.body["call"]["media"]);
                Ok(self.enter(&call_id, &media, answer).await)
            }
            "decline" | "cancel" | "end" | "consent" => {
                let mut body = order.clone();
                if let Some(body) = body.as_object_mut() {
                    body.remove("do");
                    body.remove("call_id");
                }
                let answer = self.server.post(&path, body).await?;
                if answer.is_ok() {
                    self.hear(&answer.body["call"]).await;
                }
                Ok(json!({
                    "status": answer.status,
                    "error": answer.body["error"],
                    "call": answer.body["call"],
                }))
            }
            "signs" => {
                self.signs = on;
                Ok(Value::Null)
            }
            "hush" => {
                self.hushed = on;
                Ok(Value::Null)
            }
            "speak" => {
                let line = text(&order["line"]);
                let dir = self.speech.as_ref().ok_or("it has nothing to say")?;
                let words = flac::read(&dir.join(format!("{line}.flac")));
                let words = words.map_err(|err| format!("{line}: {err}"))?;
                self.talk()?.peer.say(&words);
                Ok(json!({"line": line, "ms": words.len() / 16}))
            }
            "mute" => {
                self.talk()?.peer.mute(on);
                Ok(json!({"on": on}))
            }
            "camera" => {
                self.talk()?.peer.camera(on).await?;
                Ok(json!({"on": on}))
            }
            "measure" => {
                let talk = self.talk()?;
                let since = std::mem::replace(&mut talk.measured, Instant::now());
                let arrived = talk.peer.arrived();
                let sent = talk.peer.sent();
                let packets = talk.peer.packets().await;
                let senders: Map<String, Value> = arrived
                    .senders
                    .iter()
                    .map(|(whose, numbers)| (whose.to_string(), json!(numbers)))
                    .collect();
                Ok(json!({
                    "ms": since.elapsed().as_millis() as u64,
                    "sounds": arrived.sounds,
                    "theirs": arrived.theirs,
                    "own": arrived.own,
                    "pictures": arrived.pictures,
                    "unclear": arrived.unclear,
                    "senders": senders,
                    "backwards": arrived.backwards,
                    "sent_sounds": sent.sounds,
                    "sent_pictures": sent.pictures,
                    "sent_packets": packets,
                }))
            }
            "path" => {
                let paths = self.talk()?.peer.paths().await;
                let paths = paths.ok_or("it is not connected")?;
                let said = |way: peer::Path| {
                    json!({
                        "kind": way.kind,
                        "protocol": way.protocol,
                        "dtls": way.dtls,
                        "cipher": way.cipher,
                    })
                };
                Ok(json!({"sends": said(paths.sends), "gets": said(paths.gets)}))
            }
            "leave" => {
                self.leave().await;
                Ok(Value::Null)
            }
            "lose" => {
                let path = format!("/v1/calls/{call_id}/join");
                let answer = self.server.post(&path, json!({})).await?;
                let way = answer.body["join"].to_string();
                write_private(Path::new(&text(&order["file"])), way.as_bytes())?;
                Ok(json!({"status": answer.status}))
            }
            "break_in" => {
                let way = std::fs::read(text(&order["file"])).map_err(|err| err.to_string())?;
                let way: Value = serde_json::from_slice(&way).map_err(|err| err.to_string())?;
                let answer = Answer {
                    status: 200,
                    body: json!({"join": way}),
                };
                Ok(self.enter("somebody else's", "audio", answer).await)
            }
            _ => Err("nobody taught it that".to_string()),
        }
    }

    fn talk(&mut self) -> Result<&mut Talk, String> {
        self.talk
            .as_mut()
            .ok_or_else(|| "it is in no call".to_string())
    }

    async fn leave(&mut self) {
        if let Some(talk) = self.talk.take() {
            let call_id = talk.call_id.clone();
            talk.leave().await;
            say("left", json!({"call_id": call_id}));
        }
        self.show_sign(false);
    }

    /// Goes into the call if the answer has a way in, and says how that went.
    async fn enter(&mut self, call_id: &str, media: &str, answer: Answer) -> Value {
        let call = answer.body["call"].clone();
        let mut said = json!({
            "status": answer.status,
            "error": answer.body["error"],
            "crossed": answer.body["crossed"],
            "call": call,
            "call_id": call_id,
        });
        let way = &answer.body["join"];
        let (Some(url), Some(token)) = (way["url"].as_str(), way["token"].as_str()) else {
            if !answer.is_ok() {
                say(
                    "refused",
                    json!({"call_id": call_id, "status": answer.status, "code": answer.code()}),
                );
            }
            return said;
        };
        if let Some(before) = self.talk.take() {
            before.leave().await;
        }
        self.told_sign = false;
        let url = self.media_url.as_deref().unwrap_or(url);
        let tones = if self.hushed {
            Tones {
                own: None,
                noise: 0.0,
                ..self.tones
            }
        } else {
            self.tones
        };
        match Peer::join(url, token, self.number, tones).await {
            Ok((peer, events)) => {
                let mut talk = Talk {
                    call_id: call_id.to_string(),
                    media: media.to_string(),
                    peer,
                    events,
                    measured: Instant::now(),
                    heard: false,
                    seen: false,
                };
                let pictures = if media == "video" {
                    talk.peer.camera(true).await
                } else {
                    Ok(())
                };
                if let Err(why) = pictures {
                    say("error", json!({"do": "camera", "why": why}));
                }
                let there = talk.peer.room().remote_participants();
                let there: Vec<String> = there.keys().map(|who| who.to_string()).collect();
                self.talk = Some(talk);
                said["joined"] = json!(true);
                say("joined", json!({"call_id": call_id, "there": there}));
                if call.is_object() {
                    self.hear(&call).await;
                }
            }
            Err(why) => {
                said["joined"] = json!(false);
                say("not_let_in", json!({"call_id": call_id, "why": why}));
            }
        }
        said
    }

    /// What the server says of a call, in an event or in an answer.
    async fn hear(&mut self, call: &Value) {
        let (id, state) = (text(&call["call_id"]), text(&call["state"]));
        let revision = call["revision"].as_i64().unwrap_or_default();
        let known = self.revisions.entry(id.clone()).or_default();
        if revision <= *known {
            return;
        }
        *known = revision;
        let transcript = text(&call["transcript_state"]);
        say(
            "state",
            json!({
                "call_id": id,
                "room_id": call["room_id"],
                "state": state,
                "media": call["media"],
                "transcript_state": transcript,
                "revision": revision,
            }),
        );
        let rings = state == "ringing" && call["caller_user_id"] != self.server.me();
        if rings && self.ringing.insert(id.clone()) {
            say(
                "ring",
                json!({"call_id": id, "room_id": call["room_id"], "media": call["media"]}),
            );
        }
        if !rings && self.ringing.remove(&id) {
            say("ring_over", json!({"call_id": id, "state": state}));
        }
        if self.talk.as_ref().is_none_or(|talk| talk.call_id != id) {
            return;
        }
        if !matches!(state.as_str(), "ringing" | "connecting" | "active") {
            return self.leave().await;
        }
        let is_on = matches!(transcript.as_str(), "waiting" | "recording");
        self.show_sign(is_on && self.signs);
        if self.sign && !self.told_sign {
            self.told_sign = true;
            let path = format!("/v1/calls/{id}/sign");
            match self.server.post(&path, json!({"shown": true})).await {
                Ok(answer) if answer.is_ok() => {}
                Ok(answer) => say("error", json!({"do": "sign", "why": answer.code()})),
                Err(why) => say("error", json!({"do": "sign", "why": why})),
            }
        }
        if !is_on {
            self.told_sign = false;
        }
    }

    fn show_sign(&mut self, on: bool) {
        if std::mem::replace(&mut self.sign, on) != on {
            say("sign", json!({"shown": on}));
        }
    }

    /// What an app does that was not listening for a while: it reads which calls there are.
    async fn look_at_calls(&mut self) {
        say("listening", Value::Null);
        let Ok(answer) = self.server.ask("GET", "/v1/dms", &Value::Null).await else {
            return;
        };
        let mut there = HashSet::new();
        for dm in answer.body["dms"].as_array().into_iter().flatten() {
            let call = &dm["active_call"];
            if call.is_object() {
                there.insert(text(&call["call_id"]));
                self.hear(call).await;
            }
        }
        // One that is not there any more ended meanwhile, and no event may ever say so.
        let mine = self.talk.as_ref().map(|talk| talk.call_id.clone());
        let known: Vec<String> = self.ringing.iter().cloned().chain(mine).collect();
        for id in known.into_iter().filter(|id| !there.contains(id)) {
            let path = format!("/v1/calls/{id}");
            if let Ok(answer) = self.server.ask("GET", &path, &Value::Null).await {
                if answer.is_ok() {
                    self.hear(&answer.body["call"]).await;
                }
            }
        }
    }

    /// Something at the media server.
    async fn happened(&mut self, event: Option<RoomEvent>) {
        let who = |person: &RemoteParticipant| person.identity().to_string();
        let kind = |source: TrackSource| match source {
            TrackSource::Microphone => "audio",
            TrackSource::Camera => "video",
            _ => "other",
        };
        let track = |what: &str, person: String, source| {
            say(
                "track",
                json!({"what": what, "who": person, "kind": kind(source)}),
            );
        };
        match event {
            Some(RoomEvent::ParticipantConnected(person)) => {
                say(
                    "person",
                    json!({"who": who(&person), "name": person.name(), "there": true}),
                );
            }
            Some(RoomEvent::ParticipantDisconnected(person)) => {
                say(
                    "person",
                    json!({"who": who(&person), "name": person.name(), "there": false}),
                );
            }
            Some(RoomEvent::TrackSubscribed {
                track: sent,
                publication,
                participant,
            }) => {
                if let Some(talk) = &mut self.talk {
                    talk.peer.attend(&sent);
                }
                track("on", who(&participant), publication.source());
                // It may have been muted before anybody here heard it.
                if publication.is_muted() {
                    track("muted", who(&participant), publication.source());
                }
            }
            Some(RoomEvent::TrackUnsubscribed {
                track: gone,
                publication,
                participant,
            }) => {
                if let Some(talk) = &mut self.talk {
                    talk.peer.ignore(&gone);
                }
                track("off", who(&participant), publication.source());
            }
            Some(RoomEvent::TrackMuted {
                participant: Participant::Remote(participant),
                publication,
            }) => track("muted", who(&participant), publication.source()),
            Some(RoomEvent::TrackUnmuted {
                participant: Participant::Remote(participant),
                publication,
            }) => track("unmuted", who(&participant), publication.source()),
            Some(RoomEvent::ConnectionQualityChanged {
                quality,
                participant: Participant::Remote(participant),
            }) => {
                let quality = format!("{quality:?}").to_lowercase();
                say(
                    "quality",
                    json!({"who": who(&participant), "quality": quality}),
                );
            }
            Some(RoomEvent::Reconnecting) => say("reconnecting", Value::Null),
            Some(RoomEvent::Reconnected) => say("reconnected", Value::Null),
            Some(RoomEvent::Disconnected { reason }) => self.cut_off(reason).await,
            None => self.leave().await,
            Some(_) => {}
        }
    }

    async fn cut_off(&mut self, reason: DisconnectReason) {
        let Some(talk) = self.talk.take() else {
            return;
        };
        let (call_id, media) = (talk.call_id.clone(), talk.media.clone());
        say(
            "cut_off",
            json!({"call_id": call_id, "reason": reason.as_str_name()}),
        );
        talk.leave().await;
        match reason {
            // Somebody else came in under its name. It did not connect again itself.
            DisconnectReason::DuplicateIdentity => {
                say("replaced", json!({"call_id": call_id}));
                let path = format!("/v1/calls/{call_id}/end");
                let answer = self.server.post(&path, json!({"reason": "replaced"})).await;
                if let Ok(answer) = answer.as_ref().map(|answer| &answer.body["call"]) {
                    self.hear(answer).await;
                }
            }
            // It was put out, and the server says why.
            DisconnectReason::ParticipantRemoved
            | DisconnectReason::RoomDeleted
            | DisconnectReason::RoomClosed => {}
            _ => self.come_back(call_id, media),
        }
        self.show_sign(false);
    }

    /// Asks for another way in until there is one, or the server says that there is none.
    fn come_back(&self, call_id: String, media: String) {
        let (server, ways) = (Arc::clone(&self.server), self.ways.clone());
        tokio::spawn(async move {
            loop {
                let path = format!("/v1/calls/{call_id}/join");
                match server.post(&path, json!({})).await {
                    Ok(answer) if answer.status < 500 => {
                        let _ = ways.send(Way {
                            call_id,
                            media,
                            answer,
                        });
                        return;
                    }
                    _ => sleep(Duration::from_secs(1)).await,
                }
            }
        });
    }

    /// Says when something of the other one arrives for the first time.
    fn look(&mut self) {
        let Some(talk) = &mut self.talk else {
            return;
        };
        let (hears, sees) = talk.peer.notices();
        if hears && !std::mem::replace(&mut talk.heard, true) {
            say("audio", json!({"call_id": talk.call_id}));
        }
        if sees && !std::mem::replace(&mut talk.seen, true) {
            say("video", json!({"call_id": talk.call_id}));
        }
    }
}
