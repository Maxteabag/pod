use super::*;

impl Conversation {
    /// What the voice sent.
    pub fn voice(&mut self, event: &Value, wire: &mut dyn Wire, now: Now) {
        if (event["type"] != "session.started" || self.live_webrtc())
            && self.usage.observe(event)
            && (self.voice_protocol == VoiceProtocol::Gemini || self.live_webrtc())
        {
            let mut frame = self.usage();
            frame["type"] = json!("oracle_v2.usage");
            wire.phone(frame);
        }
        match event["type"].as_str().unwrap_or("") {
            "oracle_v2.realtime_input" if self.item_bound_realtime() => {
                self.realtime_changed(event["item_id"].as_str());
            }
            "session.input_transcript.delta" if self.item_bound_realtime() => {
                self.realtime_words(event, wire, now);
            }
            "oracle_v2.usage" if self.muse_realtime() => wire.phone(event.clone()),
            "oracle_v2.input_transcript.partial"
                if self.muse_realtime() && !self.held && !self.closing && !self.closed =>
            {
                wire.phone(event.clone());
            }
            "session.input_audio.append"
                if self.live_webrtc() && !self.held && !self.closing && !self.closed =>
            {
                if let Some(sound) = event["audio"].as_str().and_then(python::b64decode) {
                    self.observe_microphone(&sound, now);
                }
            }
            "session.input_audio.muted" | "session.input_audio.unmuted" if self.live_webrtc() => {
                wire.phone(event.clone());
            }
            "session.output_audio.delta" => {
                let sound = python::b64decode(event["delta"].as_str().unwrap_or(""));
                if sound.is_some_and(|sound| audible(&sound)) {
                    self.last_output = now.ms;
                    self.speaking = true;
                    self.pending_drain = true;
                    wire.phone(event.clone());
                } else if self.pending_drain && now.ms - self.last_output < HANGOVER_MS {
                    // Silence right after its words is part of how the voice speaks.
                    wire.phone(event.clone());
                }
            }
            "oracle_v2.gemini_audio_complete" if self.voice_protocol == VoiceProtocol::Gemini => {
                self.drain_audio(wire);
            }
            "oracle_v2.interrupt_ack" if self.item_bound_realtime() => wire.phone(event.clone()),
            "oracle_v2.realtime_audio_complete" if self.item_bound_realtime() => {
                self.drain_audio(wire);
            }
            "session.output_audio.interrupted" => {
                // A playback flush supplies no new microphone evidence.
                if let Some(reply) = &mut self.direct_reply
                    && reply.audio == DirectAudio::Pending
                {
                    reply.audio = DirectAudio::Uncertain;
                }
                self.readouts.clear();
                self.mind_sees_the_cut();
                self.pending_drain = false;
                // The voice stopped for the user: what the phone still holds of its reply
                // is no longer the answer.
                self.speaking = false;
                // Text from the Host cuts a turn Gemini still had open, though it was silent.
                // The user broke into no reading then: the voice has yet to begin it.
                let (gemini, spoke) = (
                    self.voice_protocol == VoiceProtocol::Gemini,
                    self.last_output,
                );
                if let Some(relay) = self.active_mut()
                    && !(gemini && spoke <= relay.sent_at_ms)
                {
                    relay.held = true;
                }
                wire.phone(json!({ "type": "oracle_v2.playback_flush" }));
                wire.phone(json!({ "type": "oracle_v2.quiet" }));
            }
            Gemini::MANAGED_INPUT_START
                if self.voice_protocol == VoiceProtocol::Gemini
                    && self.strategy == Strategy::DirectContact
                    && !self.closing
                    && !self.closed =>
            {
                self.transcribed(true, event, wire, now);
            }
            kind @ ("session.input_transcript.delta" | "session.output_transcript.delta") => {
                self.transcribed(kind == "session.input_transcript.delta", event, wire, now);
            }
            "session.delegation.created" if !self.closing && !self.closed => {
                self.requested(event, wire);
            }
            "session.paused" | "session.resumed" if self.live_webrtc() => wire.phone(event.clone()),
            "session.closed" => {
                self.readouts.clear();
                self.retire_input();
                self.closed = true;
                wire.phone(event.clone());
            }
            kind @ ("session.started" | "error") => {
                wire.phone(event.clone());
                if kind == "error" {
                    return;
                }
                self.duplex = event["session"]["duplex"] == true;
                if self.narration == "off" {
                    // As it was kept of this thread.
                    self.append("instructions", voice::narration(true), wire);
                }
                wire.phone(json!({
                    "type": "oracle_v2.context",
                    "thread_id": self.thread_id,
                    "items": self.contexts,
                    "revision": self.revision,
                }));
            }
            _ => {}
        }
    }

    /// The voice says what it heard, or what it said: the talk grows by it.
    pub(super) fn transcribed(
        &mut self,
        of_user: bool,
        event: &Value,
        wire: &mut dyn Wire,
        now: Now,
    ) {
        // What was told twice is taken once: by its own name where it has one, else by what
        // it says.
        let source = match &event["event_id"] {
            name if python::truthy(name) => said(name),
            _ => digest(&python::canonical(event)),
        };
        if !self.seen_sources.insert(source) || (of_user && self.held) {
            return;
        }
        let role = if of_user { "user" } else { "assistant" };
        let text = said(&event["delta"]);
        self.mind_overhears(of_user, &text);
        let new_input = event["type"] == Gemini::MANAGED_INPUT_START;
        let direct = self.voice_protocol == VoiceProtocol::Gemini
            && self.strategy == Strategy::DirectContact;
        if direct
            && !of_user
            && self.has_unrouted_gemini_input()
            && !python::strip(&text).is_empty()
        {
            // Only the first output delta counts. Further output cannot
            // make speech received after the reply part of the old request.
            self.direct_reply.get_or_insert(DirectReply {
                revision: self.revision,
                routed_revision: self.routed_revision,
                audio: if self.last_input > self.last_transcript {
                    DirectAudio::Pending
                } else if self.last_input != NEVER {
                    // Both bursts can precede even the first transcript.
                    DirectAudio::BeforeTranscript
                } else {
                    DirectAudio::Separate
                },
            });
        }
        if of_user && !python::strip(&text).is_empty() {
            // Keep prior words as history. A typed turn and speech resumed
            // after it each need their own fragment and a fresh function.
            if new_input {
                self.retire_input();
            }
            if let Some(previous) = self.retired_revision {
                self.routed_revision = self.routed_revision.max(previous);
            }
            // Until admission, deltas can still complete the same sentence.
            // Once admitted, even a close correction needs its own fragment.
            // Withdrawal already advanced the boundary and may still need a repeat.
            if self.voice_protocol == VoiceProtocol::Gemini
                && self.admitted.contains(&self.revision)
                && !self.withdrawn_direct_prefix()
            {
                self.retire_input();
            }
            if direct {
                // Withdrawal can consume the prefix before or after the
                // suffix arrives. A still-open function spanning fresh
                // sound also needs its boundary if it is withdrawn later.
                self.direct_reply = self.direct_reply.filter(|reply| {
                    if self.revision <= self.routed_revision {
                        reply.revision == self.revision && reply.audio != DirectAudio::Separate
                    } else {
                        self.routing > 0 || reply.audio != DirectAudio::Separate
                    }
                });
            }
            self.revision += 1;
            self.last_transcript = now.ms;
            self.user_spoke_at.get_or_insert(now.ms);
        }
        let (routed, revision) = (self.routed_revision, self.revision);
        let session = self.provider_session.as_str();
        // Words go on where the same side last spoke on this connection, while those words
        // were not routed yet, soon enough after them, and not without end.
        let realtime = self.item_bound_realtime();
        let has_live_fragment = self.fragments.len() > self.history_len;
        let thinks_behind = self.thinks_behind();
        let goes_on = self.fragments.last_mut().filter(|last| {
            has_live_fragment
                && !(of_user && realtime)
                && last.role == role
                && last.provider_session.as_deref() == Some(session)
                && last.revision.is_none_or(|revision| {
                    // The voice goes on talking after the agent was given the words.
                    revision > routed || (thinks_behind && !of_user && revision == routed)
                })
                && whole(&event["start_ms"]) - last.end_ms < FRAGMENT_GAP_MS
                && last.text.chars().count() + text.chars().count() <= FRAGMENT_SIGNS
        });
        if let Some(last) = goes_on {
            last.text += &text;
            last.end_ms = whole(&event["end_ms"]);
            last.revision = Some(revision);
        } else {
            self.fragments.push(Fragment {
                role: role.to_string(),
                text,
                provider_session: Some(session.to_string()),
                end_ms: whole(&event["end_ms"]),
                revision: Some(revision),
                at: Some(now.wall_ms),
                by_a_tool: false,
            });
        }
        let over = self.fragments.len().saturating_sub(FRAGMENTS_KEPT);
        let place = self.evicted_fragments;
        self.evicted_fragments += over;
        for (at, row) in self.fragments.drain(..over).enumerate() {
            self.past.push((place + at, row.clone()));
            if at >= self.history_len
                && direct
                && row.of_user()
                && row.says_something()
                && let Some(revision) = row.revision
            {
                self.evicted_user_revision = revision;
            }
        }
        self.history_len = self.history_len.saturating_sub(over);
        self.checkpoint(now);
        let mut transcript = event.clone();
        if new_input {
            transcript["type"] = json!("session.input_transcript.delta");
        }
        wire.phone(transcript);
    }
}
