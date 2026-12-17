//! The Live Interactions wire used by personal full-duplex calls.
use super::{DELEGATE, Effect, FUNCTION_ID_BYTES, Gemini, Value, json};
use crate::python::{b64decode, b64encode};
use std::collections::BTreeMap;
use std::time::Duration;

pub const KEEPALIVE: Duration = Duration::from_millis(250);

#[derive(Default)]
pub(super) struct Duplex {
    interaction: Option<String>,
    draining: bool,
    completing_at: Option<f64>,
    last_audio: Option<f64>,
    pcm: Pcm16,
    transcripts: BTreeMap<String, bool>,
    usage: Option<Value>,
    previous_voice_estimate: f64,
}

#[derive(Default)]
struct Pcm16 {
    // A three-sample group spans two output samples. Keep the remainder
    // across messages so an arbitrary packet boundary cannot shift the clock.
    remainder: Vec<i32>,
}

impl Pcm16 {
    fn resample(&mut self, input: &[u8]) -> Vec<u8> {
        let mut samples = self.remainder.iter().copied().chain(
            input
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(|s| i32::from(i16::from_le_bytes(s))),
        );
        let mut output = Vec::with_capacity((input.len() + 4) * 2 / 3);
        let mut remainder = Vec::with_capacity(2);
        while let Some(a) = samples.next() {
            let Some(b) = samples.next() else {
                remainder.push(a);
                break;
            };
            let Some(c) = samples.next() else {
                remainder.extend([a, b]);
                break;
            };
            output.extend((((2 * a + b) / 3) as i16).to_le_bytes());
            output.extend((((b + 2 * c) / 3) as i16).to_le_bytes());
        }
        self.remainder = remainder;
        output
    }
}

impl Duplex {
    pub(super) fn create(setup: &Value, model: &str, voice: &str) -> Value {
        let function = &setup["tools"][0]["functionDeclarations"][0];
        json!({
            "event_type": "interaction.create",
            "model": model,
            "store": false,
            "response_modalities": ["audio"],
            "system_instruction": setup["systemInstruction"]["parts"][0]["text"],
            "tools": [{
                "type": "function",
                "name": DELEGATE,
                "description": function["description"],
                "parameters": {
                    "type": "object",
                    "required": ["request"],
                    "properties": {"request": {
                        "type": "string",
                        "description": function["parameters"]["properties"]["request"]["description"]
                    }}
                }
            }],
            "generation_config": {
                "speech_config": [{"voice": voice}],
                "audio_config": {"input_stream": "audio/pcm;rate=16000"}
            }
        })
    }

    pub(super) fn audio(&mut self, input: &Value, now: f64) -> Option<Effect> {
        let pcm = b64decode(input.as_str()?)?;
        let pcm = self.pcm.resample(&pcm);
        if pcm.is_empty() {
            return None;
        }
        self.last_audio = Some(now);
        Some(Effect::Audio(audio(&pcm)))
    }

    pub(super) fn retire_input(&mut self) {
        self.pcm.remainder.clear();
        self.transcripts.retain(|_, user| !*user);
    }
}

fn audio(pcm: &[u8]) -> Value {
    json!({"event_type":"input.audio.append","data":b64encode(pcm)})
}

impl Gemini {
    pub fn is_duplex(&self) -> bool {
        self.duplex.is_some()
    }

    pub fn keepalive_at(&self) -> Option<Duration> {
        let duplex = self.duplex.as_ref()?;
        if self.closed || duplex.completing_at.is_some() || duplex.draining {
            return None;
        }
        Some(Duration::from_secs_f64(
            duplex.last_audio? + KEEPALIVE.as_secs_f64(),
        ))
    }

    pub fn keepalive(&mut self, now: f64) -> Option<Effect> {
        if now < self.keepalive_at()?.as_secs_f64() {
            return None;
        }
        let duplex = self.duplex.as_mut()?;
        duplex.last_audio = Some(now);
        Some(Effect::Send(audio(&[0; 8000])))
    }

    pub fn duplex_close_at(&self) -> Option<Duration> {
        Some(Duration::from_secs_f64(
            self.duplex.as_ref()?.completing_at?,
        ))
    }

    pub fn duplex_reconnect(&self) -> Option<Value> {
        let duplex = self.duplex.as_ref()?;
        if duplex.completing_at.is_some() || self.closed {
            return None;
        }
        Some(json!({"event_type":"interaction.connect","id":duplex.interaction.as_ref()?}))
    }

    pub fn duplex_connected(&mut self, now: f64) {
        if let Some(duplex) = &mut self.duplex {
            duplex.draining = false;
            self.deadline = None;
            duplex.last_audio = Some(now - KEEPALIVE.as_secs_f64());
        }
    }

    pub(super) fn duplex_complete(&mut self, now: f64) -> Option<Effect> {
        let duplex = self.duplex.as_mut()?;
        if duplex.completing_at.is_some() || self.closed {
            return None;
        }
        if duplex.interaction.is_none() {
            self.closed = true;
            return Some(Effect::Event(
                json!({"type":"session.closed","reason":"client_closed"}),
            ));
        }
        duplex.completing_at = Some(now + 2.);
        Some(Effect::Send(json!({"event_type":"interaction.complete"})))
    }

    /// A handoff rollback needs a new interaction to fence old microphone
    /// transcripts. Transport reconnection separately keeps the same interaction.
    pub fn reset_duplex(&mut self, setup: &Value) -> Option<Value> {
        let previous = self.duplex.as_ref()?;
        let previous_voice_estimate = previous.previous_voice_estimate
            + previous
                .usage
                .as_ref()
                .and_then(voice_estimate)
                .unwrap_or(0.);
        self.duplex = Some(Duplex {
            previous_voice_estimate,
            ..Duplex::default()
        });
        self.began = false;
        self.closed = false;
        self.deadline = None;
        self.last_video = None;
        self.personal_ids.clear();
        Some(Duplex::create(setup, &self.model, &self.voice))
    }

    pub(super) fn duplex_usage(&self, now: f64) -> Value {
        let mut usage =
            json!({"seconds":super::round(now - self.opened, 1),"reconnects":self.reconnects});
        if let Some(duplex) = &self.duplex
            && let Some(provider) = &duplex.usage
        {
            usage["provider_usage"] = provider.clone();
            if let Some(estimate) = voice_estimate(provider) {
                usage["voice_estimate_usd"] =
                    json!(super::round(duplex.previous_voice_estimate + estimate, 6));
            }
        }
        usage
    }

    pub(super) fn duplex_message(
        &mut self,
        message: &Value,
        now: f64,
        listening: bool,
        mut id: impl FnMut() -> String,
    ) -> Result<Vec<Effect>, &'static str> {
        let duplex = self
            .duplex
            .as_mut()
            .ok_or("expected Live Interactions session")?;
        let kind = message["event_type"].as_str().unwrap_or_default();
        if kind == "error" {
            return Err("Gemini Live Interactions provider error");
        }
        if !self.began {
            if kind != "interaction.created" || self.setup.is_none() {
                return Ok(Vec::new());
            }
            let interaction = message["interaction_id"]
                .as_str()
                .filter(|id| !id.trim().is_empty() && id.len() <= FUNCTION_ID_BYTES)
                .ok_or("invalid Live Interactions id")?;
            self.began = true;
            duplex.interaction = Some(interaction.to_owned());
            self.duplex_connected(now);
            return Ok(vec![Effect::Event(
                json!({"type":"session.started","session":{
                    "model": self.model, "voice": self.voice, "provider":"gemini",
                    "video":true, "duplex":true
                }}),
            )]);
        }
        let mut effects = Vec::new();
        match kind {
            "interaction.requires_reconnection" => {
                duplex.draining = true;
                self.deadline = Some(now + 5.);
            }
            "interaction.status_update" | "interaction.completed" | "interaction.cancelled" => {
                if message["usage"].is_object() {
                    duplex.usage = Some(message["usage"].clone());
                    effects.push(Effect::Event(
                        json!({"type":"session.usage.updated","usage":self.usage(now)}),
                    ));
                }
                let reason = match (kind, message["status"].as_str()) {
                    ("interaction.completed", _) => "completed",
                    ("interaction.cancelled", _) => "cancelled",
                    (_, Some("failed")) => "provider_failed",
                    _ => return Ok(effects),
                };
                self.closed = true;
                effects.push(Effect::Event(
                    json!({"type":"session.closed","reason":reason,"usage":self.usage(now)}),
                ));
            }
            "output.audio.append" if duplex.completing_at.is_none() => {
                if let Some(data) = message["data"].as_str().filter(|s| !s.is_empty()) {
                    effects.push(Effect::Event(
                        json!({"type":"session.output_audio.delta","delta":data}),
                    ));
                }
            }
            "output.audio.stop" if duplex.completing_at.is_none() => {
                effects.push(Effect::Event(
                    json!({"type":"oracle_v2.gemini_audio_complete"}),
                ));
            }
            "output.transcript.start" | "output.transcript.delta" | "output.transcript.stop"
                if duplex.completing_at.is_none() =>
            {
                let Some(key) = message["transcript_id"]
                    .as_str()
                    .filter(|key| !key.is_empty() && key.len() <= FUNCTION_ID_BYTES)
                else {
                    return Ok(effects);
                };
                match kind {
                    "output.transcript.start" => {
                        let source = match message["source"].as_str() {
                            Some("user") if listening => true,
                            Some("model") => false,
                            _ => return Ok(effects),
                        };
                        if duplex.transcripts.len() < 128 {
                            duplex.transcripts.entry(key.to_owned()).or_insert(source);
                        }
                    }
                    "output.transcript.stop" => {
                        duplex.transcripts.remove(key);
                    }
                    _ if message["transcription_type"] == "final" => {
                        if let Some(&user) = duplex.transcripts.get(key)
                            && (!user || listening)
                            && let Some(text) = message["text"].as_str().filter(|s| !s.is_empty())
                        {
                            let kind = if user {
                                "session.input_transcript.delta"
                            } else {
                                "session.output_transcript.delta"
                            };
                            let ms = ((now - self.opened) * 1000.) as i64;
                            effects.push(Effect::Event(
                                json!({"type":kind,"delta":text,"event_id":id(),
                                "source_item":key,"start_ms":ms,"end_ms":ms}),
                            ));
                        }
                    }
                    _ => {}
                }
            }
            "function_call" if duplex.completing_at.is_none() => {
                if let Some(key) = message["call_id"].as_str()
                    && self.remember(key)?
                {
                    let name = &message["name"];
                    if listening && name == DELEGATE && message["arguments"].is_object() {
                        let bidi = json!({"toolCall":{"functionCalls":[{
                            "id":key,"name":name,"args":message["arguments"]
                        }]}});
                        effects.extend(self.message(&bidi, now, id));
                    } else {
                        effects.push(Effect::Send(json!({"event_type":"function_result",
                            "call_id":key,"name":name,"is_error":true,
                            "result":"No active user request for this function."
                        })));
                    }
                }
            }
            _ => {}
        }
        Ok(effects)
    }
}

fn voice_estimate(usage: &Value) -> Option<f64> {
    let audio = usage["total_audio_seconds"].as_u64();
    let video = usage["total_audio_video_seconds"].as_u64();
    audio.or(video)?;
    let audio = audio.unwrap_or(0) as f64;
    let video = video.unwrap_or(0) as f64;
    Some((audio * 0.09 + video * 0.105) / 60.)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::oracle::{GEMINI_DUPLEX_MODEL, GEMINI_LIVE_MODEL, phone};

    fn wire(effects: Vec<Effect>) -> Value {
        assert_eq!(effects.len(), 1, "{effects:?}");
        match effects.into_iter().next().unwrap() {
            Effect::Send(frame) | Effect::Audio(frame) | Effect::Event(frame) => frame,
        }
    }

    fn message(session: &mut Gemini, message: Value) -> Vec<Effect> {
        session
            .personal_message(message, 2., true, || "event".into())
            .unwrap()
    }

    #[test]
    fn gemini_live_video_is_validated_paced_and_written_as_bidi() {
        let mut session = Gemini::personal(GEMINI_LIVE_MODEL.into(), "Kore".into(), 0.);
        let setup = wire(session.send(&json!({"type":"session.start","session":{}}), 0.));
        assert_eq!(setup["setup"]["model"], "models/gemini-live-1");
        assert_eq!(
            wire(message(&mut session, json!({"setupComplete":{}})))["session"]["video"],
            true
        );
        for image in [String::new(), ":bad".into(), "AAAA".repeat(131_073)] {
            let invalid = json!({"type":phone::VIDEO_APPEND,"image":image});
            assert!(phone::event(&invalid.to_string()).is_none());
            assert!(session.send(&invalid, 1.).is_empty());
        }
        assert!(
            phone::event(
                r#"{"type":"session.input_video.append","image":"eA==","mime_type":"video/mp4"}"#
            )
            .is_none()
        );
        let event = json!({"type":phone::VIDEO_APPEND,"image":"eA=="});
        assert_eq!(
            wire(session.send(&event, 1.)),
            json!({"realtimeInput":{"video":{"data":"eA==","mimeType":"image/jpeg"}}})
        );
        assert!(session.send(&event, 1.99).is_empty());
        assert!(!session.send(&event, 2.).is_empty());
    }

    #[test]
    fn oracle_duplex_protocol_preserves_streams_and_tool_ids() {
        let mut session = Gemini::personal(GEMINI_DUPLEX_MODEL.into(), "Kore".into(), 0.);
        let setup = wire(session.send(
            &json!({"type":"session.start","session":{"instructions":"Rules"}}),
            0.,
        ));
        assert_eq!(setup["event_type"], "interaction.create");
        assert_eq!(setup["model"], GEMINI_DUPLEX_MODEL);
        assert_eq!(setup["store"], false);
        assert_eq!(setup["response_modalities"], json!(["audio"]));
        assert!(
            setup["system_instruction"]
                .as_str()
                .unwrap()
                .starts_with("Rules")
        );
        assert_eq!(
            setup["generation_config"],
            json!({"speech_config":[{"voice":"Kore"}],"audio_config":{"input_stream":"audio/pcm;rate=16000"}})
        );
        assert_eq!(setup["tools"][0]["type"], "function");
        assert_eq!(
            setup["tools"][0]["parameters"]["properties"]["request"]["type"],
            "string"
        );
        assert!(setup["tools"][0].get("behavior").is_none());
        let started = wire(message(
            &mut session,
            json!({"event_type":"interaction.created","interaction_id":"abc"}),
        ));
        assert_eq!(
            started["session"],
            json!({"model":GEMINI_DUPLEX_MODEL,"provider":"gemini","voice":"Kore","video":true,"duplex":true})
        );
        assert_eq!(
            b64decode(
                wire(vec![session.keepalive(2.).unwrap()])["data"]
                    .as_str()
                    .unwrap()
            )
            .unwrap(),
            vec![0; 8000]
        );
        let pcm = b64encode(&[0, 12, 0, 12, 0, 12]);
        let real = wire(session.send(
            &json!({"type":"session.input_audio.append","audio":pcm}),
            2.1,
        ));
        assert_eq!(
            real,
            json!({"event_type":"input.audio.append","data":"AAwADA=="})
        );
        assert!(session.keepalive(2.3).is_none());
        assert!(session.keepalive(2.35).is_some());
        assert_eq!(
            wire(session.send(
                &json!({"type":phone::VIDEO_APPEND,"image":"eA==","mime_type":"image/webp"}),
                2.4
            )),
            json!({"event_type":"input.video.append","data":"eA==","mime_type":"image/webp"})
        );
        assert_eq!(
            wire(message(
                &mut session,
                json!({"event_type":"output.audio.append","data":pcm})
            ))["delta"],
            pcm
        );
        assert!(message(&mut session, json!({"event_type":"output.interrupted"})).is_empty());
        assert!(
            message(
                &mut session,
                json!({"event_type":"output.audio.start",
            "stream_id":"out_0","mime_type":"audio/pcm;rate=24000"})
            )
            .is_empty()
        );
        assert_eq!(
            wire(message(
                &mut session,
                json!({"event_type":"output.audio.stop","stream_id":"out_0"})
            ))["type"],
            "oracle_v2.gemini_audio_complete"
        );
        for (source, key, kind) in [("user", "u", "input"), ("model", "m", "output")] {
            assert!(message(&mut session, json!({"event_type":"output.transcript.start","source":source,"transcript_id":key})).is_empty());
            assert!(message(&mut session, json!({"event_type":"output.transcript.delta","transcript_id":key,"transcription_type":"interim","text":"draft"})).is_empty());
            let delta = json!({"event_type":"output.transcript.delta","transcript_id":key,"transcription_type":"final","text":"final"});
            assert_eq!(
                wire(message(&mut session, delta.clone()))["type"],
                format!("session.{kind}_transcript.delta")
            );
            message(
                &mut session,
                json!({"event_type":"output.transcript.stop","transcript_id":key}),
            );
            assert!(message(&mut session, delta).is_empty());
        }
        let call = json!({"event_type":"function_call","call_id":"function-1","name":DELEGATE,
            "arguments":{"request":"Read my agenda."}});
        assert_eq!(
            wire(message(&mut session, call.clone()))["delegation"]["request"],
            "Read my agenda."
        );
        session.routing("function-1");
        assert!(
            session
                .send(
                    &json!({"type":"session.commentary.append","content":"Your agenda."}),
                    3.
                )
                .is_empty()
        );
        message(
            &mut session,
            json!({"event_type":"interaction.requires_reconnection"}),
        );
        assert_eq!(
            session.duplex_reconnect(),
            Some(json!({"event_type":"interaction.connect","id":"abc"}))
        );
        session.duplex_connected(4.);
        assert!(message(&mut session, call).is_empty());
        assert_eq!(
            wire(session.finished("function-1")),
            json!({"event_type":"function_result","call_id":"function-1",
            "name":DELEGATE,"is_error":false,"result":"Your agenda."})
        );
        assert_eq!(
            wire(session.send(&json!({"type":"session.close"}), 4.)),
            json!({"event_type":"interaction.complete"})
        );
        assert!(
            session
                .send(&json!({"type":"session.close"}), 4.)
                .is_empty()
        );
        assert!(session.keepalive(5.).is_none());
        let effects = message(
            &mut session,
            json!({"event_type":"interaction.completed","usage":{
                "total_audio_video_seconds":1
            }}),
        );
        assert!(
            matches!(&effects[..], [Effect::Event(usage), Effect::Event(end)]
            if usage["usage"]["provider_usage"]["total_audio_video_seconds"] == 1
            && usage["usage"]["voice_estimate_usd"] == 0.00175
            && end["type"] == "session.closed")
        );
    }

    #[test]
    fn oracle_duplex_resampler_keeps_fractional_groups_across_packets() {
        let mut pcm = Pcm16::default();
        let input: Vec<_> = [100_i16, 400, 700, -100, -400, -700]
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .collect();
        let expected: Vec<_> = [200_i16, 600, -200, -600]
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .collect();
        assert_eq!(
            input
                .chunks(2)
                .flat_map(|bytes| pcm.resample(bytes))
                .collect::<Vec<_>>(),
            expected
        );
    }
}
