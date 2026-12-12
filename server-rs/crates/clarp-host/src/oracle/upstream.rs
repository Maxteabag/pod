//! The Oracle's voice transports. Resumption is driven outside the call select so another
//! socket becoming readable cannot cancel a replacement handshake.
use super::super::calls::{Voice, dial, dial_at};
use super::{
    elevenlabs,
    managed::{self, Input, Lease},
    realtime,
};
use crate::edge::App;
use crate::ids;
use clarp_kernel::oracle::conversation::{Hook, ReadoutWrite};
use clarp_kernel::oracle::gemini::{self, Effect, Gemini};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::Message;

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
    Realtime(Box<realtime::Session>),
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
    Held,
    // A prior input cannot share a transcription stream with new work.
    HeldWithInput,
}

fn discard_input_events(events: &mut VecDeque<Value>) {
    events.retain(|event| {
        !matches!(
            event["type"].as_str(),
            Some("session.input_transcript.delta" | "session.delegation.created")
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

    fn receive(&mut self, mut event: Value, now: f64) -> Result<Vec<Effect>, ()> {
        // A late acknowledgement can win the socket select against a tick.
        if self.setup_expired_at(now) {
            return Err(());
        }
        match &mut self.destination {
            Destination::Managed(_, input) => input.prepare_reply(&mut event)?,
            Destination::Personal(_) => {
                let listening = matches!(
                    self.microphone,
                    Microphone::Streaming(_) | Microphone::Paused
                );
                return self
                    .machine
                    .personal_message(event, now, listening, || ids::hex(16))
                    .map_err(|_| ());
            }
        }
        let mut effects = self.machine.message(&event, now, || ids::hex(16));
        effects.extend(gemini::playback_boundary(&event));
        Ok(effects)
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

    fn pause_at(&mut self, now: Duration) -> Option<Effect> {
        let Microphone::Streaming(last) = self.microphone else {
            return None;
        };
        if now.saturating_sub(last) <= Duration::from_secs(1) {
            return None;
        }
        self.end_input()
    }

    fn end_input(&mut self) -> Option<Effect> {
        if !matches!(self.microphone, Microphone::Streaming(_)) {
            return None;
        }
        // A failed end write is terminal. Never retry a possibly delivered end.
        self.microphone = Microphone::Paused;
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
                let socket = lease.connect(app).await?;
                return Some(Self {
                    socket,
                    protocol: Protocol::Gemini(Box::new(Second {
                        machine: Gemini::new(managed::MODEL.into(), "managed".into(), 0.),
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
                protocol: Protocol::Realtime(Box::new(realtime::Session::openai(
                    direct,
                    transcription_language,
                ))),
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
                protocol: Protocol::Realtime(Box::new(realtime::Session::eleven(
                    model, voice, direct,
                ))),
                events: VecDeque::new(),
            });
        }
        if choice["provider"] == "gemini"
            && app
                .oracle
                .calls
                .healthy(Duration::from_millis(app.config.second_voice_hold_ms))
            && let Some(secret) = app.ears.key("gemini")
        {
            let endpoint = &app.config.gemini_live_endpoint;
            let endpoint = if endpoint.is_empty() {
                ADDRESS
            } else {
                endpoint
            };
            let encoded = clarp_oracle::encode_query_secret(&secret);
            let address = format!("{endpoint}?key={encoded}");
            if let Some(socket) = connect(&address).await {
                let model = choice["gemini"]["model"].as_str()?.into();
                let voice = choice["gemini"]["voice"].as_str()?.into();
                return Some(Self {
                    socket,
                    protocol: Protocol::Gemini(Box::new(Second {
                        machine: Gemini::new(model, voice, 0.),
                        opened: Instant::now(),
                        microphone: Microphone::AwaitingPcm,
                        destination: Destination::Personal(address),
                    })),
                    events: VecDeque::new(),
                });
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

    pub fn personal_gemini(&self) -> bool {
        matches!(&self.protocol, Protocol::Gemini(s) if s.personal())
    }

    /// Combine with the conversation's route_current before launching work.
    /// A personal function can be withdrawn while the router is thinking.
    pub fn request_current(&self, id: &str) -> bool {
        match &self.protocol {
            Protocol::Gemini(s) if s.personal() => s.machine.request_current(id),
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

    pub fn current(&self, app: &App) -> bool {
        self.lease().is_none_or(|lease| lease.current(app))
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
                if s.personal() && !began && s.machine.began {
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
                            let setup = Input::setup(&s.machine.send(&event, now))?;
                            let ack = lease.setup(app, &mut self.socket, setup).await.ok_or(())?;
                            s.machine.message(&ack, now, || ids::hex(16))
                        }
                        Some("session.close") => s.machine.send(&event, now),
                        Some(
                            "session.instructions.append"
                            | "session.commentary.append"
                            | "session.thinking.append",
                        ) => s.machine.send(&event, now),
                        _ => input.send(&event, now)?,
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
                    s.machine.interrupt();
                    return Ok(());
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
                    let deadline = self.deadline();
                    let send = self.socket.send(Message::text(value.to_string()));
                    let record = if audio { None } else { receipt.as_deref_mut() };
                    let send = write_frame(&value, record, send);
                    let sent = if managed {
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
                        second.microphone = Microphone::Streaming(second.opened.elapsed());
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
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use serde_json::json;

    fn connecting() -> Second {
        let mut s = Second {
            machine: Gemini::new("model".into(), "voice".into(), 0.),
            destination: Destination::Personal(String::new()),
            opened: Instant::now(),
            microphone: Microphone::AwaitingPcm,
        };
        s.machine.languages = vec!["no".into()];
        let start = json!({"type":"session.start","session":{"instructions":"original"}});
        let effects = s.send_personal(&start, Duration::ZERO);
        let [Effect::Send(frame)] = effects.as_slice() else {
            panic!("expected one setup");
        };
        assert_eq!(
            frame["setup"]["inputAudioTranscription"]["languageCodes"],
            json!(["no"])
        );
        assert!(s.send_personal(&start, Duration::ZERO).is_empty());
        s
    }

    #[test]
    fn only_setup_leaves_before_the_first_ack_and_only_a_valid_ack_can_begin() {
        let mut s = connecting();
        for early in [
            json!({"type":"session.input_audio.append","audio":"AAAA"}),
            json!({"type":"session.instructions.append","content":"off"}),
            json!({"type":"session.thinking.append","content":"context"}),
            json!({"type":"session.commentary.append","content":"answer"}),
        ] {
            assert!(
                s.send_personal(&early, Duration::from_millis(500))
                    .is_empty()
            );
        }
        for premature in [
            json!({"setupComplete":null}),
            json!({"setupComplete":false,
                "sessionResumptionUpdate":{"resumable":true,"newHandle":"bad"}}),
            json!({"serverContent":{"turnComplete":true,"inputTranscription":{"text":"early"}}}),
            json!({"usageMetadata":{"thoughtsTokenCount":123}}),
            json!({"setupComplete":{},
                "toolCall":{"functionCalls":[{"id":"bad","name":"delegate_to_agent"}]}}),
        ] {
            assert!(s.receive(premature, 1.).unwrap().is_empty());
        }
        assert!(!s.machine.began);
        assert!(s.machine.handle().is_none());
        assert!(s.machine.finished("bad").is_empty());
        let ack = json!({"setupComplete":{},
            "sessionResumptionUpdate":{"resumable":true,"newHandle":"ok"}});
        let effects = s.receive(ack.clone(), 2.).unwrap();
        assert!(matches!(effects.as_slice(), [Effect::Event(e)] if e["type"] == "session.started"));
        assert!(s.receive(ack, 2.).unwrap().is_empty());
        assert_eq!(s.machine.handle(), Some(&json!("ok")));
        assert!(!s.setup_expired_at(100.));
    }

    #[test]
    fn the_conversation_reapplies_only_the_current_narration_setting_on_start() {
        use clarp_kernel::oracle::conversation::{
            Begin, Conversation, Ids, Now, Strategy, Thread, Wire,
        };

        #[derive(Default)]
        struct ToVoice(Vec<Value>);
        impl Wire for ToVoice {
            fn voice(&mut self, event: Value) {
                self.0.push(event);
            }
            fn hook(&mut self, _: Hook) {}
            fn phone(&mut self, _: Value) {}
        }
        let now = Now { ms: 1, wall_ms: 1 };
        for off in [true, false] {
            let mut s = connecting();
            let mut wire = ToVoice::default();
            let begin = Begin {
                provider_session: "session",
                principal: "phone",
                strategy: Strategy::Operator,
                contact: "agent",
                direct_prefix: "direct",
                thread: Thread {
                    thread_id: "test",
                    saved: &Value::Null,
                    work: &[],
                    contexts: &[],
                    told: &[],
                },
                ids: Ids::new("test"),
            };
            let mut call = Conversation::begin(begin, 0);
            call.use_gemini();
            for setting in ["off", "on"].into_iter().chain(off.then_some("off")) {
                let event = json!({"type":"oracle_v2.preferences","narration":setting});
                call.phone(&event.to_string(), &mut wire, now);
                let early = wire.0.pop().unwrap();
                assert!(s.send_personal(&early, Duration::ZERO).is_empty());
            }
            let started = s.receive(json!({"setupComplete":{}}), 1.).unwrap();
            let [Effect::Event(event)] = started.as_slice() else {
                panic!("missing start");
            };
            call.voice(event, &mut wire, now);
            assert_eq!(wire.0.len(), usize::from(off));
            if off {
                let sent = s.send_personal(&wire.0[0], Duration::from_secs(1));
                let [Effect::Send(frame)] = sent.as_slice() else {
                    panic!("missing preference");
                };
                let context = &frame["clientContent"];
                assert_eq!(context["turnComplete"], false);
                assert_eq!(
                    context["turns"][0]["parts"][0]["text"],
                    format!(
                        "[Host, context] {}",
                        clarp_kernel::oracle::voice::narration(true)
                    )
                );
            }
        }
    }

    #[test]
    fn unrelated_activity_never_extends_setup_and_a_late_ack_cannot_clear_expiry() {
        let mut s = connecting();
        let limit = gemini::SETUP_SECONDS as f64;
        assert!(
            s.receive(json!({"usageMetadata":{}}), limit - 0.001)
                .unwrap()
                .is_empty()
        );
        assert!(!s.setup_expired_at(limit - 0.001));
        assert!(s.setup_expired_at(limit));
        assert!(s.receive(json!({"setupComplete":{}}), limit).is_err());
        assert!(!s.machine.began);
        let close = s.send_personal(
            &json!({"type":"session.close"}),
            Duration::from_secs_f64(limit),
        );
        assert!(matches!(close.as_slice(), [Effect::Event(e)] if e["type"] == "session.closed"));
        assert!(!s.setup_expired_at(limit));
    }

    fn pcm() -> Value {
        json!({"type":"session.input_audio.append","audio":"AQI="})
    }

    fn streaming() -> Second {
        let mut s = connecting();
        let ack = json!({"setupComplete":{},
            "sessionResumptionUpdate":{"resumable":true,"newHandle":"first"}});
        s.receive(ack, 0.).unwrap();
        let at = Duration::from_millis(10);
        let first = s.send_personal(&pcm(), at);
        assert!(matches!(first.as_slice(), [Effect::Audio(_)]));
        // Only apply's successful socket write arms the timer.
        assert_eq!(s.microphone, Microphone::AwaitingPcm);
        s.microphone = Microphone::Streaming(at);
        s
    }

    fn is_end(effect: &Effect) -> bool {
        matches!(effect, Effect::Send(v) if *v == json!({"realtimeInput":{"audioStreamEnd":true}}))
    }

    #[test]
    fn a_pause_between_ticks_closes_before_the_next_pcm_and_never_twice() {
        let mut s = streaming();
        assert!(s.pause_at(Duration::from_millis(1_000)).is_none());
        assert!(s.pause_at(Duration::from_millis(1_010)).is_none());
        let at = Duration::from_millis(1_110);
        let resumed = s.send_personal(&pcm(), at);
        assert!(matches!(resumed.as_slice(), [end, Effect::Audio(v)]
            if is_end(end) && v["realtimeInput"]["audio"]["data"] == "AQI="));
        assert_eq!(s.microphone, Microphone::Paused);
        s.microphone = Microphone::Streaming(at);
        assert!(s.pause_at(Duration::from_millis(1_250)).is_none());
        assert!(is_end(&s.pause_at(Duration::from_millis(2_111)).unwrap()));
        assert!(s.pause_at(Duration::from_secs(3)).is_none());
        let next = s.send_personal(&pcm(), Duration::from_secs(4));
        assert!(matches!(next.as_slice(), [Effect::Audio(_)]));
    }

    #[test]
    fn replacement_preserves_the_input_deadline_without_replaying_audio() {
        for ms in [500, 1_010, 1_011] {
            let mut s = streaming();
            let setup = s.machine.resume_setup().unwrap();
            assert_eq!(setup["setup"]["sessionResumption"]["handle"], "first");
            let ack = json!({"setupComplete":{},
                "sessionResumptionUpdate":{"resumable":true,"newHandle":"second"}});
            let resumed = s
                .resumed("go_away", ack, Duration::from_millis(ms))
                .unwrap();
            assert_eq!(s.machine.handle(), Some(&json!("second")));
            assert!(
                matches!(&resumed[0], Effect::Event(e) if e["source"]["type"] == "gemini.resumed")
            );
            let delayed = s.pause_at(Duration::from_millis(1_011));
            if ms <= 1_010 {
                assert_eq!(resumed.len(), 1);
                assert!(is_end(&delayed.unwrap()));
            } else {
                assert!(matches!(resumed.as_slice(), [_, end] if is_end(end)));
                assert!(delayed.is_none());
            }
            assert!(s.pause_at(Duration::from_secs(2)).is_none());
        }
    }

    fn request(id: &str) -> Value {
        json!({
            "serverContent":{"inputTranscription":{"text":"new words"}},
            "toolCall":{"functionCalls":[{
                "name":"delegate_to_agent","id":id,"args":{"request":"new words"}
            }]}
        })
    }

    fn events(effects: &[Effect]) -> Vec<&str> {
        effects
            .iter()
            .map(|effect| match effect {
                Effect::Event(e) => e["type"].as_str().unwrap(),
                _ => panic!("unexpected provider write"),
            })
            .collect()
    }

    #[test]
    fn handoff_closes_input_once_and_preserves_output_until_it_drains() {
        let mut s = streaming();
        let mut packet = request("before");
        packet["serverContent"]["modelTurn"] = json!({"parts":[{"inlineData":{"data":"AQI="}}]});
        packet["goAway"] = json!({"timeLeft":"9s"});
        let before = s.receive(packet.clone(), 0.02).unwrap();
        assert_eq!(
            events(&before),
            [
                "session.output_audio.delta",
                "session.input_transcript.delta",
                "session.delegation.created"
            ]
        );
        assert!(s.machine.request_current("before"));
        s.machine.routing("before");
        let old = json!({"type":"session.commentary.append","content":"before the hold"});
        assert!(s.send_personal(&old, Duration::from_millis(25)).is_empty());
        let mut queued = VecDeque::new();
        for effect in before {
            if let Effect::Event(event) = effect {
                queued.push_back(event);
            }
        }
        discard_input_events(&mut queued);
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0]["type"], "session.output_audio.delta");

        let hold = json!({"type":"oracle_v2.suspend_input"});
        let now = Duration::from_millis(30);
        let end = s.send_personal(&hold, now);
        assert!(matches!(end.as_slice(), [one] if is_end(one)));
        assert!(!s.machine.request_current("before"));
        assert!(!s.machine.due(0.04));
        assert!(s.send_personal(&hold, now).is_empty());
        assert!(s.send_personal(&pcm(), now).is_empty());
        packet["toolCall"] = request("held")["toolCall"].clone();
        packet["serverContent"]["outputTranscription"] = json!({"text":"old reply"});
        packet["serverContent"]["turnComplete"] = json!(true);
        let held = s.receive(packet, 0.05).unwrap();
        assert_eq!(
            events(&held),
            [
                "session.output_audio.delta",
                "session.output_transcript.delta",
                "oracle_v2.gemini_audio_complete"
            ]
        );
        assert!(s.pause_at(Duration::from_secs(2)).is_none());
        let resume = json!({"type":"oracle_v2.resume_input"});
        assert!(s.send_personal(&resume, Duration::from_secs(3)).is_empty());
        assert!(s.receive(request("late"), 3.1).unwrap().is_empty());
        for id in ["before", "held", "late"] {
            assert!(s.machine.finished(id).is_empty());
        }

        let at = Duration::from_millis(3_200);
        // Resume alone cannot let the old provider speak for a new turn.
        assert_eq!(s.microphone, Microphone::HeldWithInput);
        assert!(s.send_personal(&pcm(), at).is_empty());
        assert!(s.machine.rollback_setup("call", &[]).is_some());
        s.microphone = Microphone::Held;
        s.send_personal(&resume, at);
        let fresh = s.send_personal(&pcm(), at);
        assert!(matches!(fresh.as_slice(), [Effect::Audio(_)]));
        // Preparing a write is insufficient, including on a resumable socket.
        assert!(s.receive(request("unwritten"), 3.21).unwrap().is_empty());
        let written = Duration::from_millis(3_220);
        s.microphone = Microphone::Streaming(written);
        assert!(s.send_personal(&resume, written).is_empty());
        for stale in ["before", "held", "late", "unwritten"] {
            assert!(s.receive(request(stale), 3.25).unwrap().is_empty());
        }
        assert_eq!(
            events(&s.receive(request("fresh"), 3.3).unwrap()),
            [
                "session.input_transcript.delta",
                "session.delegation.created"
            ]
        );
        assert!(is_end(&s.pause_at(Duration::from_secs(5)).unwrap()));
    }

    #[test]
    fn an_ordinary_pause_accepts_the_tail_but_a_hold_does_not() {
        let mut s = streaming();
        let at = Duration::from_secs(2);
        assert!(is_end(&s.pause_at(at).unwrap()));
        assert_eq!(
            events(&s.receive(request("tail"), 2.1).unwrap()),
            [
                "session.input_transcript.delta",
                "session.delegation.created"
            ]
        );
        let hold = json!({"type":"oracle_v2.suspend_input"});
        assert!(s.send_personal(&hold, Duration::from_secs(3)).is_empty());
        assert!(s.receive(request("held"), 3.1).unwrap().is_empty());
        let resume = json!({"type":"oracle_v2.resume_input"});
        assert!(s.send_personal(&resume, Duration::from_secs(4)).is_empty());
        assert!(s.receive(request("stale"), 4.1).unwrap().is_empty());
    }

    #[test]
    fn a_hold_during_setup_survives_both_setup_and_replacement() {
        let mut s = connecting();
        let hold = json!({"type":"oracle_v2.suspend_input"});
        assert!(s.send_personal(&hold, Duration::ZERO).is_empty());
        let ack = json!({"setupComplete":{},
            "sessionResumptionUpdate":{"resumable":true,"newHandle":"first"}});
        assert_eq!(
            events(&s.receive(ack.clone(), 0.1).unwrap()),
            ["session.started"]
        );
        assert!(s.send_personal(&pcm(), Duration::from_secs(1)).is_empty());
        assert!(s.machine.resume_setup().is_some());
        let resumed = s.resumed("go_away", ack, Duration::from_secs(2)).unwrap();
        assert_eq!(events(&resumed), ["oracle_v2.provider_observation"]);
        assert!(s.send_personal(&pcm(), Duration::from_secs(3)).is_empty());
        let resume = json!({"type":"oracle_v2.resume_input"});
        assert!(s.send_personal(&resume, Duration::from_secs(4)).is_empty());
        assert!(s.receive(request("early"), 4.1).unwrap().is_empty());
        let fresh = s.send_personal(&pcm(), Duration::from_secs(5));
        assert!(matches!(fresh.as_slice(), [Effect::Audio(_)]));
    }
}
