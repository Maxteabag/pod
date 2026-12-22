use super::*;

impl Gemini {
    /// Common translation of validated frames. Personal sockets enter via
    /// personal_message so input and function checks precede all effects.
    pub fn message(
        &mut self,
        message: &Value,
        now: f64,
        mut id: impl FnMut() -> String,
    ) -> Vec<Effect> {
        let mut effects = vec![];
        if message["setupComplete"].is_object() && !self.began {
            self.began = true;
            if message["podOracleReady"] == 1 {
                self.managed_replies = Some(BTreeSet::new());
            }
            effects.push(Effect::Event(json!({"type":"session.started","session":{"model":self.model,"voice":self.voice,"provider":"gemini"}})));
        }
        let update = &message["sessionResumptionUpdate"];
        if truthy(&update["resumable"]) && truthy(&update["newHandle"]) {
            self.handle = update["newHandle"].clone();
        }
        if let Some(go) = message.get("goAway") {
            let left = go["timeLeft"].as_str().and_then(seconds).unwrap_or(5.);
            self.deadline = Some(now + (left - 2.).max(0.));
        }
        let usage = &message["usageMetadata"];
        if usage.is_object() {
            self.count(&message["usageMetadata"]);
            effects.push(Effect::Event(
                json!({"type":"session.usage.updated","usage":self.usage(now)}),
            ));
        }
        let content = &message["serverContent"];
        if truthy(&content["interrupted"]) {
            self.speaking = false;
            self.muted = false;
            effects.push(Effect::Event(
                json!({"type":"session.output_audio.interrupted"}),
            ));
        }
        // A cancellation and the final bytes of that turn can share a
        // packet. Never put those bytes back after the interruption flush.
        let parts = if truthy(&content["interrupted"]) {
            &[][..]
        } else {
            list(&content["modelTurn"]["parts"])
        };
        for part in parts {
            if let Some(data) = part["inlineData"]["data"]
                .as_str()
                .filter(|data| !data.is_empty())
            {
                self.speaking = true;
                if !self.muted {
                    effects.push(Effect::Event(
                        json!({"type":"session.output_audio.delta","delta":data}),
                    ));
                }
            }
        }
        for (field, kind) in [
            ("inputTranscription", "session.input_transcript.delta"),
            ("outputTranscription", "session.output_transcript.delta"),
        ] {
            if let Some(text) = content[field]["text"]
                .as_str()
                .filter(|text| !text.is_empty())
            {
                let ms = ((now - self.opened) * 1000.) as i64;
                effects.push(Effect::Event(
                    json!({"type":kind,"delta":text,"event_id":id(),"start_ms":ms,"end_ms":ms}),
                ));
            }
        }
        if truthy(&content["turnComplete"]) {
            self.speaking = false;
            self.muted = false;
        }
        for call in list(&message["toolCall"]["functionCalls"]) {
            let Some(id) = call["id"].as_str().filter(|s| !s.is_empty()) else {
                continue;
            };
            if call["name"] != DELEGATE {
                effects.push(response(
                    id,
                    &call["name"],
                    json!({"error":"Unknown function; use delegate_to_agent."}),
                ));
            } else {
                self.calls.insert(id.into(), Request::default());
                effects.push(Effect::Event(json!({"type":"session.delegation.created","delegation":{"id":id,"request":said(&call["args"]["request"])}})));
            }
        }
        if let Some(owed) = &mut self.managed_replies {
            // The callback records the current revision for withdrawal,
            // even when no earlier function is waiting for those words.
            // It never has routing authority or carries a proposed request.
            for id in managed::unbound(message) {
                self.withdrawn_ids.push(id.to_owned());
                self.calls.insert(
                    id.to_owned(),
                    Request {
                        state: RequestState::Unbound,
                        ..Request::default()
                    },
                );
                effects.push(Effect::Event(json!({
                    "type":"session.delegation.created","delegation":{"id":id,"request":""}
                })));
            }
            for id in managed::abandoned(message) {
                if !self.calls.contains_key(id) {
                    owed.insert(id.to_owned());
                }
            }
        }
        for id in list(&message["toolCallCancellation"]["ids"])
            .iter()
            .filter_map(Value::as_str)
        {
            self.cancel(id);
        }
        effects
    }
    pub(super) fn delegation_response(&self, id: &str, result: &str) -> Effect {
        if self.is_duplex() {
            return Effect::Send(json!({"event_type":"function_result","call_id":id,
                "name":DELEGATE,"is_error":false,"result":result}));
        }
        response(
            id,
            &json!(DELEGATE),
            json!({"result":result,"scheduling":"WHEN_IDLE"}),
        )
    }
}

fn response(id: &str, name: &Value, value: Value) -> Effect {
    Effect::Send(
        json!({"toolResponse":{"functionResponses":[{"id":id,"name":name,"response":value}]}}),
    )
}
fn seconds(value: &str) -> Option<f64> {
    let text = value.trim().strip_suffix('s')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !text
        .split_once('.')
        .map_or_else(|| digits(text), |(a, b)| digits(a) && digits(b))
    {
        return None;
    }
    text.parse().ok()
}
