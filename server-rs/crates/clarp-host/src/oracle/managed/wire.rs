//! Narrow translation between the phone and the gateway. Do not forward
//! arbitrary clientContent, model configuration, context, or function calls.

use clarp_kernel::oracle::gemini::{Effect, ManagedFunctions};
use clarp_kernel::python::{b64decode, b64encode};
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

#[derive(Default)]
pub(in crate::oracle) struct Input {
    pub(super) thread: Option<super::exposure::CallThread>,
    samples: [f64; TAPS],
    phase: usize,
    pending_text: Option<String>,
    functions: ManagedFunctions,
    // No held turn can resume via stale transcription or filter history.
    awaiting_fresh: bool,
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
        // A late transcript cannot belong to silent pre-roll after a cut.
        // Wait for evidence in the bytes that actually reach the gateway.
        if self.awaiting_fresh && clarp_kernel::oracle::conversation::audible(&pcm) {
            self.awaiting_fresh = false;
        }
        Ok((!pcm.is_empty()).then(|| b64encode(&pcm)))
    }

    pub(in crate::oracle) fn retire(&mut self) -> Vec<Effect> {
        self.samples.fill(0.);
        self.phase = 0;
        self.pending_text = None;
        self.awaiting_fresh = true;
        if std::mem::take(&mut self.stream_open) {
            vec![Effect::Send(
                json!({"realtimeInput":{"audioStreamEnd":true}}),
            )]
        } else {
            Vec::new()
        }
    }

    pub(in crate::oracle) fn send(&mut self, event: &Value, now: f64) -> Result<Vec<Effect>, ()> {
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
                self.pending_text = None;
                let Some(data) = self.convert(event["audio"].as_str().ok_or(())?)? else {
                    return Ok(Vec::new());
                };
                self.stream_open = true;
                json!({"realtimeInput":{"audio":{"mimeType":"audio/pcm;rate=16000","data":data}}})
            }
            Some("session.input_text.append") => {
                let text = event["text"].as_str().ok_or(())?;
                let send = Effect::Send(json!({"realtimeInput":{"text":text}}));
                // Input audio transcription does not cover typed turns. Record the user's
                // own words before a direct-contact request can be routed.
                self.awaiting_fresh = false;
                self.pending_text = Some(text.to_owned());
                let ms = (now * 1000.) as i64;
                return Ok(vec![
                    send,
                    Effect::Event(json!({
                        "type":"session.input_transcript.delta","delta":text,
                        "event_id":crate::ids::hex(16),"start_ms":ms,"end_ms":ms
                    })),
                ]);
            }
            Some("session.input_audio.end") if self.stream_open || !self.awaiting_fresh => {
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

    pub(in crate::oracle) fn prepare_reply(&mut self, event: &mut Value) -> Result<(), ()> {
        if !self.valid_reply(event) {
            return Err(());
        }
        let take_words = self
            .functions
            .prepare(event, self.held || self.awaiting_fresh)
            .map_err(|_| ())?;
        let Some(content) = event
            .get_mut("serverContent")
            .and_then(Value::as_object_mut)
        else {
            return Ok(());
        };
        // Keep playback, cancellation and usage independent of input authority.
        if !take_words
            || content
                .get("inputTranscription")
                .and_then(|t| t["text"].as_str())
                .is_some_and(|text| self.pending_text.take().as_deref() == Some(text))
        {
            content.remove("inputTranscription");
        }
        if content.get("turnComplete") == Some(&Value::Bool(true)) {
            self.pending_text = None;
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
    use clarp_kernel::oracle::gemini::Gemini;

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
        let audio = json!({"type":"session.input_audio.append","audio":"AAAAAA=="});
        let text = json!({"type":"session.input_text.append","text":"new words"});
        let end = json!({"type":"session.input_audio.end"});
        assert!(input.send(&audio, 0.).is_ok());
        assert_ne!(input.phase, 0);
        let hold = json!({"type":"oracle_v2.suspend_input"});
        assert!(matches!(input.send(&hold,1.),Ok(events)
            if matches!(events.as_slice(), [Effect::Send(frame)] if frame["realtimeInput"]["audioStreamEnd"]==true)));
        assert!(matches!(input.send(&hold,1.),Ok(events) if events.is_empty()));
        assert_eq!(input.phase, 0);
        for msg in [&text, &end, &audio] {
            assert!(matches!(input.send(msg,2.),Ok(events) if events.is_empty()));
        }
        let resume = json!({"type":"oracle_v2.resume_input"});
        assert!(matches!(input.send(&resume,3.),Ok(events) if events.is_empty()));
        assert!(matches!(input.send(&audio,3.1),Ok(events) if events.len()==1));
        assert!(matches!(input.send(&end,3.2),Ok(events) if events.len()==1));
        assert!(matches!(input.send(&end,3.3),Ok(events) if events.is_empty()));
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
        assert!(matches!(input.send(&text,4.),Ok(events)
            if matches!(events.as_slice(),[Effect::Send(frame),Effect::Event(event)]
                if frame["realtimeInput"]["text"]=="new words" && event["delta"]=="new words")));
        assert!(matches!(input.send(&end,5.),Ok(events)
            if matches!(events.as_slice(),[Effect::Send(frame)] if frame["realtimeInput"]["audioStreamEnd"]==true)));
    }

    fn gateway() -> Gemini {
        let mut voice = Gemini::new("model".into(), "managed".into(), 0.);
        voice.send(&json!({"type":"session.start"}), 0.);
        let ack = json!({"setupComplete":{}, "podOracleReady":1});
        voice.message(&ack, 0., String::new);
        voice
    }

    fn request(id: &str) -> Value {
        json!({
            "serverContent":{"inputTranscription":{"text":"private transcript"}},
            "toolCall":{"functionCalls":[{
                "id":id, "name":"delegate_to_agent", "args":{"request":"private request"}
            }]}
        })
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
            assert!(input.send(&json!({"type":control}), 1.).is_ok());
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
        assert!(input.send(&text, 3.).is_ok());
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
        assert!(input.send(&text, 3.).is_ok());
        for id in ["held", "later"] {
            let mut replay = request(id);
            assert!(input.prepare_reply(&mut replay).is_ok());
            assert!(voice.message(&replay, 4., String::new).is_empty());
            assert!(!voice.request_current(id) && voice.finished(id).is_empty());
        }
        // A mixed replay cannot smuggle the old transcript into a fresh
        // request. The typed input was already recorded on its own.
        let mut mixed = request("fresh");
        let Value::Array(calls) = &mut mixed["toolCall"]["functionCalls"] else {
            panic!("missing functions");
        };
        calls[0]["args"]["request"] = json!("fresh");
        calls.push(request("held")["toolCall"]["functionCalls"][0].clone());
        assert!(input.prepare_reply(&mut mixed).is_ok());
        assert!(!mixed.to_string().contains("private"));
        let effects = voice.message(&mixed, 5., String::new);
        assert!(matches!(effects.as_slice(), [Effect::Event(e)]
            if e["type"] == "session.delegation.created" && e["delegation"]["id"] == "fresh"));
        assert!(voice.next_abandoned().is_none());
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
}
