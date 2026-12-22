use super::*;

impl Session {
    pub(super) fn delegate(&mut self, id: String, request: &str, effects: &mut Vec<Effect>) {
        if !self.ask_for_clarification
            && let Speech::Committed(turn) = &self.speech
            && matches!(turn.words, Words::Heard)
        {
            effects.push(Event(json!({
                "type":"session.delegation.created","delegation":{"id":id,"request":request}
            })));
            self.handed.insert(id, turn.item.clone());
        }
    }

    // The default conversation permits just one generation. Only a user
    // commit can enable a tool. Commentary and function results cannot.
    pub(super) fn reply(&mut self, effects: &mut Vec<Effect>) {
        if !self.ready() {
            return;
        }
        if !self.within_limits() {
            return self.fail("provider_error", effects);
        }
        effects.extend(self.context.drain(..).map(Send));
        self.context_bytes = 0;
        if !matches!(self.response, Response::Idle) {
            return;
        }
        let narrate = self.speak && self.ready_for_readouts();
        let source = match &mut self.speech {
            Speech::Unclear => {
                self.speech = Speech::Quiet;
                Source::Question {
                    item: None,
                    instructions: UNCLEAR_END,
                    retried: false,
                }
            }
            Speech::Committed(t) if matches!(t.words, Words::ToolWaiting { .. }) => return,
            Speech::Committed(turn) if turn.needs_reply => {
                turn.needs_reply = false;
                let item = turn.item.clone();
                if self.ask_for_clarification {
                    Source::Question {
                        item: Some(item),
                        instructions: if matches!(turn.words, Words::Missing) {
                            NO_WORDS
                        } else {
                            CLARIFY
                        },
                        retried: false,
                    }
                } else {
                    Source::Answer(item)
                }
            }
            _ if narrate => Source::Host,
            _ => return,
        };
        // The initial request sees the context just appended. Retrying a
        // silent question must leave any later commentary waiting to speak.
        self.speak = false;
        self.request(source, effects);
    }

    pub(super) fn request(&mut self, source: Source, effects: &mut Vec<Effect>) {
        let mut response = json!({"tool_choice":"none"});
        if let Some(item) = source.item() {
            response["metadata"] = json!({"oracle_item_id":item});
        }
        match &source {
            Source::Answer(_) => response["tool_choice"] = json!("auto"),
            Source::Question { instructions, .. } => response["instructions"] = json!(instructions),
            Source::Host => {}
        }
        effects.push(Send(json!({"type":"response.create","response":response})));
        self.generation += 1;
        self.response = Response::Requested(source);
    }

    pub(super) fn interrupt(&mut self, local: bool, effects: &mut Vec<Effect>) {
        self.speak = false;
        let flush = self.last_audio.take().is_some()
            || matches!(
                self.response,
                Response::Streaming(_) | Response::Requested(_)
            );
        if local || flush {
            effects.push(Event(json!({"type":"session.output_audio.interrupted"})));
        }
        self.response = match mem::take(&mut self.response) {
            Response::Requested(source) => Response::CancellingRequest(source),
            Response::Streaming(output) => {
                self.cancel(&output.id, effects);
                Response::Cancelling(output.id)
            }
            other => other,
        };
        if local && !matches!(self.speech, Speech::Listening(_)) {
            self.ask_for_clarification = false;
        }
        if matches!(self.speech, Speech::Committed(_) | Speech::Unclear) {
            self.retire_turn(effects);
        }
    }

    pub(super) fn retire_turn(&mut self, effects: &mut Vec<Effect>) {
        if let Speech::Committed(turn) = &self.speech
            && let Words::ToolWaiting { call, .. } = &turn.words
        {
            effects.push(tool_output(
                call,
                "Interrupted before routing. No work was requested.",
            ));
        }
        self.speech = Speech::Quiet;
    }

    pub(super) fn cancel(&mut self, id: &str, effects: &mut Vec<Effect>) {
        let event = format!("cancel-{id}");
        effects.push(Send(
            json!({"type":"response.cancel", "response_id":id, "event_id":event}),
        ));
        self.cancels.insert(event);
    }

    pub(super) fn created(&mut self, response: &Value, effects: &mut Vec<Effect>) {
        let Some(id) = nonempty(&response["id"]) else {
            return self.fail("provider_error", effects);
        };
        if !self.seen_responses.insert(id.to_owned()) {
            return;
        }
        if response
            .get("status")
            .is_some_and(|status| status != "in_progress")
        {
            return self.fail("provider_error", effects);
        }
        if let Response::Requested(source) | Response::CancellingRequest(source) = &self.response
            && !source.matches(response)
        {
            return self.fail("invalid_session", effects);
        }
        self.response = match mem::take(&mut self.response) {
            Response::Requested(source) => Response::Streaming(Output {
                id: id.to_owned(),
                source,
                transcript: String::new(),
                deltas: HashSet::new(),
            }),
            Response::CancellingRequest(_) => {
                self.cancel(id, effects);
                Response::Cancelling(id.to_owned())
            }
            other => {
                // An unsolicited generation cannot take over a real request.
                self.cancel(id, effects);
                other
            }
        };
    }

    pub(super) fn delta(&mut self, event: &Value, ms: i64, effects: &mut Vec<Effect>) {
        let Response::Streaming(output) = &mut self.response else {
            return;
        };
        let Some(delta) = event["delta"].as_str().filter(|d| !d.is_empty()) else {
            return;
        };
        if event["response_id"] != output.id {
            return;
        }
        // Equal PCM can be distinct frames. Only a provider event identity
        // can prove a replay. The set dies with this generation.
        if let Some(id) = event.get("event_id") {
            let Some(id) = nonempty(id) else {
                return self.fail("provider_error", effects);
            };
            if !output.deltas.insert(id.to_owned()) {
                return;
            }
            if output.deltas.len() > limits::DELTAS {
                return self.fail("provider_error", effects);
            }
        }
        if event["type"] == "response.output_audio.delta" {
            if delta.trim().is_empty() {
                return;
            }
            if self.last_audio.as_ref() != Some(&output.id) {
                if matches!(output.source, Source::Question { .. }) && !(self.question_audio)(delta)
                {
                    return;
                }
                self.last_audio = Some(output.id.clone());
            }
            effects.push(Event(
                json!({"type":"session.output_audio.delta","delta":delta}),
            ));
        } else {
            if output.transcript.len() + delta.len() > limits::TEXT_BYTES {
                return self.fail("provider_error", effects);
            }
            output.transcript.push_str(delta);
            effects.push(transcript("output", event, delta, ms));
        }
    }

    pub(super) fn done(&mut self, event: &Value, ms: i64, effects: &mut Vec<Effect>) {
        let response = &event["response"];
        let Some(id) = nonempty(&response["id"]) else {
            return self.fail("provider_error", effects);
        };
        let cancel = format!("cancel-{id}");
        let cancelled = self.cancels.remove(&cancel);
        if cancelled && response["status"] == "completed" {
            // A completed generation may have beaten our cancel. Keep only
            // the last such correlation for its late inactive-cancel error.
            self.crossed_cancel = Some(cancel);
        }
        let output = match mem::take(&mut self.response) {
            Response::Streaming(output) if output.id == id => output,
            Response::Cancelling(expected) if expected == id => {
                if !matches!(
                    response["status"].as_str(),
                    Some("completed" | "cancelled" | "incomplete")
                ) {
                    return self.fail("provider_error", effects);
                }
                return self.functions(response, None, effects);
            }
            other => {
                self.response = other;
                // An unsolicited terminal event cannot release our request,
                // nor may a replayed creation later claim that identity.
                self.seen_responses.insert(id.to_owned());
                self.functions(response, None, effects);
                return;
            }
        };
        // Allow an inactive-cancel error through creation of the next
        // generation, then expire that exception when it settles.
        self.crossed_cancel = None;
        if !output.source.matches(response) {
            return self.fail("invalid_session", effects);
        }
        // Audio and arguments each have a .done even for cancelled responses.
        // Only the final response status settles playback and permits a handoff.
        if response["status"] != "completed" {
            self.functions(response, None, effects);
            return match response["status"].as_str() {
                // A provider cancellation can also precede the next
                // onset. Preserve the unresolved clause across that gap.
                Some("cancelled") if output.source.belongs_to(self.input_item()) => {
                    self.supersede_input(effects);
                }
                Some("cancelled") => {
                    // A Host readout can race a pending direct transcript.
                    // Flush only the cancelled playback, keeping the input.
                    if self.last_audio.as_ref() == Some(&output.id) {
                        self.last_audio = None;
                        effects.push(Event(json!({"type":"session.output_audio.interrupted"})));
                    }
                }
                Some("incomplete") => {
                    // A partial question that already reached the relay
                    // must neither repeat nor settle the clarification.
                    if self.last_audio.as_ref() != Some(&output.id) {
                        self.finish_question(output.source, false, effects);
                    }
                }
                _ => self.fail("provider_error", effects),
            };
        }
        self.completed(output, event, ms, effects);
    }

    pub(super) fn completed(
        &mut self,
        output: Output,
        event: &Value,
        ms: i64,
        effects: &mut Vec<Effect>,
    ) {
        let response = &event["response"];
        let emitted_audio = self.last_audio.as_ref() == Some(&output.id);
        if emitted_audio {
            if let Some(rest) = audio_transcript(response)
                .and_then(|full| full.strip_prefix(output.transcript.as_str()))
                && !rest.is_empty()
            {
                effects.push(transcript("output", event, rest, ms));
            }
            effects.push(Event(json!({"type":"oracle_v2.realtime_audio_complete"})));
        }
        self.functions(response, Some(&output.source), effects);
        self.finish_question(output.source, emitted_audio, effects);
    }

    pub(super) fn finish_question(
        &mut self,
        mut source: Source,
        emitted_audio: bool,
        effects: &mut Vec<Effect>,
    ) {
        if self.ask_for_clarification
            && let Source::Question { item, retried, .. } = &mut source
            && item.as_deref() == self.input_item()
        {
            // A transcript or a terminal status alone cannot separate two
            // clauses. Try the same tool-free question once, then surface
            // the provider failure instead of silently waiting or looping.
            if !emitted_audio {
                if *retried {
                    return self.fail("provider_error", effects);
                }
                *retried = true;
                return self.request(source, effects);
            }
            self.ask_for_clarification = false;
            if let Speech::Committed(turn) = &mut self.speech
                && matches!(turn.words, Words::Pending)
            {
                turn.words = Words::HistoryOnly;
            }
        }
    }

    pub(super) fn functions(
        &mut self,
        response: &Value,
        source: Option<&Source>,
        effects: &mut Vec<Effect>,
    ) {
        let mut authorized = !self.direct
            && matches!((source, &self.speech),
            (Some(Source::Answer(item)), Speech::Committed(turn))
                if &turn.item == item);
        for call in response["output"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|item| item["type"] == "function_call")
        {
            let Some(id) = nonempty(&call["call_id"]) else {
                continue;
            };
            // Even an interrupted call ID cannot be replayed for later speech.
            if !self.seen_calls.insert(id.to_owned()) || source.is_none() {
                continue;
            }
            if authorized && let Some(request) = request_for_host(call) {
                authorized = false;
                self.tool(id, request, effects);
            } else {
                effects.push(tool_output(id, "Clarp refused this function call."));
            }
        }
    }

    pub(super) fn tool(&mut self, id: &str, request: String, effects: &mut Vec<Effect>) {
        let Speech::Committed(turn) = &mut self.speech else {
            return;
        };
        match turn.words {
            Words::Pending => {
                turn.words = Words::ToolWaiting {
                    call: id.to_owned(),
                    request,
                }
            }
            Words::Heard => self.delegate(id.to_owned(), &request, effects),
            Words::Missing => effects.push(tool_output(id, NO_WORDS)),
            Words::HistoryOnly | Words::ToolWaiting { .. } => {}
        }
    }
}
