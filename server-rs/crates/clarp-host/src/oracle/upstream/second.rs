use super::*;

pub(super) struct Second {
    pub(super) machine: Gemini,
    pub(super) destination: Destination,
    pub(super) opened: Instant,
    pub(super) microphone: Microphone,
}

// Only a successful personal PCM write opens the input side. A normal
// pause still allows Gemini's final transcript. A handoff retires it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Microphone {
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

pub(super) fn discard_input_events(events: &mut VecDeque<Value>) {
    events.retain(|event| {
        !matches!(
            event["type"].as_str(),
            Some(
                Gemini::MANAGED_INPUT_START
                    | "session.input_transcript.delta"
                    | "oracle_v2.input_transcript.partial"
                    | "session.delegation.created"
            )
        )
    });
}

impl Second {
    pub(super) fn now(&self) -> f64 {
        self.opened.elapsed().as_secs_f64()
    }

    pub(super) fn personal(&self) -> bool {
        matches!(self.destination, Destination::Personal(_))
    }

    pub(super) fn setup_expired_at(&self, now: f64) -> bool {
        self.personal()
            && !self.machine.began
            && !self.machine.closed
            && now >= gemini::SETUP_SECONDS as f64
    }

    pub(super) fn receive(&mut self, event: Value, now: f64) -> Result<Vec<Effect>, ()> {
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

    pub(super) fn interrupt(&mut self) -> Vec<Effect> {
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

    pub(super) fn send_personal(&mut self, event: &Value, now: Duration) -> Vec<Effect> {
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

    pub(super) fn audio_written(&mut self, frame: &Value, now: Duration) {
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

    pub(super) fn pause_at(&mut self, now: Duration) -> Option<Effect> {
        let (Microphone::Streaming(last) | Microphone::Priming(last)) = self.microphone else {
            return None;
        };
        if now.saturating_sub(last) <= Duration::from_secs(1) {
            return None;
        }
        self.end_input()
    }

    pub(super) fn end_input(&mut self) -> Option<Effect> {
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

    pub(super) fn resumed(
        &mut self,
        reason: &str,
        ack: Value,
        now: Duration,
    ) -> Result<Vec<Effect>, ()> {
        let mut effects = vec![Effect::Event(self.machine.resumed(reason))];
        effects.extend(self.receive(ack, now.as_secs_f64())?);
        // A successful replacement continues the same input stream. Keep
        // its original deadline, even if it passed during setup. No PCM replay.
        effects.extend(self.pause_at(now));
        Ok(effects)
    }
}
