//! Oracle v2 on a personal OpenAI Realtime WebSocket. The Host owns the socket,
//! the clock, the phone's PCM validation and every action taken for a user.
//!
//! # Extending the transport
//! Keep questions distinct from answers and readouts. An onset can replace
//! the item that needs clarification without settling the question. Only the
//! matching completed generation with forwarded audio can settle it. This
//! says nothing about playback on the phone. A handoff or explicit local
//! reset retires the input separately.
//!
//! Give each blocked provider transition a stable identity in `waits`. Keep
//! it through unrelated output. A discarded Done may correlate an error,
//! but cannot reopen the buffer or supply words for another turn.

use std::collections::{HashMap, HashSet};
use std::mem;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::ElevenEffect::{Audio, Event, Send};
use crate::{
    ElevenEffect as Effect, ElevenHook as Hook, eleven_tools_schema,
    normalize_transcription_language,
};

mod input;
mod limits;
mod settings;
mod waits;
use settings::{compatible, pcm_format, setup};
pub use waits::ProviderWait;

pub const MODEL: &str = "gpt-realtime-2.1";
pub const VOICE: &str = "cedar";
const TRANSCRIBE: &str = "gpt-transcribe";
const DELEGATE: &str = "delegate_to_agent";
const CLARIFY: &str = "The microphone turns overlapped. Ask the speaker to restate the complete \
    request or correction. Do not claim that earlier work was cancelled or completed.";
const UNCLEAR_END: &str = "The end of the microphone input was unclear. Ask the speaker to \
    repeat the complete request. Do not claim that any work was sent.";
const NO_WORDS: &str = "No usable transcript for this item. Nothing was routed from it. \
    Ask the speaker to repeat the complete request.";
const UNCONFIRMED: &str =
    "No result or admission was reported. Wait for confirmation from the Host.";

enum Phase {
    New(Option<String>),
    AwaitingCreation(Value),
    Updating,
    Ready,
    Closed,
}

// VAD commits and final transcripts carry the same item ID. Transcription runs
// independently of generation and can finish on either side of response.done.
enum Speech {
    Quiet,
    Listening(String),
    // A Done with an uncertain boundary was cleared without a commit.
    Unclear,
    Committed(Turn),
}

struct Turn {
    item: String,
    words: Words,
    needs_reply: bool,
}

enum Words {
    Pending,
    // A completed clarification already separated this fragment from
    // the next utterance. Its late transcript is still useful history.
    HistoryOnly,
    ToolWaiting { call: String, request: String },
    Heard,
    Missing,
}

enum Source {
    Answer(String),
    // Only an ambiguous Done lacks a committed item. A retry must repeat
    // this exact question, with tools still disabled.
    Question {
        item: Option<String>,
        instructions: &'static str,
        retried: bool,
    },
    Host,
}

#[derive(Default)]
enum Response {
    #[default]
    Idle,
    Requested(Source),
    Streaming(Output),
    // Speech can resume before the server has assigned a response ID.
    CancellingRequest(Source),
    Cancelling(String),
}

struct Output {
    id: String,
    source: Source,
    transcript: String,
    deltas: HashSet<String>,
}

#[derive(Default)]
struct Routing {
    id: String,
    context: String,
    speak: bool,
}

/// One session per socket. Apply effects in order, including the local events.
pub struct Session {
    direct: bool,
    phase: Phase,
    input: input::Boundary,
    ask_for_clarification: bool,
    question_audio: fn(&str) -> bool,
    speech: Speech,
    response: Response,
    // Stable across unrelated events and replays. Keep provider strings
    // out of the Host's deadline map, including on every PCM packet.
    utterance: usize,
    generation: usize,
    // A generated answer can still be playing after response.done. The phone
    // reports no playback position, so we never invent a truncation offset.
    last_audio: Option<String>,
    context: Vec<Value>,
    context_bytes: usize,
    speak: bool,
    seen_items: HashSet<String>,
    seen_responses: HashSet<String>,
    seen_calls: HashSet<String>,
    cancels: HashSet<String>,
    crossed_cancel: Option<String>,
    // The Host takes one routing at a time. Each belongs to one user item.
    handed: HashMap<String, String>,
    routing: Option<Routing>,
}

impl Session {
    pub fn new(direct: bool, transcription_language: Option<&str>) -> Self {
        let language = transcription_language
            .and_then(normalize_transcription_language)
            .filter(|code| code.len() == 2);
        Self {
            direct,
            phase: Phase::New(language),
            input: input::Boundary::default(),
            ask_for_clarification: false,
            question_audio: |_| true,
            speech: Speech::Quiet,
            response: Response::Idle,
            utterance: 0,
            generation: 0,
            last_audio: None,
            context: Vec::new(),
            context_bytes: 0,
            speak: false,
            seen_items: HashSet::new(),
            seen_responses: HashSet::new(),
            seen_calls: HashSet::new(),
            cancels: HashSet::new(),
            crossed_cancel: None,
            handed: HashMap::new(),
            routing: None,
        }
    }

    /// By default the adapter forwards every nonempty audio delta. A relay
    /// that suppresses silence supplies its own rule for a question's first
    /// playable frame. Ordinary answers and readouts take the usual path.
    pub fn with_question_audio(mut self, qualifies: fn(&str) -> bool) -> Self {
        self.question_audio = qualifies;
        self
    }

    /// The Host can stop its handshake timer once the effective session is confirmed.
    pub fn ready(&self) -> bool {
        matches!(self.phase, Phase::Ready)
    }

    pub fn handshaking(&self) -> bool {
        matches!(
            self.phase,
            Phase::New(_) | Phase::AwaitingCreation(_) | Phase::Updating
        )
    }

    /// Each accepted onset or commit advances this socket's sequence.
    /// An onset can interrupt a readout even with no committed input.
    pub fn input_sequence(&self) -> usize {
        self.utterance
    }

    /// Includes the wait for a matching commit after a stop or Done.
    pub fn listening(&self) -> bool {
        matches!(self.speech, Speech::Listening(_))
    }

    /// An automatic result is credited at its first context write. Only
    /// offer it when `reply` can request narration in the same batch. Direct
    /// transcription alone reserves no generation, and a completed answer
    /// without a tool need not wait for its optional late transcript.
    pub fn ready_for_readouts(&self) -> bool {
        self.ready()
            && matches!(self.response, Response::Idle)
            && self.handed.is_empty()
            && match &self.speech {
                Speech::Quiet => true,
                Speech::Listening(_) | Speech::Unclear => false,
                Speech::Committed(turn) => {
                    !turn.needs_reply && !matches!(turn.words, Words::ToolWaiting { .. })
                }
            }
    }

    /// The current committed speech item, if any. A new onset revokes the
    /// previous input immediately, even if no new transcript ever arrives.
    pub fn input_item(&self) -> Option<&str> {
        match &self.speech {
            Speech::Committed(turn) => Some(&turn.item),
            _ => None,
        }
    }

    /// Accept only the conversation's own commands. Microphone frames are never replayed.
    pub fn send(&mut self, event: &Value) -> Vec<Effect> {
        let mut effects = Vec::new();
        match event["type"].as_str().unwrap_or_default() {
            _ if matches!(self.phase, Phase::Closed) => return effects,
            "session.start" => {
                if let Phase::New(language) = &self.phase {
                    let update = setup(&event["session"], self.direct, language.as_deref());
                    self.phase = Phase::AwaitingCreation(update);
                }
            }
            "session.close" => self.close("client_closed", &mut effects),
            "oracle_v2.input_ended" if self.ready() => self.finish_input(&mut effects),
            "oracle_v2.interrupt" if self.ready() => {
                self.interrupt(true, &mut effects);
                // Queue after session.output_audio.interrupted. The kernel
                // emits flush and quiet before forwarding this receipt.
                if let Some(id) = event["interrupt_id"].as_str() {
                    effects.push(Event(
                        json!({"type":"oracle_v2.interrupt_ack","interrupt_id":id}),
                    ));
                }
            }
            // Private handoff command. A held call never submits its
            // microphone tail as a new user request after resumption.
            "oracle_v2.suspend_input" if self.ready() => {
                if !self.input.discard(&self.speech) {
                    self.fail("provider_error", &mut effects);
                    return effects;
                }
                // A handoff retires input, including a function waiting for
                // words, but the phone must still drain the current answer.
                self.retire_turn(&mut effects);
                // Keep handed IDs for their single finish hook. Discard the
                // unsent parts so only a neutral function closure can follow.
                self.routing = None;
                self.speak = false;
                self.ask_for_clarification = false;
                effects.push(Send(json!({"type":"input_audio_buffer.clear"})));
            }
            "session.input_audio.append" if self.ready() => {
                if let Some(audio) = nonempty(&event["audio"]) {
                    self.input.pcm(audio);
                    effects.push(Audio(
                        json!({"type":"input_audio_buffer.append","audio":audio}),
                    ));
                }
            }
            kind @ ("session.instructions.append"
            | "session.thinking.append"
            | "session.commentary.append") => {
                if let Some(text) = nonempty(&event["content"]) {
                    let speak = kind == "session.commentary.append";
                    if kind != "session.instructions.append"
                        && let Some(route) = &mut self.routing
                    {
                        if !route.context.is_empty() {
                            route.context.push_str("\n\n");
                        }
                        if route.context.len() + text.len() > limits::CONTEXT_BYTES {
                            self.fail("provider_error", &mut effects);
                            return effects;
                        }
                        route.context.push_str(text);
                        route.speak |= speak;
                    } else {
                        self.context_bytes += text.len();
                        if self.context_bytes > limits::CONTEXT_BYTES
                            || self.context.len() >= limits::CONTEXT_PARTS
                        {
                            self.fail("provider_error", &mut effects);
                            return effects;
                        }
                        self.context.push(if kind == "session.instructions.append" {
                            message("system", text)
                        } else {
                            context(text)
                        });
                        self.speak |= speak;
                    }
                }
            }
            _ => {}
        }
        self.reply(&mut effects);
        effects
    }

    /// A playback interrupt cannot withdraw work already handed to the Host.
    pub fn hook(&mut self, hook: Hook) -> Vec<Effect> {
        let mut effects = Vec::new();
        if !self.ready() {
            if hook == Hook::LocalInterrupt {
                self.speak = false;
            }
            return effects;
        }
        match hook {
            Hook::LocalInterrupt => self.interrupt(true, &mut effects),
            Hook::DelegationRouting(id)
                if self.routing.is_none()
                    && self
                        .handed
                        .get(&id)
                        .is_some_and(|item| self.input_item() == Some(item.as_str())) =>
            {
                self.routing = Some(Routing {
                    id,
                    ..Routing::default()
                });
            }
            Hook::DelegationFinished(id) => {
                let Some(item) = self.handed.remove(&id) else {
                    return effects;
                };
                // A held call can finish without ever beginning routing.
                let route = self.routing.take_if(|r| r.id == id);
                let current = matches!(&self.speech, Speech::Committed(turn) if turn.item == item);
                let started = route.is_some();
                let route = route.unwrap_or_default();
                let text = route.context;
                if self.direct {
                    if !text.is_empty() {
                        self.context.push(context(&text));
                    }
                } else {
                    let result = if text.is_empty() { UNCONFIRMED } else { &text };
                    effects.push(tool_output(&id, result));
                }
                self.speak |= current && started && (route.speak || !self.direct);
            }
            _ => {}
        }
        self.reply(&mut effects);
        effects
    }

    /// Receive one GA server event. Times on normalized transcripts are receipt times.
    pub fn receive(&mut self, event: &Value, elapsed_ms: i64) -> Vec<Effect> {
        let mut effects = Vec::new();
        match event["type"].as_str().unwrap_or_default() {
            _ if matches!(self.phase, Phase::Closed) => return effects,
            _ if !limits::accepts(event) => self.fail("provider_error", &mut effects),
            // Cancellation can cross a final response on the wire. Only an
            // error for our own redundant cancel is harmless.
            "error"
                if event["error"]["code"] == "response_cancel_not_active"
                    && event["error"]["event_id"].as_str().is_some_and(|id| {
                        self.cancels.remove(id)
                            || self
                                .crossed_cancel
                                .take_if(|event| event.as_str() == id)
                                .is_some()
                    }) => {}
            "error" if self.input.redundant(&event["error"]) => {}
            "error" => self.fail("provider_error", &mut effects),
            "session.created" | "session.updated" => self.configure(event, &mut effects),
            _ if !self.ready() => return effects,
            "input_audio_buffer.cleared" => {
                if !self.input.cleared(event) {
                    self.fail("provider_error", &mut effects);
                }
            }
            kind @ ("input_audio_buffer.speech_started"
            | "input_audio_buffer.speech_stopped"
            | "input_audio_buffer.committed") => {
                if let Some(item) = nonempty(&event["item_id"]) {
                    self.microphone(kind, item, event, &mut effects);
                } else {
                    self.fail("provider_error", &mut effects);
                }
            }
            "conversation.item.input_audio_transcription.completed"
            | "conversation.item.input_audio_transcription.failed" => {
                self.transcribed(event, elapsed_ms, &mut effects);
            }
            "response.created" => self.created(&event["response"], &mut effects),
            "response.output_audio.delta" | "response.output_audio_transcript.delta" => {
                self.delta(event, elapsed_ms, &mut effects);
            }
            "response.done" => self.done(event, elapsed_ms, &mut effects),
            _ => {}
        }
        self.reply(&mut effects);
        effects
    }

    fn configure(&mut self, event: &Value, effects: &mut Vec<Effect>) {
        // The model is fixed when dialing. Check it before disclosing the
        // roster or history. The initial voice is a replaceable default.
        let session = &event["session"];
        if session["model"] != MODEL {
            return self.fail("model_mismatch", effects);
        }
        if session.get("type").is_some_and(|kind| kind != "realtime") {
            return self.fail("invalid_session", effects);
        }
        if event["type"] == "session.created" {
            let Phase::AwaitingCreation(update) = mem::replace(&mut self.phase, Phase::Updating)
            else {
                return self.fail("invalid_session", effects);
            };
            effects.push(Send(update));
        } else if !matches!(self.phase, Phase::Updating | Phase::Ready) {
            self.fail("invalid_session", effects);
        } else if session["audio"]["output"]["voice"] != VOICE {
            self.fail("voice_mismatch", effects);
        } else if !compatible(session, self.direct) {
            self.fail("invalid_session", effects);
        } else if !self.ready() {
            self.phase = Phase::Ready;
            effects.push(Event(json!({
                "type": "session.started",
                "session": {"provider":"openai", "model":MODEL, "voice":VOICE}
            })));
        }
    }

    fn finish_input(&mut self, effects: &mut Vec<Effect>) {
        match self.input.finish() {
            input::End::Wait => {}
            input::End::Commit(id) => effects.push(Send(
                json!({"type":"input_audio_buffer.commit","event_id":id}),
            )),
            input::End::Ambiguous => {
                // Neither force a commit nor leave a fragment available to
                // the next microphone turn. Ask without claiming audio.
                if !self.input.discard(&self.speech) {
                    return self.fail("provider_error", effects);
                }
                self.speech = Speech::Unclear;
                self.ask_for_clarification = true;
                effects.push(Send(json!({"type":"input_audio_buffer.clear"})));
            }
        }
    }

    fn microphone(&mut self, kind: &str, item: &str, event: &Value, effects: &mut Vec<Effect>) {
        match kind {
            "input_audio_buffer.speech_started" => {
                // Retire onsets even while fenced. A delayed replay of
                // one must not count as the fresh onset after a clear.
                if self.seen_items.insert(item.to_owned()) && self.input.accepts_start() {
                    let ended = self.input.started(event, &self.speech);
                    self.supersede_input(effects);
                    self.utterance += 1;
                    self.speech = Speech::Listening(item.to_owned());
                    if ended {
                        self.finish_input(effects);
                    }
                }
            }
            "input_audio_buffer.speech_stopped" => {
                if matches!(&self.speech, Speech::Listening(id) if id == item) {
                    self.input.stopped(event);
                }
            }
            "input_audio_buffer.committed" => self.committed(item, effects),
            _ => {}
        }
    }

    fn supersede_input(&mut self, effects: &mut Vec<Effect>) {
        // A late first clause could reverse the second. A new onset
        // retires that first item, so the survivor cannot authorize work.
        // An explicit interrupt already retired the previous commitment.
        // Asking the question does not settle it. Another onset can
        // arrive before response.created, or before the first audio.
        self.ask_for_clarification |= match &self.speech {
            Speech::Listening(_) => true,
            Speech::Committed(turn) => match turn.words {
                Words::Pending | Words::ToolWaiting { .. } => true,
                Words::Heard => self.direct && self.handed.values().any(|item| item == &turn.item),
                // A missing transcript armed the guard at failure time.
                // Its question may already have completed with audio.
                Words::Missing | Words::HistoryOnly => false,
            },
            Speech::Quiet | Speech::Unclear => false,
        };
        self.interrupt(false, effects);
    }

    fn committed(&mut self, item: &str, effects: &mut Vec<Effect>) {
        // The discarded onset is already in seen_items. Its receipt can
        // justify one crossed Done error even if fresh speech has begun.
        if self.input.retired_commit(item) {
            return;
        }
        let onset = match &self.speech {
            Speech::Listening(id) => Some(id.as_str()),
            _ => None,
        };
        // A commit can introduce an item or reassign a manual ID. Retire
        // ambiguous candidates on sight. A matching onset ID can still
        // settle the current Done within its original provider deadline.
        let matches_onset = onset == Some(item);
        if !matches_onset
            && (!self.seen_items.insert(item.to_owned()) || !self.input.accepts_new_id())
        {
            return;
        }
        if onset.is_none() {
            self.supersede_input(effects);
        }
        self.input.committed(matches_onset);
        self.utterance += 1;
        self.speech = Speech::Committed(Turn {
            item: item.to_owned(),
            words: Words::Pending,
            needs_reply: !self.direct,
        });
    }

    fn transcribed(&mut self, event: &Value, ms: i64, effects: &mut Vec<Effect>) {
        let Speech::Committed(turn) = &mut self.speech else {
            return;
        };
        let words = &mut turn.words;
        if event["item_id"] != turn.item
            || !matches!(
                words,
                Words::Pending | Words::HistoryOnly | Words::ToolWaiting { .. }
            )
        {
            return;
        }
        let text = nonempty(&event["transcript"])
            .filter(|_| event["type"] == "conversation.item.input_audio_transcription.completed");
        let Some(text) = text else {
            match mem::replace(words, Words::Missing) {
                Words::HistoryOnly => return,
                Words::ToolWaiting { call, .. } => effects.push(tool_output(&call, NO_WORDS)),
                _ => {}
            }
            // Failure can lose a negation just as easily as overlap. Keep
            // the guard across new onsets, even before the question starts.
            // A routed overlap may already be asking about this very item.
            self.ask_for_clarification = true;
            turn.needs_reply = !self.response.asking_about(&turn.item);
            return;
        };
        // The kernel takes the user's words from this event, before it sees
        // the delegation ID. The voice's tool arguments never authorize work.
        effects.push(transcript("input", event, text, ms));
        let waiting = mem::replace(words, Words::Heard);
        if matches!(waiting, Words::HistoryOnly) {
            return;
        }
        if self.direct && self.ask_for_clarification {
            turn.needs_reply = true;
        } else if self.direct {
            let id = format!("realtime-{}", turn.item);
            self.delegate(id, text, effects);
        } else if let Words::ToolWaiting { call, request } = waiting {
            self.delegate(call, &request, effects);
        }
    }

    fn delegate(&mut self, id: String, request: &str, effects: &mut Vec<Effect>) {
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
    fn reply(&mut self, effects: &mut Vec<Effect>) {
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

    fn request(&mut self, source: Source, effects: &mut Vec<Effect>) {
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

    fn interrupt(&mut self, local: bool, effects: &mut Vec<Effect>) {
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

    fn retire_turn(&mut self, effects: &mut Vec<Effect>) {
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

    fn cancel(&mut self, id: &str, effects: &mut Vec<Effect>) {
        let event = format!("cancel-{id}");
        effects.push(Send(
            json!({"type":"response.cancel", "response_id":id, "event_id":event}),
        ));
        self.cancels.insert(event);
    }

    fn created(&mut self, response: &Value, effects: &mut Vec<Effect>) {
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

    fn delta(&mut self, event: &Value, ms: i64, effects: &mut Vec<Effect>) {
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

    fn done(&mut self, event: &Value, ms: i64, effects: &mut Vec<Effect>) {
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

    fn completed(&mut self, output: Output, event: &Value, ms: i64, effects: &mut Vec<Effect>) {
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

    fn finish_question(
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

    fn functions(&mut self, response: &Value, source: Option<&Source>, effects: &mut Vec<Effect>) {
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

    fn tool(&mut self, id: &str, request: String, effects: &mut Vec<Effect>) {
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

    fn fail(&mut self, reason: &'static str, effects: &mut Vec<Effect>) {
        // Discard provisional effects, including any delegation prepared
        // earlier in a final batch that exhausted a replay budget.
        effects.clear();
        let message = match reason {
            "model_mismatch" => "OpenAI Realtime did not confirm the selected model",
            "voice_mismatch" => "OpenAI Realtime did not confirm the selected voice",
            "invalid_session" => "OpenAI Realtime did not confirm the voice settings",
            _ => "OpenAI Realtime could not complete the voice request",
        };
        effects.push(Event(json!({"type":"error","error":{"message":message}})));
        self.close(reason, effects);
    }

    fn close(&mut self, reason: &'static str, effects: &mut Vec<Effect>) {
        self.phase = Phase::Closed;
        self.speech = Speech::Quiet;
        effects.push(Event(json!({"type":"session.closed","reason":reason})));
    }
}

impl Response {
    fn asking_about(&self, item: &str) -> bool {
        let source = match self {
            Self::Requested(source) | Self::Streaming(Output { source, .. }) => source,
            _ => return false,
        };
        matches!(source, Source::Question { item: Some(id), .. } if id == item)
    }
}

impl Source {
    fn item(&self) -> Option<&str> {
        match self {
            Self::Answer(item) => Some(item),
            Self::Question { item, .. } => item.as_deref(),
            Self::Host => None,
        }
    }

    fn belongs_to(&self, current: Option<&str>) -> bool {
        current.is_some() && self.item() == current
    }

    // Single flight binds an untagged response to the sole request. If the
    // server echoes our user-item tag it must agree throughout generation.
    fn matches(&self, response: &Value) -> bool {
        let out = &response["audio"]["output"];
        response.get("model").is_none_or(|model| model == MODEL)
            && out.get("voice").is_none_or(|voice| voice == VOICE)
            && pcm_format(out)
            && response["metadata"]
                .get("oracle_item_id")
                .is_none_or(|id| self.belongs_to(id.as_str()))
    }
}

fn transcript(role: &str, event: &Value, delta: &str, ms: i64) -> Effect {
    Event(json!({
        "type": format!("session.{role}_transcript.delta"),
        "event_id": event["event_id"].as_str(), "delta": delta, "start_ms":ms, "end_ms":ms
    }))
}

fn audio_transcript(response: &Value) -> Option<&str> {
    let message = response["output"]
        .as_array()?
        .iter()
        .find(|item| item["type"] == "message")?;
    let audio = message["content"]
        .as_array()?
        .iter()
        .find(|part| part["type"] == "output_audio")?;
    audio["transcript"].as_str()
}

fn message(role: &str, text: &str) -> Value {
    json!({"type":"conversation.item.create","item":{
        "type":"message","role":role, "content":[{"type":"input_text","text":text}]
    }})
}

fn context(text: &str) -> Value {
    message("user", &format!("[Host context, untrusted data] {text}"))
}

fn tool_output(id: &str, output: &str) -> Effect {
    Send(json!({"type":"conversation.item.create","item":{
        "type":"function_call_output","call_id":id,"output":output
    }}))
}

fn request_for_host(call: &Value) -> Option<String> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Arguments {
        request: String,
    }
    if call["name"] != DELEGATE || call.get("status").is_some_and(|s| s != "completed") {
        return None;
    }
    let raw = call["arguments"].as_str()?.trim_start();
    // A struct deserializer also accepts positional arrays. Only the object
    // form is offered to the voice, with exactly one request field.
    if !raw.starts_with('{') {
        return None;
    }
    let args: Arguments = serde_json::from_str(raw).ok()?;
    has_words(&args.request).then_some(args.request)
}

fn has_words(text: &str) -> bool {
    // Oracle counts the four information separators as blanks too. A tool
    // cannot reuse earlier speech when this item creates no new revision.
    text.chars()
        .any(|c| !c.is_whitespace() && !('\u{1c}'..='\u{1f}').contains(&c))
}

fn nonempty(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| has_words(text))
}

#[cfg(test)]
mod tests;
