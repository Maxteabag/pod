//! Narrow translation between the phone and the gateway. Do not forward
//! arbitrary clientContent, model configuration, context, or function calls.

use clarp_kernel::oracle::conversation::audible;
use clarp_kernel::oracle::gemini::{self, Effect, Gemini, ManagedFunctions};
use clarp_kernel::python::{b64decode, b64encode, strip};
use serde_json::{Value, json};
use std::f64::consts::PI;
use std::sync::LazyLock;

const TAPS: usize = 31;

// Two fractional-delay low-pass filters. The output clock advances 1.5 input
// samples per tick. Keep the delay line and phase across phone packet boundaries.
static FILTERS: LazyLock<[[f64; TAPS]; 2]> = LazyLock::new(|| {
    std::array::from_fn(|phase| {
        let mut taps: [f64; TAPS] = std::array::from_fn(|i| {
            let x = i as f64 - 15.0 + phase as f64 / 2.0;
            let window = 0.5 - 0.5 * (2.0 * PI * i as f64 / (TAPS - 1) as f64).cos();
            // 7 kHz cutoff, below the 8 kHz Nyquist limit.
            let width = 7.0 / 12.0;
            window
                * if x == 0.0 {
                    width
                } else {
                    (PI * width * x).sin() / (PI * x)
                }
        });
        let gain = taps.iter().sum::<f64>();
        for tap in &mut taps {
            *tap /= gain;
        }
        taps
    })
});

/// Typed words authorize a function without reopening the microphone to
/// delayed transcriptions. A hold or interrupt retires both kinds of input.
#[derive(Default, PartialEq, Eq)]
enum Source {
    #[default]
    Speech,
    Text {
        answered: bool,
    },
    /// Fresh sound after typing. Wait for actual words before superseding text.
    ResumingSpeech,
    Retired,
}

#[derive(Default)]
pub(in crate::oracle) struct Input {
    pub(super) thread: Option<super::exposure::CallThread>,
    samples: [f64; TAPS],
    phase: usize,
    source: Source,
    functions: ManagedFunctions,
    stream_open: bool,
    held: bool,
}

impl Input {
    pub(in crate::oracle) fn setup(effects: &[Effect]) -> Result<Value, ()> {
        let [Effect::Send(frame)] = effects else {
            return Err(());
        };
        let words = frame["setup"]["systemInstruction"]["parts"][0]["text"]
            .as_str()
            .ok_or(())?;
        let words = &words[..words.floor_char_boundary(32_768)];
        Ok(json!({"setup":{"podOracle":{"version":1,"instructions":words}}}))
    }

    fn convert(&mut self, data: &str) -> Result<Option<String>, ()> {
        let bytes = b64decode(data).ok_or(())?;
        if bytes.is_empty() || !bytes.len().is_multiple_of(2) {
            return Err(());
        }
        let mut pcm = Vec::with_capacity(bytes.len());
        for &pair in bytes.as_chunks::<2>().0 {
            self.samples.rotate_right(1);
            self.samples[0] = f64::from(i16::from_le_bytes(pair));
            self.phase = (self.phase + 1) % 3;
            if self.phase == 1 {
                continue;
            }
            let filter = &FILTERS[usize::from(self.phase == 0)];
            let value: f64 = self.samples.iter().zip(filter).map(|(s, c)| s * c).sum();
            pcm.extend_from_slice(&(value.round() as i16).to_le_bytes());
        }
        // After text the filter can still ring from the preceding speech.
        // Silent phone samples alone cannot reopen the transcript stream.
        match self.source {
            Source::Retired if audible(&pcm) => self.source = Source::Speech,
            Source::Text { .. } if audible(&pcm) && audible(&bytes) => {
                self.source = Source::ResumingSpeech
            }
            _ => {}
        }
        Ok((!pcm.is_empty()).then(|| b64encode(&pcm)))
    }

    pub(in crate::oracle) fn retire(&mut self) -> Vec<Effect> {
        self.samples.fill(0.);
        self.phase = 0;
        self.source = Source::Retired;
        if std::mem::take(&mut self.stream_open) {
            vec![Effect::Send(
                json!({"realtimeInput":{"audioStreamEnd":true}}),
            )]
        } else {
            Vec::new()
        }
    }

    pub(in crate::oracle) fn send(
        &mut self,
        voice: &mut Gemini,
        event: &Value,
        now: f64,
    ) -> Result<Vec<Effect>, ()> {
        let message = match event["type"].as_str() {
            Some("oracle_v2.suspend_input") => {
                self.held = true;
                return Ok(self.retire());
            }
            Some("oracle_v2.resume_input") => {
                self.held = false;
                return Ok(Vec::new());
            }
            _ if self.held => return Ok(Vec::new()),
            Some("session.input_audio.append") => {
                let Some(data) = self.convert(event["audio"].as_str().ok_or(())?)? else {
                    return Ok(Vec::new());
                };
                self.stream_open = true;
                json!({"realtimeInput":{"audio":{"mimeType":"audio/pcm;rate=16000","data":data}}})
            }
            Some("session.input_text.append") => {
                let text = event["text"].as_str().ok_or(())?;
                let send = Effect::Send(json!({"realtimeInput":{"text":text}}));
                // Consecutive appends can still complete one typed sentence.
                let kind = if matches!(self.source, Source::Text { answered: false }) {
                    "session.input_transcript.delta"
                } else {
                    self.source = Source::Text { answered: false };
                    voice.begin_managed_input();
                    Gemini::MANAGED_INPUT_START
                };
                let ms = (now * 1000.) as i64;
                return Ok(vec![
                    send,
                    Effect::Event(json!({
                        "type":kind,"delta":text,
                        "event_id":crate::ids::hex(16),"start_ms":ms,"end_ms":ms
                    })),
                ]);
            }
            Some("session.input_audio.end")
                if self.stream_open || self.source != Source::Retired =>
            {
                self.stream_open = false;
                self.samples.fill(0.);
                self.phase = 0;
                json!({"realtimeInput":{"audioStreamEnd":true}})
            }
            // Provider context injection is not part of the centralized protocol.
            _ => return Ok(Vec::new()),
        };
        Ok(vec![Effect::Send(message)])
    }

    pub(in crate::oracle) fn phone(raw: &str) -> Option<Value> {
        let event: Value = serde_json::from_str(raw).ok()?;
        match event["type"].as_str()? {
            "session.input_text.append" => {
                let text = event["text"].as_str()?;
                (!text.trim().is_empty() && text.len() <= 16_384)
                    .then(|| json!({"type":"session.input_text.append","text":text}))
            }
            "session.input_audio.end" => Some(json!({"type":"session.input_audio.end"})),
            _ => None,
        }
    }

    pub(in crate::oracle) fn receive(
        &mut self,
        voice: &mut Gemini,
        mut frame: Value,
        now: f64,
        id: impl FnMut() -> String,
    ) -> Result<Vec<Effect>, ()> {
        self.prepare_reply(&mut frame)?;
        // Only words that survived cancellation and replay checks can
        // start speech again. A function in this same frame belongs to them.
        let first = self.source == Source::ResumingSpeech
            && frame["serverContent"]["inputTranscription"]["text"]
                .as_str()
                .is_some_and(|s| !strip(s).is_empty());
        if first {
            self.source = Source::Speech;
            voice.begin_managed_input();
        }
        let mut effects = voice.message(&frame, now, id);
        if first {
            for effect in &mut effects {
                if let Effect::Event(event) = effect
                    && event["type"] == "session.input_transcript.delta"
                {
                    event["type"] = json!(Gemini::MANAGED_INPUT_START);
                }
            }
        }
        effects.extend(gemini::playback_boundary(&frame));
        Ok(effects)
    }

    fn prepare_reply(&mut self, event: &mut Value) -> Result<(), ()> {
        if !self.valid_reply(event) {
            return Err(());
        }
        let take_words = self
            .functions
            .prepare(event, self.held || self.source == Source::Retired)
            .map_err(|_| ())?;
        let Some(content) = event
            .get_mut("serverContent")
            .and_then(Value::as_object_mut)
        else {
            return Ok(());
        };
        // Keep playback, cancellation and usage independent of input authority.
        if !take_words || matches!(self.source, Source::Text { .. }) {
            content.remove("inputTranscription");
        }
        if !content.contains_key("outputTranscription")
            && let Some(parts) = content
                .get("modelTurn")
                .and_then(|turn| turn["parts"].as_array())
        {
            let words: String = parts
                .iter()
                .filter(|p| p["thought"] != true)
                .filter_map(|p| p["text"].as_str())
                .collect();
            if !words.is_empty() {
                content.insert("outputTranscription".into(), json!({"text":words}));
            }
        }
        if let Source::Text { answered } = &mut self.source
            && content
                .get("outputTranscription")
                .and_then(|t| t["text"].as_str())
                .is_some_and(|s| !strip(s).is_empty())
        {
            *answered = true;
        }
        Ok(())
    }

    fn valid_reply(&self, event: &Value) -> bool {
        if let Some(tool) = event.get("toolCall") {
            let Some(calls) = tool["functionCalls"].as_array() else {
                return false;
            };
            if calls.is_empty()
                || calls.iter().any(|call| {
                    call["name"] != "delegate_to_agent"
                        || !call["id"]
                            .as_str()
                            .is_some_and(|id| !id.is_empty() && id.len() <= 256)
                        || !call["args"]["request"]
                            .as_str()
                            .is_some_and(|s| !s.trim().is_empty())
                })
            {
                return false;
            }
        }
        if ["error", "setupComplete", "goAway"]
            .iter()
            .any(|key| event.get(key).is_some())
        {
            return false;
        }
        let parts = &event["serverContent"]["modelTurn"]["parts"];
        parts.as_array().is_none_or(|parts| {
            parts.iter().all(|part| {
                let Some(audio) = part.get("inlineData") else {
                    return true;
                };
                audio["mimeType"] == "audio/pcm;rate=24000"
                    && audio["data"]
                        .as_str()
                        .and_then(b64decode)
                        .is_some_and(|bytes| !bytes.is_empty() && bytes.len().is_multiple_of(2))
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clarp_kernel::oracle::conversation::{
        Begin, Conversation, Hook, Ids, Now, Strategy, Thread, Wire,
    };
    use clarp_kernel::oracle::routing::{Fed, Route, Step};

    mod typed;

    #[test]
    fn oracle_profile_limits_utf8_and_forwards_only_instructions() {
        for (prefix, expected) in [(32_764, 32_768), (32_765, 32_765), (32_768, 32_768)] {
            let words = format!("{}🌍tail", "a".repeat(prefix));
            let effect = Effect::Send(json!({"setup":{
                "model":"not-forwarded",
                "generationConfig":{"voice":"not-forwarded"},
                "tools":[{"functionDeclarations":[]}],
                "systemInstruction":{"parts":[{"text":words},{"text":"not-forwarded"}]}
            }}));
            assert_eq!(
                Input::setup(&[effect]),
                Ok(json!({"setup":{"podOracle":{
                    "version":1,"instructions":&words[..expected]
                }}}))
            );
        }
        assert!(Input::setup(&[Effect::Send(json!({"setup":{}}))]).is_err());
    }

    #[test]
    fn hold_clears_converter_and_text_without_ending_a_new_managed_turn() {
        let mut input = Input::default();
        let mut voice = gateway();
        let audio = json!({"type":"session.input_audio.append","audio":"AAAAAA=="});
        let text = json!({"type":"session.input_text.append","text":"new words"});
        let end = json!({"type":"session.input_audio.end"});
        assert!(input.send(&mut voice, &audio, 0.).is_ok());
        assert_ne!(input.phase, 0);
        let hold = json!({"type":"oracle_v2.suspend_input"});
        assert!(matches!(input.send(&mut voice, &hold, 1.), Ok(events)
            if matches!(events.as_slice(), [Effect::Send(frame)] if frame["realtimeInput"]["audioStreamEnd"]==true)));
        assert!(matches!(input.send(&mut voice, &hold, 1.), Ok(events) if events.is_empty()));
        assert_eq!(input.phase, 0);
        for msg in [&text, &end, &audio] {
            assert!(matches!(input.send(&mut voice, msg, 2.), Ok(events) if events.is_empty()));
        }
        let resume = json!({"type":"oracle_v2.resume_input"});
        assert!(matches!(input.send(&mut voice, &resume, 3.), Ok(events) if events.is_empty()));
        assert!(matches!(input.send(&mut voice, &audio, 3.1), Ok(events) if events.len() == 1));
        assert!(matches!(input.send(&mut voice, &end, 3.2), Ok(events) if events.len() == 1));
        assert!(matches!(input.send(&mut voice, &end, 3.3), Ok(events) if events.is_empty()));
        let mut stale = json!({"serverContent":{"inputTranscription":{"text":"old"},
            "outputTranscription":{"text":"still playing"}},
            "toolCall":{"functionCalls":[{"name":"delegate_to_agent","id":"x","args":{"request":"old"}}]},
            "toolCallCancellation":{"ids":["x"]}});
        assert!(input.prepare_reply(&mut stale).is_ok());
        assert!(stale.get("toolCall").is_none());
        assert!(stale["serverContent"].get("inputTranscription").is_none());
        assert_eq!(
            stale["serverContent"]["outputTranscription"]["text"],
            "still playing"
        );
        assert_eq!(stale["toolCallCancellation"]["ids"][0], "x");
        assert!(matches!(input.send(&mut voice, &text, 4.), Ok(events)
            if matches!(events.as_slice(),[Effect::Send(frame),Effect::Event(event)]
                if frame["realtimeInput"]["text"]=="new words" && event["delta"]=="new words")));
        assert!(matches!(input.send(&mut voice, &end, 5.), Ok(events)
            if matches!(events.as_slice(),[Effect::Send(frame)] if frame["realtimeInput"]["audioStreamEnd"]==true)));
    }

    fn gateway() -> Gemini {
        let mut voice = Gemini::new("model".into(), "managed".into(), 0.);
        voice.send(&json!({"type":"session.start"}), 0.);
        let ack = json!({"setupComplete":{}, "podOracleReady":1});
        voice.message(&ack, 0., String::new);
        voice
    }

    fn batch(ids: &[&str]) -> Value {
        let calls: Vec<_> = ids
            .iter()
            .map(|id| {
                json!({"id":id,"name":"delegate_to_agent","args":{"request":"private request"}})
            })
            .collect();
        json!({"toolCall":{"functionCalls":calls}})
    }

    fn request(id: &str) -> Value {
        let mut frame = batch(&[id]);
        frame["serverContent"] = json!({"inputTranscription":{"text":"private transcript"}});
        frame
    }

    fn empty_reply(voice: &mut Gemini, id: &str) {
        assert!(!voice.request_current(id));
        assert_eq!(voice.next_abandoned(), Some(id));
        let effects = voice.finished(id);
        assert!(
            matches!(effects.as_slice(), [Effect::Send(reply)] if *reply == json!({
                "toolResponse":{"functionResponses":[{
                    "id":id, "name":"delegate_to_agent",
                    "response":{"result":"","scheduling":"WHEN_IDLE"}
                }]}
            }))
        );
        assert!(voice.finished(id).is_empty());
    }

    #[test]
    fn held_functions_owe_only_ids_even_after_resume_until_fresh_input() {
        let mut input = Input::default();
        let mut voice = gateway();
        for (control, id) in [
            ("oracle_v2.suspend_input", "held"),
            ("oracle_v2.resume_input", "after"),
        ] {
            assert!(input.send(&mut voice, &json!({"type":control}), 1.).is_ok());
            let mut blocked = request(id);
            blocked["serverContent"]["outputTranscription"] = json!({"text":"playing"});
            blocked["usageMetadata"] = json!({"thoughtsTokenCount":1});
            assert!(input.prepare_reply(&mut blocked).is_ok());
            assert!(blocked.get("toolCall").is_none());
            assert!(!blocked.to_string().contains("private"));
            let effects = voice.message(&blocked, 2., String::new);
            assert!(
                matches!(effects.as_slice(), [Effect::Event(usage), Effect::Event(playback)]
                if usage["type"] == "session.usage.updated"
                    && playback["type"] == "session.output_transcript.delta"
                    && playback["delta"] == "playing")
            );
            empty_reply(&mut voice, id);
        }
        let text = json!({"type":"session.input_text.append","text":"fresh"});
        assert!(input.send(&mut voice, &text, 3.).is_ok());
        // A new gateway slot for an old ID can close, but cannot route again.
        let mut replay = request("held");
        assert!(input.prepare_reply(&mut replay).is_ok());
        assert!(voice.message(&replay, 4., String::new).is_empty());
        empty_reply(&mut voice, "held");
        let mut fresh = request("fresh");
        fresh["serverContent"]["inputTranscription"]["text"] = json!("fresh");
        assert!(input.prepare_reply(&mut fresh).is_ok());
        let effects = voice.message(&fresh, 5., String::new);
        assert!(matches!(effects.as_slice(), [Effect::Event(e)]
            if e["type"] == "session.delegation.created" && e["delegation"]["id"] == "fresh"));
        assert!(voice.request_current("fresh") && voice.next_abandoned().is_none());
    }

    #[test]
    fn a_held_cancellation_cannot_be_answered_or_replayed() {
        let mut input = Input::default();
        let mut voice = gateway();
        let _ = input.retire();
        let mut held = request("held");
        assert!(input.prepare_reply(&mut held).is_ok());
        assert!(voice.message(&held, 1., String::new).is_empty());
        assert_eq!(voice.next_abandoned(), Some("held"));
        let mut cancel = json!({"toolCallCancellation":{"ids":["held","later"]}});
        assert!(input.prepare_reply(&mut cancel).is_ok());
        assert!(voice.message(&cancel, 2., String::new).is_empty());
        assert!(voice.next_abandoned().is_none());
        assert!(voice.finished("held").is_empty());
        let text = json!({"type":"session.input_text.append","text":"fresh"});
        assert!(input.send(&mut voice, &text, 3.).is_ok());
        for id in ["held", "later"] {
            let mut replay = request(id);
            assert!(input.prepare_reply(&mut replay).is_ok());
            assert!(voice.message(&replay, 4., String::new).is_empty());
            assert!(!voice.request_current(id) && voice.finished(id).is_empty());
        }
        // The callback has an ID for withdrawal, never permission to act
        // on the typed input while a possible correction is missing.
        let mut mixed = correction("fresh", "held");
        mixed["toolCall"]["functionCalls"][0]["args"]["request"] = json!("fresh");
        mixed["serverContent"]["outputTranscription"] = json!({"text":"playing"});
        mixed["usageMetadata"] = json!({"thoughtsTokenCount":1});
        assert!(input.prepare_reply(&mut mixed).is_ok());
        assert!(!mixed.to_string().contains("private"));
        assert!(mixed["serverContent"].get("inputTranscription").is_none());
        let effects = voice.message(&mixed, 5., String::new);
        let [
            Effect::Event(usage),
            Effect::Event(playback),
            Effect::Event(e),
        ] = effects.as_slice()
        else {
            panic!("expected usage, playback and one callback");
        };
        assert_eq!(usage["type"], "session.usage.updated");
        assert_eq!(playback["type"], "session.output_transcript.delta");
        assert_eq!(playback["delta"], "playing");
        assert_eq!(e["type"], "session.delegation.created");
        assert_eq!(e["delegation"], json!({"id":"fresh","request":""}));
        assert!(!voice.request_current("fresh"));
        assert!(voice.next_abandoned().is_none());
        let mut cancel = json!({"toolCallCancellation":{"ids":["fresh"]}});
        assert!(input.prepare_reply(&mut cancel).is_ok());
        assert!(voice.message(&cancel, 6., String::new).is_empty());
        assert!(voice.finished("fresh").is_empty());
    }

    #[test]
    fn a_replay_cannot_replace_a_live_reply_or_release_it_after_cancellation() {
        for cancelled in [false, true] {
            let mut input = Input::default();
            let mut voice = gateway();
            let mut first = request("active");
            assert!(input.prepare_reply(&mut first).is_ok());
            voice.message(&first, 1., String::new);
            voice.routing("active");
            let part = json!({"type":"session.commentary.append","content":"pending answer"});
            assert!(voice.send(&part, 2.).is_empty());
            let mut replay = request("active");
            assert!(input.prepare_reply(&mut replay).is_ok());
            assert!(voice.message(&replay, 3., String::new).is_empty());
            assert!(voice.request_current("active") && voice.next_abandoned().is_none());
            if cancelled {
                let mut cancel = json!({"toolCallCancellation":{"ids":["active"]}});
                assert!(input.prepare_reply(&mut cancel).is_ok());
                assert!(voice.message(&cancel, 4., String::new).is_empty());
            }
            let effects = voice.finished("active");
            if cancelled {
                // Neither a response to a withdrawn ID nor standalone speech.
                assert!(effects.is_empty());
            } else {
                assert!(matches!(effects.as_slice(), [Effect::Send(reply)]
                    if reply["toolResponse"]["functionResponses"][0]["response"]["result"]
                        == "pending answer"));
            }
            assert!(voice.next_abandoned().is_none() && voice.finished("active").is_empty());
        }
    }

    struct Direct {
        input: Input,
        voice: Gemini,
        replies: Vec<Value>,
    }

    impl Wire for Direct {
        fn phone(&mut self, _: Value) {}

        fn voice(&mut self, event: Value) {
            if event["type"] == "session.input_audio.append" {
                assert!(
                    matches!(self.input.send(&mut self.voice, &event, 0.), Ok(frames)
                    if matches!(frames.as_slice(), [Effect::Send(_)]))
                );
            } else {
                assert!(self.voice.send(&event, 0.).is_empty());
            }
        }

        fn hook(&mut self, hook: Hook) {
            match hook {
                Hook::DelegationRouting(id) => {
                    assert!(self.voice.request_current(&id));
                    self.voice.routing(&id);
                }
                Hook::DelegationFinished(id) => {
                    for effect in self.voice.finished(&id) {
                        let Effect::Send(frame) = effect else {
                            panic!("unexpected function effect");
                        };
                        self.replies
                            .push(frame["toolResponse"]["functionResponses"][0].clone());
                    }
                }
                Hook::LocalInterrupt => panic!("unexpected interrupt"),
            }
        }
    }

    fn at(ms: i64) -> Now {
        Now { ms, wall_ms: ms }
    }

    impl Direct {
        fn open() -> (Self, Conversation) {
            let mut talk = Conversation::begin(
                Begin {
                    provider_session: "call",
                    principal: "phone",
                    strategy: Strategy::DirectContact,
                    contact: "agent",
                    direct_prefix: "direct",
                    thread: Thread {
                        thread_id: "thread",
                        saved: &Value::Null,
                        work: &[],
                        contexts: &[],
                        told: &[],
                    },
                    ids: Ids::new("test"),
                },
                0,
            );
            talk.use_gemini();
            talk.without_earcons();
            let link = Self {
                input: Input::default(),
                voice: gateway(),
                replies: Vec::new(),
            };
            (link, talk)
        }

        fn packet(&mut self, talk: &mut Conversation, frame: Value, ms: i64) {
            let mut n = 0;
            let events = self
                .input
                .receive(&mut self.voice, frame, ms as f64 / 1_000., || {
                    n += 1;
                    format!("{ms}-{n}")
                });
            let Ok(events) = events else {
                panic!("invalid managed frame");
            };
            for effect in events {
                let Effect::Event(event) = effect else {
                    panic!("unexpected write before the finish hook");
                };
                talk.voice(&event, self, at(ms));
            }
            if talk.routing() != 0 {
                self.voice.withdraw_cancelled(talk, at(ms));
            }
        }

        fn microphone(&mut self, talk: &mut Conversation, ms: i64) {
            let audio = b64encode(&1_000_i16.to_le_bytes().repeat(480));
            let event = json!({"type":"session.input_audio.append","audio":audio});
            talk.phone(&event.to_string(), self, at(ms));
        }

        fn begin(&mut self, talk: &mut Conversation, id: &str, ms: i64, expected: Step) -> Route {
            assert_eq!(talk.next_wanted().as_deref(), Some(id));
            let mut route = talk.route(id);
            assert_eq!(
                talk.route_step(&mut route, Fed::Begin, &[], self, at(ms)),
                expected
            );
            route
        }

        fn handoff(&mut self, talk: &mut Conversation, id: &str, words: &str) {
            let now = at(talk.quiet_at());
            let mut route = self.begin(talk, id, now.ms, Step::Wait);
            let operation = format!("accepted-{id}");
            let receipt = clarp_kernel::oracle::tools::handed("accepted", &operation, "agent");
            let mut feed = |fed: Fed<'_>| talk.route_step(&mut route, fed, &[], self, now);
            assert!(matches!(feed(QUIET), Step::Write(_)));
            let Step::Do { arguments, .. } = feed(Fed::Written("path")) else {
                panic!("expected a direct handoff");
            };
            let request = arguments["request"].as_str().unwrap_or_default();
            assert_eq!(
                request
                    .split_once("Current user message, verbatim:\n")
                    .and_then(|(_, text)| text.split_once("\n\n<oracle-reference-data>"))
                    .map(|(text, _)| text),
                Some(words)
            );
            assert_eq!(feed(Fed::Receipt(&receipt)), Step::Over);
            assert_eq!(talk.begun().len(), 1);
            assert!(
                matches!(self.replies.as_slice(), [reply] if reply["id"] == id
                && reply["response"]["result"].as_str()
                    .is_some_and(|s| s.contains(operation.as_str())))
            );
            self.replies.clear();
        }

        fn close_unbound(&mut self, talk: &mut Conversation, id: &str, ms: i64) {
            assert!(!self.voice.request_current(id) && !talk.route_current(id));
            self.begin(talk, id, ms, Step::Over);
            assert_eq!(
                self.replies,
                [json!({"id":id,"name":"delegate_to_agent",
                    "response":{"result":"","scheduling":"WHEN_IDLE"}})]
            );
            self.replies.clear();
            assert!(self.voice.finished(id).is_empty() && talk.begun().is_empty());
        }

        fn clarify_suffix(&mut self, talk: &mut Conversation, ms: i64) {
            let mut suffix = batch(&["z"]);
            suffix["serverContent"] = json!({"inputTranscription":{"text":"archive the report"}});
            self.packet(talk, suffix, ms);
            assert_eq!(talk.quiet_at(), ms + 1_000);
            let mut route = self.begin(talk, "z", ms + 1, Step::Wait);
            assert_eq!(
                talk.route_step(&mut route, QUIET, &[], self, at(ms + 1_000)),
                Step::Over
            );
            assert!(talk.begun().is_empty() && talk.wanted().is_empty());
            assert_eq!(
                (talk.routing(), talk.routed_revision()),
                (0, talk.revision())
            );
            assert!(
                matches!(self.replies.as_slice(), [reply] if reply["id"] == "z"
                && reply["response"]["scheduling"] == "WHEN_IDLE"
                && reply["response"]["result"].as_str().is_some_and(|s|
                    s.contains("repeat the full request") && !s.contains("archive")))
            );
            self.replies.clear();
        }
    }

    const QUIET: Fed<'static> = Fed::Quiet {
        roster: &Value::Null,
        contact_there: true,
    };

    fn correction(first: &str, second: &str) -> Value {
        let mut frame = batch(&[first, second]);
        frame["serverContent"] = json!({"inputTranscription":{"text":"Actually, leave it alone."}});
        frame
    }

    #[test]
    fn a_mixed_correction_cannot_dispatch_earlier_speech() {
        for mixed in [
            correction("x", "y"),
            correction("y", "x"),
            batch(&["x", "y"]),
        ] {
            let (mut link, mut talk) = Direct::open();
            link.packet(&mut talk, request("x"), 1);
            link.handoff(&mut talk, "x", "private transcript");
            let prefix = json!({"serverContent":{
                "inputTranscription":{"text":"Archive the report."}
            }});
            link.packet(&mut talk, prefix, 2_000);
            assert!(talk.revision() > talk.routed_revision());
            link.packet(&mut talk, mixed, 2_100);
            assert_eq!(talk.revision(), 2);
            assert_eq!(talk.routed_revision(), 2);
            empty_reply(&mut link.voice, "x");
            link.close_unbound(&mut talk, "y", 3_101);
            assert!(talk.wanted().is_empty());

            // Neither replaying Y nor offering a third ID can recover the prefix.
            link.packet(&mut talk, request("y"), 3_200);
            empty_reply(&mut link.voice, "y");
            link.packet(&mut talk, batch(&["z"]), 3_300);
            assert!(!talk.route_current("z"));
            link.begin(&mut talk, "z", 3_301, Step::Over);
            assert!(talk.begun().is_empty());
            link.replies.clear();

            // A new audible turn separates this request from the withheld one.
            link.microphone(&mut talk, 3_350);
            let words = json!({"serverContent":{"inputTranscription":{"text":"Check the notes."}}});
            link.packet(&mut talk, words, 3_400);
            link.packet(&mut talk, batch(&["fresh"]), 3_500);
            link.handoff(&mut talk, "fresh", "Check the notes.");
        }
    }

    #[test]
    fn a_mixed_callback_between_deltas_cannot_authorize_only_the_suffix() {
        for ids in [["x", "y"], ["y", "x"]] {
            // Cover a split inside a single fragment and a delayed transcript
            // after the merge window, both without fresh microphone input.
            for (ms, cancel_y) in [(2_300, false), (4_300, true)] {
                let (mut link, mut talk) = Direct::open();
                link.packet(&mut talk, request("x"), 1);
                link.handoff(&mut talk, "x", "private transcript");
                let prefix = json!({"serverContent":{"inputTranscription":{"text":"Do not "}}});
                link.packet(&mut talk, prefix, 2_000);
                link.packet(&mut talk, batch(&ids), 2_100);
                assert_eq!((talk.revision(), talk.routed_revision()), (2, 2));
                empty_reply(&mut link.voice, "x");
                if cancel_y {
                    let cancel = json!({"toolCallCancellation":{"ids":["y"]}});
                    link.packet(&mut talk, cancel, 2_101);
                    link.begin(&mut talk, "y", 2_102, Step::Over);
                    assert!(link.replies.is_empty());
                } else {
                    link.close_unbound(&mut talk, "y", 2_101);
                }
                assert_eq!(talk.routing(), 0);

                link.clarify_suffix(&mut talk, ms);
                assert_eq!(talk.revision(), 3);
                for id in ["x", "y", "z"] {
                    assert!(!talk.route_current(id) && !link.voice.request_current(id));
                    assert!(link.voice.finished(id).is_empty());
                }

                link.microphone(&mut talk, ms + 1_200);
                let mut fresh = batch(&["fresh"]);
                fresh["serverContent"] =
                    json!({"inputTranscription":{"text":"Only check status."}});
                link.packet(&mut talk, fresh, ms + 1_300);
                link.handoff(&mut talk, "fresh", "Only check status.");
            }
        }
    }

    #[test]
    fn a_mixed_correction_retires_a_waiting_route_but_keeps_a_launched_receipt() {
        for launched in [false, true] {
            let (mut link, mut talk) = Direct::open();
            let cancel = json!({"toolCallCancellation":{"ids":["cancelled"]}});
            link.packet(&mut talk, cancel, 0);
            let mut prefix = batch(&["waiting"]);
            prefix["serverContent"] = json!({"inputTranscription":{"text":"Do not "}});
            link.packet(&mut talk, prefix, 1);
            let mut route = link.begin(&mut talk, "waiting", 1, Step::Wait);
            if launched {
                let mut feed = |fed| talk.route_step(&mut route, fed, &[], &mut link, at(1_001));
                assert!(matches!(feed(QUIET), Step::Write(_)));
                assert!(matches!(feed(Fed::Written("file")), Step::Do { .. }));
                assert_eq!(talk.begun().len(), 1);
            }
            link.packet(&mut talk, correction("cancelled", "new"), 1_003);
            assert!(!link.voice.request_current("waiting") && !talk.route_current("waiting"));
            assert!(!link.voice.request_current("new") && !talk.route_current("new"));
            assert!(link.voice.next_abandoned().is_none());
            let receipt = clarp_kernel::oracle::tools::handed("accepted", "kept", "agent");
            let callback = if launched {
                Fed::Receipt(&receipt)
            } else {
                QUIET
            };
            assert_eq!(
                talk.route_step(&mut route, callback, &[], &mut link, at(2_100)),
                Step::Over
            );
            assert_eq!(talk.owned().contains("kept"), launched);
            assert!(talk.begun().is_empty());
            assert!(matches!(link.replies.as_slice(), [r]
                if r["id"] == "waiting" && r["response"]["result"] == ""));
            link.replies.clear();
            link.close_unbound(&mut talk, "new", 2_101);
            link.clarify_suffix(&mut talk, 2_200);
            assert_eq!(talk.owned().contains("kept"), launched);
        }
    }

    #[test]
    fn sixteen_cancelled_reissues_cannot_repeat_work_or_take_fresh_words() {
        let (mut link, mut talk) = Direct::open();
        let labels: Vec<_> = (0..16).map(|n| n.to_string()).collect();
        let ids: Vec<_> = labels.iter().map(String::as_str).collect();
        let mut packet = batch(&ids);
        packet["serverContent"] = json!({"inputTranscription":{"text":"First request."}});
        link.packet(&mut talk, packet.clone(), 1);
        assert_eq!(talk.routing(), 16);
        link.handoff(&mut talk, "0", "First request.");
        let cancel = json!({"toolCallCancellation":{"ids":ids}});
        link.packet(&mut talk, cancel, 1_100);
        for id in &ids[1..] {
            link.begin(&mut talk, id, 1_101, Step::Over);
        }
        let words = json!({"serverContent":{"inputTranscription":{"text":"Fresh request."}}});
        link.packet(&mut talk, words, 2_000);
        link.packet(&mut talk, packet, 2_100);
        assert!(link.replies.is_empty() && link.voice.next_abandoned().is_none());
        assert!(talk.wanted().is_empty() && talk.begun().is_empty());
        assert!(ids.iter().all(|id| !link.voice.request_current(id)));
        link.packet(&mut talk, batch(&["fresh"]), 2_200);
        link.handoff(&mut talk, "fresh", "Fresh request.");
    }
}
