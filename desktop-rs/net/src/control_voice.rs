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

async fn send(ws: &mut Terminal, v: Value) -> Result<(), String> {
    ws.send(Message::Text(v.to_string().into()))
        .await
        .map_err(|_| "voice socket closed".into())
}

async fn receive(ws: &mut Terminal) -> Result<Value, String> {
    loop {
        match ws.next().await {
            Some(Ok(Message::Text(s))) => {
                return serde_json::from_str(&s).map_err(|_| "invalid voice frame".into());
            }
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
            _ => return Err("voice socket closed".into()),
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

pub struct Voice(Terminal, AudioControl);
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
                    .ok_or("missing live grant")?
                    .clone();
            }
        }
        let mut ws = upgrade_ws(&url, &token)
            .await
            .map_err(|_| "voice connection failed")?;
        if !oracle {
            send(&mut ws, join.clone()).await?;
            for expected in ["agent_live.session", "agent_live.provider_ready"] {
                if receive(&mut ws).await?["type"] != expected {
                    return Err("call refused".into());
                }
            }
            send(&mut ws,json!({"type":"agent_live.client_ready","call_id":join["call_id"],"call_epoch":join["call_epoch"],"attempt_id":join["attempt_id"],"audio":true,"capture":true})).await?;
            if receive(&mut ws).await?["type"] != "agent_live.opening_admitted" {
                return Err("call unavailable".into());
            }
        }
        Ok(Self(ws, AudioControl::default()))
    }

    pub fn with_controls(mut self, controls: AudioControl) -> Self {
        self.1 = controls;
        self
    }

    pub async fn run(
        mut self,
        mut input: mpsc::Receiver<Vec<u8>>,
        output: std::sync::mpsc::Sender<Vec<u8>>,
        mut stop: oneshot::Receiver<()>,
    ) -> Result<(), String> {
        loop {
            tokio::select! {
                _=&mut stop=>break,
                chunk=input.recv()=>{
                    let Some(chunk)=chunk else{break};
                    if self.1.held() || self.1.muted(){continue}
                    send(&mut self.0,json!({"type":"session.input_audio.append","audio":STANDARD.encode(chunk)})).await?;
                }
                event=receive(&mut self.0)=>{
                    let event=event?;
                    let bytes=match event["type"].as_str().unwrap_or_default(){
                        "session.output_audio.delta"=>STANDARD.decode(event["delta"].as_str().unwrap_or_default()).map_err(|_|"invalid voice audio")?,
                        "oracle_v2.playback_flush"|"session.output_audio.interrupted"=>vec![],
                        "agent_live.closed"|"session.closed"|"agent_live.error"=>return Ok(()),
                        _=>continue
                    };
                    if !bytes.is_empty() && (self.1.held() || !self.1.speaker()){continue}
                    if output.send(bytes).is_err(){break}
                }
            }
        }
        send(&mut self.0, json!({"type":"session.close"})).await?;
        let _ = self.0.close(None).await;
        Ok(())
    }
}
