use super::*;
use clarp_oracle::{ElevenHook, muse};
use serde_json::json;
use tokio::time::Instant as Clock;

const PCM_INTERVAL: Duration = Duration::from_millis(40);
const VAD_TAIL: Duration = Duration::from_millis(840);
const IDLE_PCM_INTERVAL: Duration = Duration::from_secs(20);
/// How long a request of the voice waits for the user's words it was made from.
const WORDS_WITHIN: Duration = Duration::from_secs(10);

pub(super) struct Connection {
    pub(super) session: muse::Session,
    address: String,
    opened: Clock,
    socket_opened: Clock,
    next_silence: Clock,
    last_audio: Option<Clock>,
    reconnects: u32,
    billed: Duration,
    metered: bool,
    /// The request that waits for its words, and since when.
    wordless: Option<(String, Clock)>,
}

pub(super) async fn open(app: &App, choice: &Value, direct: bool) -> Option<Upstream> {
    let key = app.ears.key("muse")?;
    let voice = choice["muse"]["voice"].as_str()?;
    let address = match app.config.muse_realtime_endpoint.as_str() {
        "" => muse::ADDRESS,
        address => address,
    };
    let socket = connect(address)
        .await
        .inspect_err(|error| {
            error.record(app, "muse", MUSE_MODEL, std::slice::from_ref(&key));
        })
        .ok()?;
    let now = Clock::now();
    Some(Upstream {
        socket,
        protocol: Protocol::Muse(Box::new(Connection {
            session: muse::Session::new(voice.to_owned(), direct),
            address: address.to_owned(),
            opened: now,
            socket_opened: now,
            next_silence: now + IDLE_PCM_INTERVAL,
            last_audio: None,
            reconnects: 0,
            billed: Duration::ZERO,
            metered: false,
            wordless: None,
        })),
        events: VecDeque::new(),
        failures: Vec::new(),
        secrets: vec![key],
    })
}

impl Connection {
    pub(super) fn setup_deadline(&self) -> Option<Clock> {
        (!self.session.ready()).then_some(self.socket_opened + Duration::from_secs(20))
    }

    /// Time passed: a request whose words did not come is answered, so that the voice does not
    /// wait for it in silence.
    pub(super) fn passes(&mut self, now: Clock) -> Vec<Effect> {
        let Some(id) = self.session.wordless() else {
            self.wordless = None;
            return Vec::new();
        };
        match &self.wordless {
            Some((held, since)) if held == id => {
                if now.saturating_duration_since(*since) < WORDS_WITHIN {
                    return Vec::new();
                }
            }
            _ => {
                self.wordless = Some((id.to_owned(), now));
                return Vec::new();
            }
        }
        self.wordless = None;
        realtime::convert_effects(self.session.give_up_on_words())
    }

    /// The Host read nothing for this long: that time is not the provider's.
    pub(super) fn excuse(&mut self, away: Duration) {
        if let Some((_, since)) = &mut self.wordless {
            *since += away;
        }
    }

    pub(super) fn silence_at(&self) -> Option<Clock> {
        self.session.ready().then_some(self.next_silence)
    }

    pub(super) fn silence(&mut self) -> Vec<Effect> {
        let now = Clock::now();
        self.next_silence = now
            + if self.last_audio.is_some_and(|at| now - at < VAD_TAIL) {
                PCM_INTERVAL
            } else {
                IDLE_PCM_INTERVAL
            };
        // PCM16 mono, 24 kHz, 40 ms. Zeros cannot create a user turn.
        self.send_audio(&json!({
            "type":"session.input_audio.append",
            "audio":"A".repeat(2560)
        }))
    }

    fn send_audio(&mut self, event: &Value) -> Vec<Effect> {
        realtime::convert_effects(self.session.send(event, "", MUSE_MODEL))
    }

    pub(super) fn send(&mut self, event: &Value, key: &str) -> Vec<Effect> {
        let mut effects = realtime::convert_effects(self.session.send(event, key, MUSE_MODEL));
        match event["type"].as_str() {
            Some("session.close") if !effects.is_empty() => {
                effects.insert(0, Effect::Event(self.usage()));
            }
            Some("session.start") if !effects.is_empty() => {
                self.socket_opened = Clock::now();
                self.metered = true;
            }
            Some("session.input_audio.append") if !effects.is_empty() => {
                let now = Clock::now();
                self.last_audio = Some(now);
                self.next_silence = now + PCM_INTERVAL * 2;
            }
            _ => {}
        }
        effects
    }

    pub(super) fn receive(&mut self, event: &Value) -> Vec<Effect> {
        let elapsed = self
            .opened
            .elapsed()
            .as_millis()
            .try_into()
            .unwrap_or(i64::MAX);
        realtime::convert_effects(self.session.receive(event, MUSE_MODEL, elapsed))
    }

    pub(super) fn hook(&mut self, hook: Hook) -> Vec<Effect> {
        realtime::convert_effects(self.session.hook(match hook {
            Hook::LocalInterrupt => ElevenHook::LocalInterrupt,
            Hook::DelegationRouting(id) => ElevenHook::DelegationRouting(id),
            Hook::DelegationFinished(id) => ElevenHook::DelegationFinished(id),
        }))
    }

    pub(super) fn usage(&self) -> Value {
        let current = if self.metered {
            self.socket_opened.elapsed()
        } else {
            Duration::ZERO
        };
        let seconds = (self.billed + current).as_secs_f64();
        json!({"type":"oracle_v2.usage","billing":"muse_api","scope":"voice_only",
            "seconds":seconds,"voice_estimate_usd":seconds * 0.02 / 60.0,
            "reconnects":self.reconnects})
    }
}

impl Upstream {
    pub fn is_muse(&self) -> bool {
        matches!(self.protocol, Protocol::Muse(_))
    }

    pub(super) async fn reconnect_muse(
        &mut self,
        fragments: &[Fragment],
        handoff: bool,
    ) -> Result<bool, ()> {
        let Protocol::Muse(s) = &mut self.protocol else {
            return Ok(false);
        };
        // Retry one live transport failure without replaying audio or tools.
        // Stop repeated failures before a replacement can loop.
        if !s.session.ready()
            || (!handoff && s.reconnects > 0 && s.socket_opened.elapsed() < Duration::from_secs(30))
        {
            return Ok(false);
        }
        let Some(mut session) = s.session.restarting() else {
            return Ok(false);
        };
        let history: Vec<_> = fragments.iter().rev().take(24).rev()
            .filter(|fragment| matches!(fragment.role.as_str(), "user" | "assistant") && !fragment.text.trim().is_empty())
            .map(|fragment| json!({"role":fragment.role,"text":clarp_oracle::shown(&fragment.text, 400)}))
            .collect();
        if !history.is_empty() {
            session["preseeded_history"] = json!(history);
        }
        s.billed += s.socket_opened.elapsed();
        s.metered = false;
        let _ = tokio::time::timeout(Duration::from_secs(1), self.socket.close(None)).await;
        let mut socket = connect(&s.address)
            .await
            .map_err(|failure| self.failures.push(failure))?;
        let setup = muse::handshake(session, &self.secrets[0], MUSE_MODEL);
        s.socket_opened = Clock::now();
        s.metered = true;
        let ack = exchange(&mut socket, setup, |value| {
            Ok(value["type"] == "session.created" && value["message"]["type"] == "session.created")
        })
        .await
        .map_err(|failure| self.failures.push(failure))?;
        self.socket = socket;
        s.reconnects += 1;
        s.last_audio = None;
        s.next_silence = Clock::now() + IDLE_PCM_INTERVAL;
        discard_input_events(&mut self.events);
        self.events
            .push_back(json!({"type":"oracle_v2.realtime_input","item_id":null}));
        self.events
            .push_back(json!({"type":"session.output_audio.interrupted"}));
        self.events.extend(
            s.receive(&ack)
                .into_iter()
                .filter_map(|effect| match effect {
                    Effect::Event(event) => Some(event),
                    _ => None,
                }),
        );
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_waits_ten_seconds_for_its_words_and_each_has_its_own_time() {
        let opened = Clock::now();
        let mut line = Connection {
            session: muse::Session::new("rain".into(), false),
            address: String::new(),
            opened,
            socket_opened: opened,
            next_silence: opened,
            last_audio: None,
            reconnects: 0,
            billed: Duration::ZERO,
            metered: false,
            wordless: None,
        };
        let told = |line: &mut Connection, kind: &str, mut message: Value| {
            message["type"] = json!(kind);
            line.receive(&json!({"type":kind,"message":message}))
        };
        line.send(&json!({"type":"session.start","session":{}}), "key");
        told(&mut line, "session.created", json!({}));
        let asks = |line: &mut Connection, item: &str, id: &str| {
            let spoken = json!({"item_id":item});
            told(line, "input_audio_buffer.speech_started", spoken.clone());
            told(line, "input_audio_buffer.committed", spoken);
            let request = json!({"delegation_id":id});
            told(line, "conversation.delegation.created", request);
        };
        asks(&mut line, "one", "first");
        assert!(line.passes(opened).is_empty());
        // The user spoke again: the next request has a time of its own.
        asks(&mut line, "two", "second");
        let later = opened + WORDS_WITHIN;
        assert!(line.passes(later).is_empty());
        line.excuse(Duration::from_secs(1));
        assert!(line.passes(later + WORDS_WITHIN).is_empty());
        let over = later + WORDS_WITHIN + Duration::from_secs(1);
        let answered = line.passes(over);
        assert!(
            matches!(&answered[..], [Effect::Send(output), Effect::Send(_)]
            if output["message"]["item"]["delegation_id"] == "second")
        );
        assert!(line.passes(over + WORDS_WITHIN).is_empty(), "once");
    }
}
