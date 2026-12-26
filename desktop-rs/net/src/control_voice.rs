//! Duplex PCM for Oracle and user-initiated live agent calls.
use crate::{
    control::Channel,
    terminal::{Terminal, upgrade_ws},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;
use url::Url;

// i18n: Calls page, error: the call could not start, or its connection broke
fn failed() -> String {
    clarp_core::tr!("The voice connection failed. Try again.")
}

// i18n: Calls page, error: the agent could not take the call
fn refused() -> String {
    clarp_core::tr!("The agent could not answer.")
}

async fn send(ws: &mut Terminal, v: Value) -> Result<(), String> {
    ws.send(Message::Text(v.to_string().into()))
        .await
        .map_err(|_| failed())
}

async fn receive(ws: &mut Terminal) -> Result<Value, String> {
    loop {
        match ws.next().await {
            Some(Ok(Message::Text(s))) => {
                return serde_json::from_str(&s).map_err(|_| failed());
            }
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
            _ => return Err(failed()),
        }
    }
}

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Default, Clone)]
pub struct AudioControl {
    held: Arc<AtomicBool>,
    muted: Arc<AtomicBool>,
    silent: Arc<AtomicBool>,
    meter: Arc<std::sync::Mutex<Meter>>,
}

impl AudioControl {
    pub fn hold(&self, value: bool) {
        self.held.store(value, Ordering::Relaxed);
    }
    pub fn held(&self) -> bool {
        self.held.load(Ordering::Relaxed)
    }
    pub fn mute(&self, value: bool) {
        self.muted.store(value, Ordering::Relaxed)
    }
    pub fn toggle_speaker(&self) {
        self.silent.fetch_xor(true, Ordering::Relaxed);
    }
    pub fn muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }
    pub fn speaker(&self) -> bool {
        !self.silent.load(Ordering::Relaxed)
    }
}

use std::time::{Duration, Instant};
#[derive(Default, Clone)]
pub struct Meter {
    pub caption: String,
    pub handoff: String,
    pub level: f32,
    pub speaking: bool,
    last_output: Option<Instant>,
    last_input: Option<Instant>,
    input_caption: bool,
}
impl AudioControl {
    pub fn meter(&self) -> Meter {
        let mut m = self.meter.lock().unwrap().clone();
        m.speaking = m
            .last_output
            .is_some_and(|t| t.elapsed() < Duration::from_millis(380))
            && self.speaker()
            && !self.held();
        if !m.speaking
            && (self.muted()
                || self.held()
                || m.last_input
                    .is_none_or(|t| t.elapsed() > Duration::from_millis(250)))
        {
            m.level = 0.;
        }
        m
    }
    fn sample(&self, pcm: &[u8], output: bool) {
        let mut m = self.meter.lock().unwrap();
        if output {
            m.last_output = Some(Instant::now())
        } else {
            if m.last_output
                .is_some_and(|t| t.elapsed() < Duration::from_millis(160))
            {
                return;
            }
            m.last_input = Some(Instant::now())
        }
        let peak = pcm
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes(*b).unsigned_abs())
            .max()
            .unwrap_or_default();
        m.level = (m.level * 0.8).max((f32::from(peak) / 15000.).min(1.));
    }
    fn caption(&self, event: &Value) {
        let mut m = self.meter.lock().unwrap();
        let input = event["type"] != "session.output_transcript.delta";
        if input != m.input_caption {
            m.caption.clear();
            m.input_caption = input;
        }
        m.caption
            .push_str(event["delta"].as_str().unwrap_or_default());
        if let Some((index, _)) = m.caption.char_indices().rev().nth(179) {
            m.caption.drain(..index);
        }
    }
}

struct Route {
    net: Channel,
    base: Url,
    token: String,
    active: String,
}
pub struct Voice(Terminal, AudioControl, Route);
impl Voice {
    pub async fn connect(
        net: &Channel,
        base: Url,
        token: String,
        c: &Value,
    ) -> Result<Self, String> {
        let oracle = c["action"] == "oracle.start";
        let p = &c["params"];
        let mut url = crate::live_transcribe::live_url(
            &base,
            if oracle {
                "/oracle/v2"
            } else {
                "/calls/ring/live"
            },
        )?;
        let mut join = json!({"type":"agent_live.join"});
        if oracle {
            url.query_pairs_mut().append_pair("handoff", "hands_free");
            if let Some(id) = p["handoff_id"].as_str() {
                url.query_pairs_mut().append_pair("handoff_id", id);
            }
            if let Some(contact) = p["contact"].as_str() {
                url.query_pairs_mut().append_pair("oracle_session", contact);
            }
            if p["fresh"] == true {
                url.query_pairs_mut().append_pair("new_conversation", "1");
            }
        } else {
            let response=net.call(&json!({"agent":p["session"],"request_id":c["command_id"],"client_nonce":c["command_id"]})).await?;
            for key in [
                "protocol",
                "host_id",
                "ring_id",
                "call_id",
                "call_epoch",
                "attempt_id",
                "context_digest",
                "owner_nonce",
                "join_ticket",
            ] {
                join[key] = response["live"]
                    .get(key)
                    .ok_or_else(failed)?
                    .clone();
            }
        }
        let mut ws = upgrade_ws(&url, &token)
            .await
            .map_err(|_| failed())?;
        if !oracle {
            send(&mut ws, join.clone()).await?;
            for expected in ["agent_live.session", "agent_live.provider_ready"] {
                let event = receive(&mut ws).await?;
                if event["type"] != expected
                    || ["call_id", "call_epoch", "attempt_id"]
                        .iter()
                        .any(|&key| event[key] != join[key])
                {
                    return Err(refused());
                }
            }
            send(&mut ws,json!({"type":"agent_live.client_ready","call_id":join["call_id"],"call_epoch":join["call_epoch"],"attempt_id":join["attempt_id"],"audio":true,"capture":true})).await?;
            let opened = receive(&mut ws).await?;
            if opened["type"] != "agent_live.opening_admitted"
                || ["call_id", "call_epoch", "attempt_id"]
                    .iter()
                    .any(|&key| opened[key] != join[key])
            {
                return Err(refused());
            }
        }
        Ok(Self(
            ws,
            AudioControl::default(),
            Route {
                net: net.clone(),
                base,
                token,
                active: String::new(),
            },
        ))
    }

    pub fn with_controls(mut self, controls: AudioControl) -> Self {
        self.1 = controls;
        self
    }

    async fn transfer(&mut self, offer: &Value) -> Result<(), String> {
        let back = offer["direction"] == "agent_to_oracle";
        if offer["state"] != "offered"
            || back == self.2.active.is_empty()
            || (back && offer["parent_handoff_id"] != self.2.active)
        {
            return Ok(());
        }
        let id = offer["handoff_id"].as_str().ok_or_else(failed)?;
        let ack = |phase: &str| {
            let body = json!({"handoff_id":id,"generation":offer["generation"],"phase":phase});
            let net = self.2.net.clone();
            async move {
                net.send(reqwest::Method::POST, "oracle/handoffs/ack", Some(&body))
                    .await
            }
        };
        ack("preparing").await?;
        let command = if back {
            json!({"action":"oracle.start","params":{"handoff_id":id}})
        } else {
            json!({"action":"call.start","command_id":uuid::Uuid::new_v4().to_string(),"params":{"session":offer["agent"]["agent_id"]}})
        };
        let mut next = Self::connect(
            &self.2.net,
            self.2.base.clone(),
            self.2.token.clone(),
            &command,
        )
        .await?;
        if back {
            let session = receive(&mut next.0).await?;
            if session["type"] != "oracle_v2.session" || session["handoff_id"] != id {
                return Err(failed());
            }
        }
        ack("activating").await?;
        let ready = ack("ready").await?;
        if ready["handoff"]["state"] != if back { "ended" } else { "active" } {
            return Err(failed());
        }
        let mut old = std::mem::replace(&mut self.0, next.0);
        let close = if back {
            json!({"type":"session.close"})
        } else {
            json!({"type":"session.close","handoff_id":id})
        };
        let _ = send(&mut old, close).await;
        self.2.active = if back { String::new() } else { id.to_owned() };
        *self.1.meter.lock().unwrap() = Meter {
            handoff: if back {
                String::new()
            } else {
                offer["agent"]["persona"]
                    .as_str()
                    .unwrap_or("Agent")
                    .to_owned()
            },
            ..Default::default()
        };
        Ok(())
    }

    pub async fn run(
        mut self,
        mut input: mpsc::Receiver<Vec<u8>>,
        output: std::sync::mpsc::Sender<Vec<u8>>,
        mut stop: oneshot::Receiver<()>,
    ) -> Result<(), String> {
        let mut poll = tokio::time::interval(Duration::from_secs(1));
        let mut pending = None;
        loop {
            tokio::select! {
                _=&mut stop=>break,
                _=poll.tick(), if !self.2.active.is_empty() && pending.is_none()=>{
                    let net=self.2.net.clone();
                    pending=Some(tokio::spawn(async move {net.send(reqwest::Method::GET,"oracle/handoff",None).await}));
                }
                result=async {pending.as_mut().unwrap().await}, if pending.is_some()=>{
                    pending=None;
                    if let Ok(Ok(data))=result && data["handoff"]["state"]=="offered" && data["handoff"]["direction"]=="agent_to_oracle" {
                        let _=output.send(vec![]);
                        tokio::select!{_=&mut stop=>break, r=self.transfer(&data["handoff"])=>r?}
                        while input.try_recv().is_ok(){}
                    }
                }
                chunk=input.recv()=>{
                    let Some(chunk)=chunk else{break};
                    if self.1.held() || self.1.muted(){continue}
                    self.1.sample(&chunk,false);
                    let audio=json!({"type":"session.input_audio.append","audio":STANDARD.encode(chunk)});
                    // A dead network fills the socket: hanging up must not wait for it.
                    tokio::select!{_=&mut stop=>break, sent=send(&mut self.0,audio)=>sent?}
                }
                event=receive(&mut self.0)=>{
                    let event=event?;
                    let bytes=match event["type"].as_str().unwrap_or_default(){
                        "oracle_v2.handoff" if event["state"]=="offered"=>{
                            let _=output.send(vec![]);
                            tokio::select!{_=&mut stop=>break, r=self.transfer(&event)=>r?}
                            while input.try_recv().is_ok(){}
                            continue
                        }
                        "session.input_transcript.delta"|"session.output_transcript.delta"|"oracle_v2.input_transcript.partial"=>{self.1.caption(&event);continue}
                        "error"|"agent_live.error"=>return Err(failed()),
                        "session.output_audio.delta"=>STANDARD.decode(event["delta"].as_str().unwrap_or_default()).map_err(|_|failed())?,
                        "oracle_v2.playback_flush"|"session.output_audio.interrupted"=>vec![],
                        "agent_live.closed"|"session.closed"=>return Ok(()),
                        _=>continue
                    };
                    if !bytes.is_empty() && (self.1.held() || !self.1.speaker()){continue}
                    if !bytes.is_empty(){self.1.sample(&bytes,true);}
                    if output.send(bytes).is_err(){break}
                }
            }
        }
        // The microphone goes first; the goodbye may take a while or fail.
        drop(input);
        let goodbye = async {
            send(&mut self.0, json!({"type":"session.close"})).await?;
            let _ = self.0.close(None).await;
            Ok(())
        };
        tokio::time::timeout(Duration::from_secs(3), goodbye).await.unwrap_or(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn held_and_muted_streams_have_independent_levels_and_captions() {
        let a = AudioControl::default();
        let b = AudioControl::default();
        a.sample(&[255, 127], true);
        a.caption(&json!({"type":"session.output_transcript.delta","delta":"Welcome"}));
        assert!(a.meter().speaking);
        assert_eq!(a.meter().level, 1.);
        assert_eq!(b.meter().level, 0.);
        assert!(b.meter().caption.is_empty());
        a.mute(true);
        a.hold(true);
        assert!(!a.meter().speaking);
        assert_eq!(a.meter().level, 0.);
        a.hold(false);
        assert!(a.muted());
        assert!(!b.muted());
        a.caption(&json!({"type":"session.input_transcript.delta","delta":"ø".repeat(200)}));
        assert_eq!(a.meter().caption, "ø".repeat(180));
    }
}
