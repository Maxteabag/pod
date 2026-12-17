//! Gemini Live in the event vocabulary of an Oracle call. Times are monotonic seconds.
use super::conversation::{Conversation, Now, ReadoutWrite};
use super::said;
use super::usage::round;
use crate::python::truthy;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

mod duplex;
mod managed;
pub use managed::ManagedFunctions;

#[cfg(test)]
mod tests;

/// Internal marker queued after the final PCM from this packet. Some sessions
/// send only turnComplete. An interrupted turn must flush instead of draining.
pub fn playback_boundary(message: &Value) -> Option<Effect> {
    let content = &message["serverContent"];
    (!truthy(&content["interrupted"])
        && (content["generationComplete"] == true || content["turnComplete"] == true))
        .then(|| Effect::Event(json!({"type": "oracle_v2.gemini_audio_complete"})))
}

pub const SETUP_SECONDS: u64 = 10;

/// On either personal handshake, accept setup metadata but never let an
/// error, a tool call or model content double as the acknowledgement.
pub fn setup_complete(message: &Value) -> bool {
    message["setupComplete"].is_object()
        && message.as_object().is_some_and(|fields| {
            fields.iter().all(|(name, value)| {
                matches!(
                    name.as_str(),
                    "setupComplete" | "sessionResumptionUpdate" | "usageMetadata"
                ) && value.is_object()
            })
        })
}

/// How long the second voice is passed over after it failed (`FAILURE_HOLD_SECONDS`).
pub const HOLD_SECONDS: f64 = 600.;
pub fn healthy(now: f64, failed_at: Option<f64>) -> bool {
    healthy_for(now, failed_at, HOLD_SECONDS)
}
/// The same, with a hold the Host was told.
pub fn healthy_for(now: f64, failed_at: Option<f64>, hold_seconds: f64) -> bool {
    failed_at.is_none_or(|at| now - at >= hold_seconds)
}

pub use super::VoiceEffect as Effect;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum RequestState {
    #[default]
    Live,
    /// The provider withdrew this ID and will not accept an answer for it.
    Cancelled,
    /// A mixed managed batch can retire words but cannot authorize work.
    Unbound,
    /// Still owed an answer. Only a newly withdrawn span may need clarification.
    Overlap { clarify_at: Option<i64> },
}

struct Part {
    text: String,
    /// Narration preferences and stop instructions belong to the call.
    instruction: bool,
}

#[derive(Default)]
struct Request {
    parts: Vec<Part>,
    speak: bool,
    state: RequestState,
}
pub struct Gemini {
    model: String,
    duplex: Option<duplex::Duplex>,
    last_video: Option<f64>,
    voice: String,
    pub languages: Vec<String>,
    opened: f64,
    setup: Option<Value>,
    pub began: bool,
    pub closed: bool,
    handle: Value,
    deadline: Option<f64>,
    reconnects: usize,
    calls: BTreeMap<String, Request>,
    // The gateway reserves a slot until it sees a reply or cancellation.
    // After a cut it is owed just the ID, never the words.
    managed_replies: Option<BTreeSet<String>>,
    // Cancellations (including during a replacement handshake) and fresh
    // callbacks whose accompanying words could not be attributed.
    withdrawn_ids: Vec<String>,
    clarify_revision: Option<i64>,
    // A replacement socket continues the call. Never let a replay replace
    // collected parts or resurrect a finished, ignored or cancelled request.
    personal_ids: BTreeSet<String>,
    routing: Option<String>,
    speaking: bool,
    muted: bool,
    tokens: BTreeMap<String, i64>,
    estimate: f64,
}
fn list(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}
const DELEGATE: &str = "delegate_to_agent";
const FUNCTION_ID_BYTES: usize = 256;
const FUNCTION_IDS: usize = 16_384;

impl Gemini {
    pub fn model(&self) -> &str {
        &self.model
    }

    pub fn new(model: String, voice: String, opened: f64) -> Self {
        Self {
            duplex: None,
            last_video: None,
            model,
            voice,
            opened,
            languages: Vec::new(),
            setup: None,
            began: false,
            closed: false,
            handle: Value::Null,
            deadline: None,
            reconnects: 0,
            calls: BTreeMap::new(),
            managed_replies: None,
            withdrawn_ids: Vec::new(),
            clarify_revision: None,
            personal_ids: BTreeSet::new(),
            routing: None,
            speaking: false,
            muted: false,
            tokens: BTreeMap::new(),
            estimate: 0.,
        }
    }
    pub fn personal(model: String, voice: String, opened: f64) -> Self {
        let duplex = model == super::GEMINI_DUPLEX_MODEL;
        let mut gemini = Self::new(model, voice, opened);
        if duplex {
            gemini.duplex = Some(duplex::Duplex::default());
        }
        gemini
    }

    pub fn uses_legacy_health(&self) -> bool {
        !matches!(self.model.as_str(), super::GEMINI_LIVE_MODEL | super::GEMINI_DUPLEX_MODEL)
    }

    fn setup(&self, session: &Value) -> Value {
        let mut setup: Value =
            serde_json::from_str(include_str!("gemini-setup.json")).unwrap_or_default();
        let mut words = said(&session["instructions"]);
        words.push_str(
            setup["systemInstruction"]["parts"][0]["text"]
                .as_str()
                .unwrap_or(""),
        );
        let history = list(&session["input"])
            .iter()
            .flat_map(|v| list(&v["content"]))
            .filter_map(|v| v["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        if !history.is_empty() {
            words.push_str("\n\n[Host, context] ");
            words.push_str(&history);
        }
        setup["model"] = json!(format!("models/{}", self.model));
        setup["generationConfig"]["speechConfig"]["voiceConfig"]["prebuiltVoiceConfig"]["voiceName"] =
            json!(self.voice);
        setup["systemInstruction"]["parts"][0]["text"] = json!(words);
        if !self.languages.is_empty() {
            setup["inputAudioTranscription"] = json!({"languageCodes": self.languages});
        }
        setup
    }
    pub fn setup_sent(&self) -> bool {
        self.setup.is_some()
    }
    pub fn send(&mut self, event: &Value, now: f64) -> Vec<Effect> {
        let effect = match event["type"].as_str() {
            Some("session.start") => {
                let setup = self.setup(&event["session"]);
                let wire = if self.is_duplex() {
                    duplex::Duplex::create(&setup, &self.model, &self.voice)
                } else {
                    json!({"setup":setup})
                };
                self.setup = Some(setup);
                Effect::Send(wire)
            }
            Some(super::phone::VIDEO_APPEND) => {
                let Some((data, mime)) = super::phone::video(event) else {
                    return vec![];
                };
                if super::gemini_model(&self.model).is_none()
                    || self.last_video.is_some_and(|last| now - last < 1.)
                {
                    return vec![];
                }
                self.last_video = Some(now);
                Effect::Send(if self.is_duplex() {
                    json!({"event_type":"input.video.append","mime_type":mime,"data":data})
                } else {
                    json!({"realtimeInput":{"video":{"data":data,"mimeType":mime}}})
                })
            }
            Some("session.input_audio.append") if self.is_duplex() => {
                return self.duplex.as_mut().and_then(|d| d.audio(&event["audio"], now)).into_iter().collect();
            }
            Some("session.input_audio.append") => Effect::Audio(
                json!({"realtimeInput":{"audio":{"data":event["audio"],"mimeType":"audio/pcm;rate=24000"}}}),
            ),
            Some(
                kind @ ("session.commentary.append"
                | "session.thinking.append"
                | "session.instructions.append"),
            ) => {
                let part = Part {
                    text: said(&event["content"]),
                    instruction: kind == "session.instructions.append",
                };
                return self
                    .context(kind == "session.commentary.append", part)
                    .into_iter()
                    .collect();
            }
            Some("session.close") if self.is_duplex() => {
                return self.duplex_complete(now).into_iter().collect();
            }
            Some("session.close") => {
                self.closed = true;
                Effect::Event(
                    json!({"type":"session.closed","reason":"client_closed","usage":self.usage(now)}),
                )
            }
            _ => return vec![],
        };
        vec![effect]
    }
    fn context(&mut self, speak: bool, part: Part) -> Option<Effect> {
        if let Some(request) = self.routing.as_ref().and_then(|id| self.calls.get_mut(id)) {
            request.parts.push(part);
            request.speak |= speak;
            return None;
        }
        // The Interactions transport has no mid-session text input.
        // Only an outstanding real tool call may carry Host words.
        if self.is_duplex() {
            return None;
        }
        let text = part.text;
        let label = if speak {
            "[Host, speak] "
        } else {
            "[Host, context] "
        };
        Some(Effect::Send(
            json!({"clientContent":{"turns":[{"role":"user","parts":[{"text":format!("{label}{text}")}]}],"turnComplete":speak}}),
        ))
    }
    pub fn interrupt(&mut self) {
        self.muted |= self.speaking;
        self.clarify_revision = None;
    }
    /// An interrupt or handoff retires the whole input, including collected
    /// context. A managed socket stays open and still owes uncancelled IDs.
    pub fn retire_input(&mut self) {
        self.routing = None;
        if let Some(duplex) = &mut self.duplex {
            duplex.retire_input();
        }
        if let Some(owed) = &mut self.managed_replies {
            for (id, request) in std::mem::take(&mut self.calls) {
                if request.state != RequestState::Cancelled {
                    owed.insert(id);
                }
            }
        } else {
            self.calls.clear();
        }
        self.withdrawn_ids.clear();
        self.clarify_revision = None;
    }

    /// Some functions never entered routing. Peek one ID at a time so the
    /// Host can drain ready cancellations before each finish hook. Only a
    /// finish or a provider cancellation consumes the obligation.
    pub fn next_abandoned(&self) -> Option<&str> {
        if self.closed {
            return None;
        }
        self.managed_replies.as_ref()?.first().map(String::as_str)
    }

    /// A cancellation can race a router answer. The caller must check this
    /// again before acting. A receipt for work already launched still stands.
    pub fn request_current(&self, id: &str) -> bool {
        self.began
            && !self.closed
            && self
                .calls
                .get(id)
                .is_some_and(|call| call.state == RequestState::Live)
    }

    /// Drain the whole packet before the Host takes another routing step.
    /// A cancellation or an unbound callback can withdraw words the active
    /// function would also use. Later, independently transcribed words stay current.
    pub fn withdraw_cancelled(&mut self, call: &mut Conversation, now: Now) {
        let before = call.routed_revision();
        for id in &self.withdrawn_ids {
            call.withdraw_gemini_request(id, now);
        }
        let through = call.routed_revision();
        if through > before {
            // A mixed batch also invalidates a waiting callback for the
            // same words. Do not describe it as a provider cancellation.
            let unbound = self.managed_replies.is_some()
                && self.withdrawn_ids.iter().any(|id| {
                    self.calls
                        .get(id)
                        .is_some_and(|r| r.state == RequestState::Unbound)
                });
            for (id, request) in &mut self.calls {
                if request.state == RequestState::Live
                    && call
                        .pending_revision(id)
                        .is_some_and(|r| r > before && r <= through)
                {
                    request.state = if unbound {
                        RequestState::Unbound
                    } else {
                        self.clarify_revision = Some(through);
                        RequestState::Overlap {
                            clarify_at: Some(through),
                        }
                    };
                }
            }
        }
        // A function can outlive its route while the phone cue is blocked.
        // Once finished, its ID stays spent and a later cancellation cannot
        // undo a successful write. Never reopen an explicitly cancelled ID.
        for id in self.withdrawn_ids.drain(..) {
            if !self.personal_ids.contains(&id) {
                continue;
            }
            let owner = call.gemini_readout_owner(&id).unwrap_or(&id);
            let Some(request) = self.calls.get_mut(owner) else {
                continue;
            };
            if request.state == RequestState::Live {
                request.state = RequestState::Overlap { clarify_at: None };
            }
            if matches!(call.next_readout(), Some(ReadoutWrite::Function(pending)) if pending == owner)
            {
                let write = ReadoutWrite::Function(owner.to_owned());
                call.discard_readout(&write);
            }
        }
        if call.held() || call.closed() || self.clarify_revision != Some(call.revision()) {
            self.clarify_revision = None;
        }
    }

    pub fn routing(&mut self, id: &str) {
        if self.calls.contains_key(id) {
            self.routing = Some(id.into());
        }
    }

    /// A microphone correction arrived without words. Discard the
    /// unfinished answer before adding the request for clarification.
    pub fn withhold_answer(&mut self, id: &str) {
        if self.personal_ids.contains(id)
            && let Some(request) = self.calls.get_mut(id)
        {
            request.parts.retain(|part| part.instruction);
            request.speak = false;
        }
    }

    pub fn finished(&mut self, id: &str) -> Vec<Effect> {
        if self.routing.as_deref() == Some(id) {
            self.routing = None;
        }
        if self
            .managed_replies
            .as_mut()
            .is_some_and(|owed| owed.remove(id))
        {
            // Bypass the normal fallback message. An empty result conveys
            // no admission and gives a discarded readout no delivery credit.
            return vec![self.delegation_response(id, "")];
        }
        let Some(mut request) = self.calls.remove(id) else {
            return vec![];
        };
        // A withdrawn function cannot turn its appends into standalone
        // speech or prefix a neutral response. Keep call-wide instructions.
        if request.state != RequestState::Live
            && (self.managed_replies.is_some() || self.personal_ids.contains(id))
        {
            request.parts.retain(|part| part.instruction);
            request.speak = false;
        }
        if matches!(request.state, RequestState::Cancelled | RequestState::Unbound) {
            let mut effects: Vec<_> = request
                .parts
                .into_iter()
                .filter_map(|part| self.context(request.speak, part))
                .collect();
            if request.state == RequestState::Unbound {
                effects.push(self.delegation_response(id, ""));
            }
            return effects;
        }
        let mut parts: Vec<_> = request.parts.into_iter().map(|part| part.text).collect();
        if let RequestState::Overlap { clarify_at } = request.state {
            // One clarification per ambiguous span. Never ask over a
            // correction or imply that the Host sent this request.
            let note = if clarify_at.is_some() && self.clarify_revision == clarify_at {
                self.clarify_revision = None;
                "A cancellation overlapped this request. Ask the user to restate the whole \
                 remaining request. Do not repeat work already handed off."
            } else {
                "This request overlapped a cancellation. Do not repeat it or announce a handoff."
            };
            parts.push(note.to_owned());
        }
        let result = parts.join("\n\n");
        let result = if result.is_empty() {
            "Sent to the Host. Any agent work reports back later; do not say it is done."
        } else {
            &result
        };
        vec![self.delegation_response(id, result)]
    }
    pub fn usage(&self, now: f64) -> Value {
        if self.is_duplex() {
            return self.duplex_usage(now);
        }
        json!({"seconds":round(now-self.opened,1),"tokens":self.tokens,"voice_estimate_usd":round(self.estimate,6),"reconnects":self.reconnects})
    }
    fn count(&mut self, usage: &Value) {
        let mut cost = 0.;
        for side in ["prompt", "response"] {
            for row in list(&usage[format!("{side}TokensDetails")]) {
                let Some(count) = row["tokenCount"].as_i64() else {
                    continue;
                };
                let modality = said(&row["modality"]);
                let modality = if modality.is_empty() {
                    "TEXT"
                } else {
                    &modality
                };
                let key = format!("{side}_{}", modality.to_lowercase());
                let total = self.tokens.entry(key).or_default();
                *total = total.saturating_add(count);
                let price = match (side, modality) {
                    ("prompt", "AUDIO") => 3.,
                    ("prompt", _) => 0.75,
                    (_, "AUDIO") => 12.,
                    _ => 4.5,
                };
                cost += count as f64 * price / 1e6;
            }
        }
        if let Some(count) = usage["thoughtsTokenCount"].as_i64() {
            let total = self.tokens.entry("thoughts".into()).or_default();
            *total = total.saturating_add(count);
            cost += count as f64 * 4.5 / 1e6;
        }
        self.estimate += cost;
    }
    // Same identity budget as the personal Realtime adapter. Refuse overflow
    // instead of evicting an ID that would then be actionable a second time.
    fn remember(&mut self, id: &str) -> Result<bool, &'static str> {
        if id.len() > FUNCTION_ID_BYTES || id.trim().is_empty() || self.personal_ids.contains(id) {
            return Ok(false);
        }
        if self.personal_ids.len() >= FUNCTION_IDS {
            return Err("too many Gemini function ids");
        }
        Ok(self.personal_ids.insert(id.to_owned()))
    }

    fn cancel(&mut self, id: &str) {
        if let Some(owed) = &mut self.managed_replies {
            owed.remove(id);
        }
        if let Some(call) = self.calls.get_mut(id)
            && call.state != RequestState::Cancelled
        {
            call.state = RequestState::Cancelled;
            self.withdrawn_ids.push(id.to_owned());
        }
    }

    fn cancellations(&mut self, message: &Value) -> Result<(), &'static str> {
        // Cancellation wins within a packet, including when it names a call
        // that has never arrived. A later replay cannot create the route.
        for id in list(&message["toolCallCancellation"]["ids"])
            .iter()
            .filter_map(Value::as_str)
        {
            self.remember(id)?;
            self.cancel(id);
        }
        Ok(())
    }

    /// Check a frame while waiting for either handshake. Even on a replacement
    /// socket, a rejected call ID cannot be replayed once the socket is ready.
    pub fn accept_setup(&mut self, message: &Value) -> Result<bool, &'static str> {
        if message.get("error").is_some_and(|error| !error.is_null()) {
            return Err("Gemini provider error");
        }
        if self.setup_sent() && !self.closed && setup_complete(message) {
            return Ok(true);
        }
        self.cancellations(message)?;
        for call in list(&message["toolCall"]["functionCalls"]) {
            if let Some(key) = call["id"].as_str() {
                self.remember(key)?;
            }
        }
        Ok(false)
    }

    fn fresh_calls(&mut self, tool: &mut Value, allowed: bool) -> Result<bool, &'static str> {
        let Some(calls) = tool.get_mut("functionCalls").and_then(Value::as_array_mut) else {
            return Ok(false);
        };
        for call in std::mem::take(calls) {
            // Remember the ID even while held or waiting for PCM.
            if let Some(key) = call["id"].as_str()
                && self.remember(key)?
                && allowed
            {
                calls.push(call);
            }
        }
        Ok(!calls.is_empty())
    }

    /// Filter a personal provider packet before translating any of it. The
    /// managed gateway has its own function protocol and never uses this path.
    pub fn personal_message(
        &mut self,
        mut message: Value,
        now: f64,
        listening: bool,
        id: impl FnMut() -> String,
    ) -> Result<Vec<Effect>, &'static str> {
        if self.is_duplex() {
            return self.duplex_message(&message, now, listening, id);
        }
        // Validate the original frame. Stripping a tool must not turn a mixed
        // setup packet into a valid acknowledgement.
        let handshake = !self.began || message.get("setupComplete").is_some();
        if self.closed || (handshake && !self.accept_setup(&message)?) {
            return Ok(Vec::new());
        }
        if message.get("error").is_some() {
            return Err("Gemini provider error");
        }
        // A malformed optional handle must not make a lost audio write
        // look resumable or replace the last usable handle.
        if let Some(update) = message.get_mut("sessionResumptionUpdate")
            && (update["resumable"] != true
                || update["newHandle"]
                    .as_str()
                    .is_none_or(|h| h.trim().is_empty()))
        {
            *update = Value::Null;
        }
        self.cancellations(&message)?;
        // A cancellation can accompany a spoken correction. Preserve the
        // correction on its own. Where the same packet also proposes work,
        // the transcript has no ID to separate the new proposal from the old.
        let allow_calls = listening
            && message.get("toolCallCancellation").is_none()
            && !truthy(&message["serverContent"]["interrupted"]);
        let take_words = match message.get_mut("toolCall") {
            Some(tool) => self.fresh_calls(tool, allow_calls)?,
            None => listening,
        };
        // A duplicate packet must not create a fresh transcript revision
        // for a later tool. Preserve every output and usage field.
        if !take_words
            && let Some(content) = message
                .get_mut("serverContent")
                .and_then(Value::as_object_mut)
        {
            content.remove("inputTranscription");
        }
        let mut effects = self.message(&message, now, id);
        if super::gemini_model(&self.model).is_some() {
            for effect in &mut effects {
                if let Effect::Event(event) = effect
                    && event["type"] == "session.started"
                {
                    event["session"]["video"] = json!(true);
                }
            }
        }
        effects.extend(playback_boundary(&message));
        Ok(effects)
    }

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
    fn delegation_response(&self, id: &str, result: &str) -> Effect {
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

mod resume;
