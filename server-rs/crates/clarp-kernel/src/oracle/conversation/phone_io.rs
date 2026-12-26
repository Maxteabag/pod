use super::*;

impl Conversation {
    /// What a phone sent.
    pub fn phone(&mut self, raw: &str, wire: &mut dyn Wire, now: Now) -> Phoned {
        self.phone_observing(raw, wire, now, |_, _| {})
    }

    /// Inspect already decoded, admitted microphone samples without
    /// changing the packet that is sent to the voice.
    pub fn phone_observing(
        &mut self,
        raw: &str,
        wire: &mut dyn Wire,
        now: Now,
        observe: impl FnOnce(&[u8], bool),
    ) -> Phoned {
        // Preserve command parsing and the provider close handshake.
        // Closing retires authority to act, even before session.closed.
        let parsed = serde_json::from_str::<Value>(raw).ok();
        let Some(event) = parsed.as_ref().and_then(|event| {
            if self.live_webrtc() {
                phone::webrtc_event(event)
            } else {
                phone::event_value(event)
            }
        }) else {
            if parsed.is_some_and(|event| event["type"] == phone::VIDEO_APPEND) {
                return Phoned::Taken;
            }
            wire.phone(json!({ "type": "oracle_v2.notice", "message": UNSUPPORTED }));
            return Phoned::Unsupported;
        };
        if self.live_webrtc() && (self.closing || self.closed) {
            return Phoned::Taken;
        }
        match event["type"].as_str().unwrap_or("") {
            "session.thinking.append" if self.live_webrtc() => {
                if !self.held {
                    self.mind_reads(&said(&event["content"]), now);
                    let text = format!("The caller typed {}. Reply aloud now.", event["content"]);
                    self.append("thinking", &text, wire);
                }
                Phoned::Taken
            }
            "oracle_v2.context.add" | "oracle_v2.context.remove" if self.live_webrtc() => {
                self.webrtc_context(event, wire, now);
                Phoned::Taken
            }
            "oracle_v2.preferences" => {
                if let Some(seconds) = event.get("progress_interval_seconds") {
                    self.progress_interval = whole(seconds);
                }
                let narration = event["narration"].as_str().unwrap_or("");
                if !narration.is_empty() && narration != self.narration {
                    self.narration = narration.to_string();
                    if !self.held {
                        self.append("instructions", voice::narration(narration == "off"), wire);
                    }
                    self.checkpoint(now);
                }
                if let Some(earcons) = event["earcons"].as_bool()
                    && earcons != self.earcons
                {
                    self.earcons = earcons;
                    if !earcons {
                        self.cues.clear();
                    }
                    self.checkpoint(now);
                }
                wire.phone(json!({
                    "type": "oracle_v2.preferences",
                    "progress_interval_seconds": self.progress_interval,
                    "narration": self.narration,
                    "earcons": self.earcons,
                }));
                Phoned::Taken
            }
            phone::VIDEO_APPEND => {
                if !self.held
                    && !self.closing
                    && !self.closed
                    && self.voice_protocol == VoiceProtocol::Gemini
                {
                    wire.voice(event);
                }
                Phoned::Taken
            }
            "session.input_audio.append" if self.held => Phoned::Taken,
            "oracle_v2.input_ended" => {
                // A controller's explicit Done applies only to confirmed
                // Realtime calls. A route loss or mute cannot commit speech.
                if !self.held && self.voice_protocol == VoiceProtocol::OpenAIRealtime {
                    wire.voice(event);
                }
                Phoned::Taken
            }
            "oracle_v2.interrupt" if self.duplex => Phoned::Taken,
            "oracle_v2.interrupt" => {
                self.readouts.clear();
                self.retire_input();
                if matches!(
                    self.voice_protocol,
                    VoiceProtocol::Gemini | VoiceProtocol::OpenAIRealtime | VoiceProtocol::Muse
                ) {
                    // The phone already discarded the interrupted tail.
                    self.pending_drain = false;
                }
                if self.item_bound_realtime() && event.get("interrupt_id").is_some() {
                    wire.voice(event);
                } else if self.voice_protocol.adapted() {
                    wire.hook(Hook::LocalInterrupt);
                }
                if let Some(relay) = self.active_mut() {
                    relay.held = true;
                }
                if !self.held
                    && matches!(
                        self.voice_protocol,
                        VoiceProtocol::GptLive | VoiceProtocol::Gemini
                    )
                {
                    self.append("instructions", STOP_SPEAKING, wire);
                }
                Phoned::Taken
            }
            "session.close" => {
                self.closing = true;
                self.readouts.clear();
                self.retire_input();
                // The voice gets a plain close, whatever handoff the phone named.
                wire.voice(json!({ "type": "session.close" }));
                Phoned::Close {
                    handoff_id: event["handoff_id"].as_str().map(str::to_string),
                }
            }
            _ => {
                let sound = python::b64decode(event["audio"].as_str().unwrap_or(""));
                if let Some(sound) = sound {
                    let loud = self.observe_microphone(&sound, now);
                    observe(&sound, loud);
                }
                wire.voice(event);
                Phoned::Taken
            }
        }
    }

    pub(super) fn active_mut(&mut self) -> Option<&mut Relay> {
        let key = self.active.as_ref()?;
        self.relays.get_mut(key)
    }

    pub(super) fn drain_audio(&mut self, wire: &mut dyn Wire) {
        if std::mem::take(&mut self.pending_drain) {
            wire.phone(json!({ "type": "oracle_v2.quiet" }));
        }
    }

    /// What an agent was told to leave is not told as a result, in this call or a later one of
    /// the thread; it is still read when it is asked for. `rows`: the delegations of this call,
    /// as the book had them just before: a result that is over only since is told as any other.
    pub fn supersede(&mut self, session: &str, rows: &[Delegation], now: Now) {
        let finished = rows.iter().filter(|row| !row.status.active());
        let stopped: BTreeSet<String> = self
            .pending
            .iter()
            .chain(finished)
            .filter(|row| row.session == session && row.status != Status::Cancelled)
            .map(|row| row.delegation_id.clone())
            .filter(|id| !self.results_sent.contains(id) && !self.background.contains(id))
            .collect();
        self.silenced.extend(stopped.iter().cloned());
        self.stop_readouts(&stopped);
        self.results_seen.extend(stopped.iter().cloned());
        self.pending.retain(|row| row.session != session);
        let active = self.active.as_ref().filter(|key| stopped.contains(*key));
        if let Some(relay) = active.and_then(|key| self.relays.get_mut(key)) {
            relay.held = true;
        }
        if !stopped.is_empty() {
            self.checkpoint(now);
        }
    }
}
