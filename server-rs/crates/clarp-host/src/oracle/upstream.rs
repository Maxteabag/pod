//! The Oracle's voice transports. Resumption is driven outside the call select so another
//! socket becoming readable cannot cancel a replacement handshake.
use super::super::calls::{Voice, dial, dial_at};
use super::{
    elevenlabs,
    managed::{Input, Lease},
    realtime,
};
use crate::edge::App;
use crate::ids;
use clarp_kernel::oracle::conversation::{Hook, ReadoutWrite};
use clarp_kernel::oracle::{GEMINI_DUPLEX_MODEL, GEMINI_LIVE_MODEL};
use clarp_kernel::oracle::gemini::{self, Effect, Gemini};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::Message;

mod duplex;
mod renewal;

const ADDRESS: &str = "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";
pub(super) enum Dial {
    Personal { key: String, choice: Value },
    Managed(Lease),
}

impl Dial {
    pub(super) fn router_key(&self) -> Option<String> {
        match self {
            Self::Personal { key, .. } => Some(key.clone()),
            Self::Managed(_) => None,
        }
    }
}

enum Destination {
    Personal(String),
    Managed(Lease, Box<Input>),
}

pub struct Upstream {
    pub socket: Voice,
    protocol: Protocol,
    pub events: VecDeque<Value>,
}

mod readout;
pub(super) use readout::ReadoutReceipt;
use readout::write_frame;

enum Protocol {
    GptLive,
    Gemini(Box<Second>),
    Realtime(realtime::Session),
}
struct Second {
    machine: Gemini,
    destination: Destination,
    opened: Instant,
    microphone: Microphone,
}

// Only a successful personal PCM write opens the input side. A normal
// pause still allows Gemini's final transcript. A handoff retires it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Microphone {
    AwaitingPcm,
    // Time since the call opened, on the same clock across socket replacements.
    Streaming(Duration),
    Paused,
    Interrupted,
    // Continue forwarding quiet pre-roll after a cut. It can need an
    // end marker without authorizing any late transcripts or functions.
    Priming(Duration),
    Held,
    // A prior input cannot share a transcription stream with new work.
    HeldWithInput,
}

fn discard_input_events(events: &mut VecDeque<Value>) {
    events.retain(|event| {
        !matches!(
            event["type"].as_str(),
            Some(
                Gemini::MANAGED_INPUT_START
                    | "session.input_transcript.delta"
                    | "session.delegation.created"
            )
        )
    });
}

impl Second {
    fn now(&self) -> f64 {
        self.opened.elapsed().as_secs_f64()
    }

    fn personal(&self) -> bool {
        matches!(self.destination, Destination::Personal(_))
    }

    fn setup_expired_at(&self, now: f64) -> bool {
        self.personal()
            && !self.machine.began
            && !self.machine.closed
            && now >= gemini::SETUP_SECONDS as f64
    }

    fn receive(&mut self, event: Value, now: f64) -> Result<Vec<Effect>, ()> {
        // A late acknowledgement can win the socket select against a tick.
        if self.setup_expired_at(now) {
            return Err(());
        }
        match &mut self.destination {
            Destination::Managed(_, input) => {
                input.receive(&mut self.machine, event, now, || ids::hex(16))
            }
            Destination::Personal(_) => {
                let listening = matches!(
                    self.microphone,
                    Microphone::Streaming(_) | Microphone::Paused
                );
                self.machine
                    .personal_message(event, now, listening, || ids::hex(16))
                    .map_err(|_| ())
            }
        }
    }

    fn interrupt(&mut self) -> Vec<Effect> {
        if self.machine.is_duplex() {
            return Vec::new();
        }
        self.machine.interrupt();
        self.machine.retire_input();
        if let Destination::Managed(_, input) = &mut self.destination {
            return input.retire();
        }
        let end = self.end_input();
        if self.microphone == Microphone::Paused {
            self.microphone = Microphone::Interrupted;
        }
        end.into_iter().collect()
    }

    fn send_personal(&mut self, event: &Value, now: Duration) -> Vec<Effect> {
        match event["type"].as_str() {
            Some("oracle_v2.suspend_input") => {
                // Retire the input before the end write can elicit a last
                // transcript. Leave speaking, mute and playback drains alone.
                let end = self.end_input();
                self.microphone = match self.microphone {
                    Microphone::AwaitingPcm | Microphone::Held => Microphone::Held,
                    _ => Microphone::HeldWithInput,
                };
                self.machine.retire_input();
                return end.into_iter().collect();
            }
            Some("oracle_v2.resume_input") => {
                if self.microphone == Microphone::Held {
                    self.microphone = Microphone::AwaitingPcm;
                }
                return Vec::new();
            }
            Some("session.start") if self.machine.setup_sent() => return Vec::new(),
            Some("session.start" | "session.close") => {}
            // The conversation reapplies the current narration preference on
            // session.started. Never buffer early PCM or stale instructions.
            _ if !self.machine.began
                || matches!(
                    self.microphone,
                    Microphone::Held | Microphone::HeldWithInput
                ) =>
            {
                return Vec::new();
            }
            _ => {}
        }
        let mut effects = self.machine.send(event, now.as_secs_f64());
        // The first frame after a gap can beat the next tick. End the
        // previous stream before the new PCM can reach the socket.
        if matches!(effects.as_slice(), [Effect::Audio(_)])
            && let Some(end) = self.pause_at(now)
        {
            effects.insert(0, end);
        }
        effects
    }

    fn audio_written(&mut self, frame: &Value, now: Duration) {
        if self.machine.is_duplex() {
            self.microphone = Microphone::Streaming(now);
            return;
        }
        let cut = matches!(
            self.microphone,
            Microphone::Interrupted | Microphone::Priming(_)
        );
        self.microphone = if cut
            && !frame["realtimeInput"]["audio"]["data"]
                .as_str()
                .and_then(clarp_kernel::python::b64decode)
                .is_some_and(|pcm| clarp_kernel::oracle::conversation::audible(&pcm))
        {
            Microphone::Priming(now)
        } else {
            Microphone::Streaming(now)
        };
    }

    fn pause_at(&mut self, now: Duration) -> Option<Effect> {
        let (Microphone::Streaming(last) | Microphone::Priming(last)) = self.microphone else {
            return None;
        };
        if now.saturating_sub(last) <= Duration::from_secs(1) {
            return None;
        }
        self.end_input()
    }

    fn end_input(&mut self) -> Option<Effect> {
        if self.machine.is_duplex() {
            return None;
        }
        // A failed end write is terminal. Never retry a possibly delivered end.
        self.microphone = match self.microphone {
            Microphone::Streaming(_) => Microphone::Paused,
            Microphone::Priming(_) => Microphone::Interrupted,
            _ => return None,
        };
        Some(Effect::Send(serde_json::json!({
            "realtimeInput": {"audioStreamEnd": true}
        })))
    }

    fn resumed(&mut self, reason: &str, ack: Value, now: Duration) -> Result<Vec<Effect>, ()> {
        let mut effects = vec![Effect::Event(self.machine.resumed(reason))];
        effects.extend(self.receive(ack, now.as_secs_f64())?);
        // A successful replacement continues the same input stream. Keep
        // its original deadline, even if it passed during setup. No PCM replay.
        effects.extend(self.pause_at(now));
        Ok(effects)
    }
}
async fn connect(address: &str) -> Option<Voice> {
    let trust = crate::connector::trust_of_the_web();
    let dial = tokio_tungstenite::connect_async_tls_with_config(address, None, true, trust);
    tokio::time::timeout(Duration::from_secs(20), dial)
        .await
        .ok()?
        .ok()
        .map(|v| v.0)
}
impl Upstream {
    pub async fn open(
        app: &App,
        plan: Dial,
        direct: bool,
        transcription_language: Option<&str>,
    ) -> Option<Self> {
        let (key, choice) = match plan {
            Dial::Personal { key, choice } => (key, choice),
            Dial::Managed(lease) => {
                let (socket, model) = lease.connect(app).await?;
                return Some(Self {
                    socket,
                    protocol: Protocol::Gemini(Box::new(Second {
                        machine: Gemini::new(model, "managed".into(), 0.),
                        opened: Instant::now(),
                        microphone: Microphone::AwaitingPcm,
                        destination: Destination::Managed(lease, Box::default()),
                    })),
                    events: VecDeque::new(),
                });
            }
        };
        if choice["selected"] == "openai"
            && choice["provider"] == "openai"
            && choice["openai"]["model"] == clarp_oracle::realtime::MODEL
        {
            // CLARP_LIVE_ENDPOINT is already restricted to local stand-ins.
            // Fail the selected connection without retrying a different model.
            let base = match app.config.live_endpoint.as_str() {
                "" => "wss://api.openai.com",
                stand_in => stand_in.trim_end_matches('/'),
            };
            let address = format!("{base}/v1/realtime?model={}", clarp_oracle::realtime::MODEL);
            return Some(Self {
                socket: dial_at(&address, &key).await?,
                protocol: Protocol::Realtime(realtime::Session::openai(
                    direct,
                    transcription_language,
                )),
                events: VecDeque::new(),
            });
        }
        if choice["provider"] == "elevenlabs" {
            let secret = app.ears.key("elevenlabs")?;
            let model = choice["elevenlabs"]["model"].as_str()?;
            let voice = choice["elevenlabs"]["voice"].as_str()?;
            let socket = elevenlabs::connect(
                &app.config.eleven_realtime_endpoint,
                secret,
                model,
                voice,
                direct,
                transcription_language,
            )
            .await?;
            return Some(Self {
                socket,
                protocol: Protocol::Realtime(realtime::Session::eleven(model, voice, direct)),
                events: VecDeque::new(),
            });
        }
        let gemini_model = choice["gemini"]["model"].as_str();
        let new_gemini = matches!(gemini_model, Some(GEMINI_LIVE_MODEL | GEMINI_DUPLEX_MODEL));
        if choice["provider"] == "gemini"
            && (new_gemini
                || app
                .oracle
                .calls
                .healthy(Duration::from_millis(app.config.second_voice_hold_ms)))
            && let Some(secret) = app.ears.key("gemini")
        {
            let model = gemini_model?;
            let endpoint = if model == GEMINI_DUPLEX_MODEL {
                match app.config.gemini_interactions_endpoint.as_str() {
                    "" if !app.config.gemini_live_endpoint.is_empty() => &app.config.gemini_live_endpoint,
                    "" => duplex::ADDRESS,
                    local => local,
                }
            } else {
                match app.config.gemini_live_endpoint.as_str() {
                    "" => ADDRESS,
                    local => local,
                }
            };
            let encoded = clarp_oracle::encode_query_secret(&secret);
            let address = format!("{endpoint}?key={encoded}");
            if let Some(socket) = connect(&address).await {
                let voice = choice["gemini"]["voice"].as_str()?.into();
                return Some(Self {
                    socket,
                    protocol: Protocol::Gemini(Box::new(Second {
                        machine: Gemini::personal(model.into(), voice, 0.),
                        opened: Instant::now(),
                        microphone: Microphone::AwaitingPcm,
                        destination: Destination::Personal(address),
                    })),
                    events: VecDeque::new(),
                });
            }
            if new_gemini {
                return None;
            }
            eprintln!("oracleV2GeminiConnectFailed");
            app.oracle.calls.health(false);
        }
        Some(Self {
            socket: dial(app, &key).await?,
            protocol: Protocol::GptLive,
            events: VecDeque::new(),
        })
    }
    fn lease(&self) -> Option<&Lease> {
        if let Protocol::Gemini(s) = &self.protocol
            && let Destination::Managed(lease, _) = &s.destination
        {
            return Some(lease);
        }
        None
    }

    pub fn managed(&self) -> bool {
        self.lease().is_some()
    }

    pub fn uses_legacy_gemini_health(&self) -> bool {
        matches!(&self.protocol, Protocol::Gemini(s) if s.personal() && s.machine.uses_legacy_health())
    }

    pub fn personal_gemini(&self) -> bool {
        matches!(&self.protocol, Protocol::Gemini(s) if s.personal())
    }

    /// Combine with the conversation's route_current before launching work.
    /// A personal function can be withdrawn while the router is thinking.
    pub fn request_current(&self, id: &str) -> bool {
        match &self.protocol {
            Protocol::Gemini(s) => s.machine.request_current(id),
            _ => true,
        }
    }

    pub fn ready_for_readouts(&self) -> bool {
        match &self.protocol {
            Protocol::Gemini(s) => s.machine.began && !s.machine.closed,
            Protocol::GptLive => true,
            Protocol::Realtime(s) => s.ready_for_readouts(),
        }
    }

    /// A lease can survive a contact-specific cloud opt-out. Recheck
    /// both at delivery, including after waiting on the phone's cue.
    pub fn allowed(&self, app: &App, contact: &str) -> bool {
        let Some(lease) = self.lease() else {
            return true;
        };
        lease.current(app)
            && !app
                .fleet
                .directory()
                .by_session(contact)
                .is_some_and(|member| !member.record.speaks_to_cloud())
    }

    pub fn machine(&mut self) -> Option<&mut Gemini> {
        match &mut self.protocol {
            Protocol::Gemini(second) => Some(&mut second.machine),
            _ => None,
        }
    }
    pub fn deadline(&self) -> Option<tokio::time::Instant> {
        match &self.protocol {
            Protocol::Gemini(s) if s.personal() && !s.machine.began && !s.machine.closed => {
                Some((s.opened + Duration::from_secs(gemini::SETUP_SECONDS)).into())
            }
            Protocol::Realtime(s) => s.deadline(),
            _ => None,
        }
    }
    pub fn setup_expired(&self) -> bool {
        match &self.protocol {
            Protocol::Gemini(s) => s.setup_expired_at(s.now()),
            Protocol::GptLive => false,
            Protocol::Realtime(s) => s.expired(),
        }
    }
    pub fn realtime_model(&self) -> Option<&str> {
        match &self.protocol {
            Protocol::Realtime(session) => Some(session.model()),
            _ => None,
        }
    }
    pub fn adapted(&self) -> bool {
        !matches!(&self.protocol, Protocol::GptLive)
    }
    pub fn used(&self) -> Option<Value> {
        match &self.protocol {
            Protocol::Gemini(second) => Some(second.machine.usage(second.now())),
            _ => None,
        }
    }
    /// A request ended without its late words. Require fresh microphone
    /// input for the next proposal. Keep the pending clarification hook.
    pub fn require_fresh_speech(&mut self, id: &str) {
        if let Protocol::Gemini(second) = &mut self.protocol
            && second.personal()
        {
            second.machine.withhold_answer(id);
            second.microphone = match second.microphone {
                Microphone::Streaming(last) => Microphone::Priming(last),
                Microphone::Paused => Microphone::Interrupted,
                other => other,
            };
        }
    }

    pub fn due(&self) -> bool {
        matches!(&self.protocol, Protocol::Gemini(second) if second.machine.due(second.now()))
    }
    /// Tap-to-talk and interruptions can end the input without trailing
    /// silence. A personal Gemini session uses automatic activity detection.
    /// Close that input stream once on a pause. A later PCM packet reopens it.
    pub async fn flush_paused_input(&mut self) -> Result<(), ()> {
        let Protocol::Gemini(second) = &mut self.protocol else {
            return Ok(());
        };
        let Some(end) = second.pause_at(second.opened.elapsed()) else {
            return Ok(());
        };
        self.apply(vec![end]).await
    }

    pub async fn resume(&mut self, reason: &str) -> Result<bool, ()> {
        if self.duplex() {
            return self.reconnect_duplex(reason).await;
        }
        self.replace(reason, None).await
    }

    async fn replace(&mut self, reason: &str, clean: Option<Value>) -> Result<bool, ()> {
        let Protocol::Gemini(s) = &mut self.protocol else {
            return Ok(false);
        };
        let Destination::Personal(address) = &s.destination else {
            return Ok(false);
        };
        if !s.machine.began {
            return Ok(false);
        }
        let Some(setup) = clean.or_else(|| s.machine.resume_setup()) else {
            return Ok(false);
        };
        let _ = self.socket.close(None).await;
        let mut socket = connect(address).await.ok_or(())?;
        let ready = async {
            socket.send(Message::text(setup.to_string())).await.ok()?;
            while let Some(Ok(message)) = socket.next().await {
                let parsed = match message {
                    Message::Text(raw) => serde_json::from_str::<Value>(raw.as_str()).ok(),
                    Message::Binary(raw) => serde_json::from_slice::<Value>(&raw).ok(),
                    Message::Close(_) => break,
                    _ => None,
                };
                if let Some(ack) = parsed
                    && s.machine.accept_setup(&ack).ok()?
                {
                    return Some(ack);
                }
            }
            None
        };
        let ack = tokio::time::timeout(Duration::from_secs(gemini::SETUP_SECONDS), ready)
            .await
            .ok()
            .flatten()
            .ok_or(())?;
        self.socket = socket;
        let effects = s.resumed(reason, ack, s.opened.elapsed())?;
        self.apply(effects).await?;
        Ok(true)
    }
    pub async fn receive(&mut self, app: &App, event: Value) -> Result<(), ()> {
        let effects = match &mut self.protocol {
            Protocol::GptLive => {
                self.events.push_back(event);
                return Ok(());
            }
            Protocol::Gemini(s) => {
                let began = s.machine.began;
                let effects = s.receive(event, s.now())?;
                if s.personal() && s.machine.uses_legacy_health() && !began && s.machine.began {
                    app.oracle.calls.health(true);
                }
                effects
            }
            Protocol::Realtime(session) => session.receive(&event),
        };
        self.apply(effects).await
    }
    pub async fn send(&mut self, app: &App, event: Value) -> Result<(), ()> {
        self.send_event(app, event, None).await
    }

    async fn send_event(
        &mut self,
        app: &App,
        event: Value,
        receipt: Option<&mut ReadoutReceipt<'_>>,
    ) -> Result<(), ()> {
        let effects = match &mut self.protocol {
            Protocol::GptLive => {
                let message = Message::text(clarp_kernel::python::dumps_ascii(&event));
                return write_frame(&event, receipt, self.socket.send(message))
                    .await
                    .map_err(|_| ());
            }
            Protocol::Gemini(s) => {
                let elapsed = s.opened.elapsed();
                let now = elapsed.as_secs_f64();
                match &mut s.destination {
                    Destination::Personal(_) => {
                        if event["type"] == "oracle_v2.suspend_input" {
                            discard_input_events(&mut self.events);
                        }
                        s.send_personal(&event, elapsed)
                    }
                    Destination::Managed(lease, input) => match event["type"].as_str() {
                        Some("session.start") => {
                            let setup = input.prepare_setup(app, lease, &mut s.machine, event, now);
                            let ack = lease.setup(app, &mut self.socket, setup).await.ok_or(())?;
                            s.machine.message(&ack, now, || ids::hex(16))
                        }
                        Some("oracle_v2.suspend_input") => {
                            discard_input_events(&mut self.events);
                            s.machine.retire_input();
                            input.send(&mut s.machine, &event, now)?
                        }
                        Some("session.close") => s.machine.send(&event, now),
                        Some("session.thinking.append") => {
                            if !input.permit_completion(app, &event).await? {
                                return Ok(());
                            }
                            s.machine.send(&event, now)
                        }
                        Some("session.instructions.append" | "session.commentary.append") => {
                            s.machine.send(&event, now)
                        }
                        _ => input.send(&mut s.machine, &event, now)?,
                    },
                }
            }
            Protocol::Realtime(session) => session.send(&event),
        };
        self.apply_output(effects, receipt).await
    }
    pub async fn hook(&mut self, hook: Hook) -> Result<(), ()> {
        self.hook_event(hook, None).await
    }

    async fn hook_event(
        &mut self,
        hook: Hook,
        receipt: Option<&mut ReadoutReceipt<'_>>,
    ) -> Result<(), ()> {
        if matches!(&hook, Hook::DelegationRouting(id) if !self.request_current(id)) {
            return Ok(());
        }
        let effects = match &mut self.protocol {
            Protocol::GptLive => return Ok(()),
            Protocol::Realtime(session) => session.hook(hook),
            Protocol::Gemini(s) => match hook {
                Hook::LocalInterrupt => {
                    discard_input_events(&mut self.events);
                    s.interrupt()
                }
                Hook::DelegationRouting(id) => {
                    s.machine.routing(&id);
                    return Ok(());
                }
                Hook::DelegationFinished(id) => s.machine.finished(&id),
            },
        };
        self.apply_output(effects, receipt).await
    }
    async fn apply(&mut self, effects: Vec<Effect>) -> Result<(), ()> {
        self.apply_output(effects, None).await
    }

    async fn apply_output(
        &mut self,
        effects: Vec<Effect>,
        mut receipt: Option<&mut ReadoutReceipt<'_>>,
    ) -> Result<(), ()> {
        for effect in effects {
            let audio = matches!(effect, Effect::Audio(_));
            match effect {
                Effect::Event(event) => self.events.push_back(event),
                Effect::Send(value) | Effect::Audio(value) => {
                    if matches!(&self.protocol, Protocol::Gemini(s) if s.machine.closed) {
                        continue;
                    }
                    let may_drop_audio = audio
                        && matches!(&self.protocol,
                        Protocol::Gemini(s) if s.machine.may_drop_audio());
                    let managed = self.managed();
                    let duplex = self.duplex();
                    let deadline = self.deadline();
                    let send = self.socket.send(Message::text(value.to_string()));
                    let record = if audio { None } else { receipt.as_deref_mut() };
                    let send = write_frame(&value, record, send);
                    let sent = if managed || duplex {
                        tokio::time::timeout(Duration::from_secs(2), send)
                            .await
                            .map_err(|_| ())?
                    } else if let Some(at) = deadline {
                        // The adapter may have opened a new wait in this
                        // very batch. Check each effect against that clock.
                        if tokio::time::Instant::now() >= at {
                            return Err(());
                        }
                        let sent = tokio::time::timeout_at(at, send).await.map_err(|_| ())?;
                        if tokio::time::Instant::now() >= at {
                            return Err(());
                        }
                        sent
                    } else {
                        send.await
                    };
                    if sent.is_ok()
                        && audio
                        && !managed
                        && let Protocol::Gemini(second) = &mut self.protocol
                    {
                        second.audio_written(&value, second.opened.elapsed());
                    }
                    if sent.is_err() && !may_drop_audio {
                        return Err(());
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod oracle_readout_receipts;

#[cfg(test)]
mod tests;
