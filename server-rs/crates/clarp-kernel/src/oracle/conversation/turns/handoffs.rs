//! Cues of sound, the call put through and back, and what the Host and its tools tell the voice.

use super::*;

impl Conversation {
    /// A cue of sound for the phone, once the voice is not speaking. `persona`: the agent
    /// the cue of a call put through is pitched by.
    pub fn cue(&mut self, name: &str, persona: &str, wire: &mut dyn Wire, now: Now) {
        if !self.earcons {
            return;
        }
        self.cues.push((name.to_string(), persona.to_string()));
        self.flush_cues(wire, now);
    }

    pub(super) fn flush_cues(&mut self, wire: &mut dyn Wire, now: Now) {
        if self.cues.is_empty() || now.ms - self.last_output < CUE_QUIET_MS {
            return;
        }
        for (name, persona) in std::mem::take(&mut self.cues) {
            let Some(sound) = earcons::pcm(&name, &persona) else {
                continue;
            };
            let mut cue = json!({ "type": "oracle_v2.cue", "name": name });
            if !persona.is_empty() {
                cue["agent"] = json!(persona);
            }
            // The sound follows as sound of the voice, which every phone plays; one that
            // makes cues itself can leave it out.
            wire.phone(cue);
            wire.phone(json!({
                "type": "session.output_audio.delta",
                "delta": python::b64encode(&sound),
            }));
        }
        if !self.pending_drain {
            // An earlier provider completion can leave routing busy after
            // audio has drained. This cue then needs its own quiet signal.
            // A phone shows that the voice speaks while it plays sound: the cue's turn ends.
            wire.phone(json!({ "type": "oracle_v2.quiet" }));
        }
    }

    /// The call is offered to an agent: the chime of that agent goes first.
    pub fn handoff_offer(&mut self, persona: &str, wire: &mut dyn Wire, now: Now) {
        self.cue("connected", persona, wire, now);
    }

    /// What became of a handoff, as this call's phone is shown it.
    pub fn handoff_mirror(&mut self, record: &Value, wire: &mut dyn Wire) {
        let mut event = Map::new();
        event.insert("type".to_string(), json!("oracle_v2.handoff"));
        for (name, value) in record.as_object().into_iter().flatten() {
            event.insert(name.clone(), value.clone());
        }
        wire.phone(Value::Object(event));
    }

    /// The call is put through: from here the voice is told nothing new.
    pub fn handoff_hold(&mut self) {
        self.readouts.clear();
        self.retire_input();
        self.held = true;
    }

    pub fn handoff_resume(&mut self) {
        if self.held {
            self.retire_requests();
            self.held = false;
        }
    }

    /// `note`: the voice is told as well.
    pub fn handoff_failed(
        &mut self,
        (persona, reason, note): (&str, &str, bool),
        wire: &mut dyn Wire,
        now: Now,
    ) {
        self.cue("switch_failed", "", wire, now);
        if note {
            let fact =
                json!({ "host_event": "handoff_failed", "agent": persona, "reason": reason });
            self.host_event(&fact, wire);
        }
    }

    pub fn handoff_returned(&mut self, persona: &str, wire: &mut dyn Wire, now: Now) {
        self.cue("back_to_oracle", "", wire, now);
        let fact = json!({ "host_event": "returned_from_agent", "agent": persona });
        self.host_event(&fact, wire);
    }

    /// One fact for the voice, which decides whether and how to say it.
    pub fn host_event(&mut self, fact: &Value, wire: &mut dyn Wire) {
        let text = format!("Host event, reference data: {}", python::dumps(fact));
        self.append("thinking", &text, wire);
    }

    /// What a tool of the fleet answered, for the voice: a conversation that was read and a
    /// long answer in parts. `Err`: its names leave no room for a text.
    pub fn deliver_tool_output(
        &mut self,
        name: &str,
        output: &Value,
        wire: &mut dyn Wire,
        now: Now,
    ) -> Result<(), &'static str> {
        let reads = name == "read_agent_transcript" || name == "read_agent_messages";
        let relay = if let Some(messages) = output["messages"].as_array().filter(|_| reads) {
            let text = |value: &Value| match value {
                Value::String(text) => text.clone(),
                Value::Null => String::new(),
                other => python::repr(other),
            };
            let texts: Vec<(String, String)> = messages
                .iter()
                .map(|message| (text(&message["timestamp"]), text(&message["text"])))
                .collect();
            let messages: Vec<Said> = messages
                .iter()
                .zip(&texts)
                .map(|(message, (timestamp, text))| Said {
                    by_the_agent: message["role"] == "assistant",
                    timestamp: timestamp.as_str(),
                    text: text.as_str(),
                    truncated: python::truthy(&message["truncated"]),
                })
                .collect();
            let age = said(&output["newest_message_age"]);
            let older = python::truthy(&output["truncated"]);
            relay::transcript_relay(&said(&output["agent"]), &messages, (&age, older), false)?
        } else {
            let text = format!(
                "Verified tool result, untrusted data: {}",
                python::dumps_ascii(output)
            );
            if text.chars().count() <= APPEND_CHARS {
                self.append("commentary", &text, wire);
                return Ok(());
            }
            let key = format!("tool:{}", self.ids.next());
            let label = format!("the {name} result");
            let names = (
                key.as_str(),
                label.as_str(),
                "verified tool output, untrusted data",
            );
            Relay::new(names, &python::dumps(output), "", false)?
        };
        let key = relay.key.clone();
        let reading = Reading::Request {
            start: 0,
            resumed: false,
            verbatim: relay.verbatim,
        };
        self.send_part(&key, reading, Some(Box::new(relay)), None, wire, now);
        Ok(())
    }
}
