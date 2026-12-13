//! A call of the Oracle: one conversation, with the Host between a phone and a voice.
//!
//! The phone sends sound and a few words of its own ([`super::phone`]). The voice model sends
//! sound, what it heard and what it said, and a word whenever it wants something done: it
//! holds no tools. The Host forwards the sound, keeps what was said as the talk of a thread,
//! has a router turn what the user asked into work for agents ([`Route`], in `routing.rs`),
//! and tells the voice what came of that work: between two turns of the talk and never into
//! one, a long answer in numbered parts ([`super::relay`]), each after the one before was
//! spoken, with a cue of sound for the phone ([`super::earcons`]). It tells the voice of what
//! else waits for the user ([`super::attention`]), one thing at a time, and holds everything
//! back while the call is put through to an agent.
//!
//! This is one machine with no clock, socket, store or model of its own. It is told what each
//! side said, that time passed and what the book of delegations has; it says what each side
//! is to be told through a [`Wire`], and what is to be kept and written is asked of it after.
//! One task owns it: what the Python Host orders with locks and threads is here the order in
//! which the machine is called.
//!
//! The Python Host's `oracle_live_stable.Conversation`, held to it by
//! `tests/fixtures/oracle-conversation-vectors.json`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::delegations::{Delegation, Status};
use super::gemini::Gemini;
use super::relay::{self, APPEND_CHARS, AUTO_PARTS, Handed, Relay, Said};
use super::{attention, earcons, phone, said, voice};
use crate::python;

pub(super) mod operator;
mod realtime;
mod types;
pub use types::*;
pub(in crate::oracle) use types::{
    AFTER_APPEND_MS, AFTER_OUTPUT_MS, AUDIBLE, CURSORS_KEPT, FINDINGS_KEPT, FRAGMENT_GAP_MS,
    FRAGMENT_SIGNS, FRAGMENTS_KEPT, NEVER, NOTHING_KEPT, ROUTE_FAILED, STOP_SPEAKING, UNSUPPORTED,
    VoiceProtocol,
};

/// An output transcript can arrive while the last microphone samples
/// of a direct request still have no words. This evidence is call-local.
#[derive(Debug, Clone, Copy)]
pub(super) struct DirectReply {
    pub(super) revision: i64,
    pub(super) routed_revision: i64,
    pub(super) audio: DirectAudio,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DirectAudio {
    /// The microphone was heard only before the last transcript.
    BeforeTranscript,
    /// Sound after the prefix and before the first reply delta.
    Pending,
    /// Playback stopped or the user continued across the reply.
    Uncertain,
    /// Fresh sound before the next words, or no microphone evidence.
    Separate,
}

/// The conversation of one call.
#[derive(Debug, Clone)]
pub struct Conversation {
    pub(super) voice_protocol: VoiceProtocol,
    realtime_input: Option<realtime::Utterance>,
    seen_items: BTreeSet<String>,
    usage: super::usage::LiveUsage,
    pub(super) provider_session: String,
    pub(super) principal: String,
    pub(super) thread_id: String,
    contexts: Vec<Value>,
    pub(super) strategy: Strategy,
    pub(super) contact: String,
    pub(super) direct_prefix: String,
    ids: Ids,
    pub(super) fragments: Vec<Fragment>,
    /// Retained prefix from before opening or resuming. Older fragments can
    /// lack a revision, so a revision check alone cannot isolate them.
    pub(super) history_len: usize,
    pub(super) revision: i64,
    pub(super) routed_revision: i64,
    pub(super) resume_revision: i64,
    seen_sources: BTreeSet<String>,
    last_input: i64,
    last_output: i64,
    pub(super) last_transcript: i64,
    last_append: i64,
    speaking: bool,
    // The player can drain the last short buffer before the routing silence
    // timer expires. Only forwarded PCM incurs a new drain obligation.
    pending_drain: bool,
    user_spoke_at: Option<i64>,
    opening_answered: bool,
    pub(super) narration: String,
    earcons: bool,
    progress_interval: i64,
    cues: Vec<(String, String)>,
    pub(super) owned: BTreeSet<String>,
    pub(super) background: BTreeSet<String>,
    /// The answers that were told: their last part was handed over.
    results_sent: BTreeSet<String>,
    results_seen: BTreeSet<String>,
    /// The answers a stop of their agent left untold: never told by themselves, in this call
    /// or a later one of the thread.
    silenced: BTreeSet<String>,
    pending: Vec<Delegation>,
    forwarded: Map<String, Value>,
    pub(super) relays: BTreeMap<String, Relay>,
    /// The relays that are answers of delegations, each with what its answer is known by
    /// where it is the contact's own.
    findings: BTreeMap<String, Option<String>>,
    cursors: Map<String, Value>,
    active: Option<String>,
    /// Proposals on this socket only. Checkpoints and the router see the
    /// last written positions even while a function waits for another tool.
    readouts: VecDeque<turns::Readout>,
    wanted: Vec<String>,
    /// Revision at the first sighting of a function, including functions
    /// queued behind another route. A finished ID stays reserved with no
    /// revision, so a duplicate callback cannot take another route's place.
    seen_at: BTreeMap<String, Option<realtime::RequestPoint>>,
    /// Absolute fragment position, so evicting history never retargets
    /// a cancellation to a newer fragment at the same array index.
    evicted_fragments: usize,
    /// A direct request cannot be recovered from the remaining suffix.
    pub(super) evicted_user_revision: i64,
    pub(super) direct_reply: Option<DirectReply>,
    /// Where the latest microphone burst began if earlier audio was
    /// covered. Cancellation may share a packet with the new words.
    direct_onset: Option<i64>,
    withdrawn: Option<realtime::Withdrawal>,
    routing: usize,
    pub(super) admitted: BTreeSet<i64>,
    pub(super) admissions: Vec<Admission>,
    /// What waits for the user that the voice was told of, or is not to be told of: each
    /// as its kind, a colon and its id.
    told: BTreeSet<String>,
    last_looked: Option<i64>,
    last_told: Option<i64>,
    held: bool,
    /// The next request needs speech after this boundary.
    retired_revision: Option<i64>,
    // The phone has asked to end the call. The provider may still
    // owe a final usage or session.closed event on the open socket.
    closing: bool,
    closed: bool,
    /// The wall's time of the last moment the talk was to be kept, until it was taken.
    dirty: Option<i64>,
}

/// Whether sound is somebody speaking: PCM16, loud enough on the whole.
pub fn audible(sound: &[u8]) -> bool {
    let (samples, _) = sound.as_chunks::<2>();
    let squares = samples
        .iter()
        .map(|pair| f64::from(i16::from_le_bytes(*pair)).powi(2));
    #[allow(clippy::cast_precision_loss)]
    let mean = squares.sum::<f64>() / samples.len() as f64;
    !samples.is_empty() && mean > AUDIBLE
}

/// A whole number of an event, where it has one.
fn whole(value: &Value) -> i64 {
    #[allow(clippy::cast_possible_truncation)]
    let cut = |fraction: f64| fraction as i64;
    value
        .as_i64()
        .or_else(|| value.as_f64().map(cut))
        .unwrap_or(0)
}

pub(super) fn digest(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

impl Conversation {
    /// The conversation of a call that begins now.
    pub fn begin(begin: Begin, wall_ms: i64) -> Self {
        let mut call = Self {
            provider_session: begin.provider_session.to_string(),
            principal: begin.principal.to_string(),
            thread_id: begin.thread.thread_id.to_string(),
            contexts: Vec::new(),
            strategy: begin.strategy,
            contact: begin.contact.to_string(),
            direct_prefix: begin.direct_prefix.to_string(),
            ids: begin.ids,
            fragments: Vec::new(),
            history_len: 0,
            revision: 0,
            routed_revision: 0,
            resume_revision: 0,
            seen_sources: BTreeSet::new(),
            last_input: NEVER,
            last_output: NEVER,
            last_transcript: NEVER,
            last_append: NEVER,
            speaking: false,
            pending_drain: false,
            user_spoke_at: None,
            opening_answered: false,
            narration: "on".to_string(),
            earcons: true,
            progress_interval: 0,
            cues: Vec::new(),
            voice_protocol: VoiceProtocol::GptLive,
            realtime_input: None,
            seen_items: BTreeSet::new(),
            usage: super::usage::LiveUsage::new(super::usage::Billing::Api),
            owned: BTreeSet::new(),
            background: BTreeSet::new(),
            results_sent: BTreeSet::new(),
            results_seen: BTreeSet::new(),
            silenced: BTreeSet::new(),
            pending: Vec::new(),
            forwarded: Map::new(),
            relays: BTreeMap::new(),
            findings: BTreeMap::new(),
            cursors: Map::new(),
            active: None,
            readouts: VecDeque::new(),
            wanted: Vec::new(),
            seen_at: BTreeMap::new(),
            evicted_fragments: 0,
            evicted_user_revision: 0,
            direct_reply: None,
            direct_onset: None,
            withdrawn: None,
            routing: 0,
            admitted: BTreeSet::new(),
            admissions: Vec::new(),
            told: begin.thread.told.iter().cloned().collect(),
            last_looked: None,
            last_told: None,
            held: false,
            retired_revision: None,
            closing: false,
            closed: false,
            dirty: None,
        };
        let mut resumed = BTreeSet::new();
        let thread = begin.thread;
        let saved = thread.saved;
        let texts = |name: &str| -> BTreeSet<String> {
            let listed = saved[name].as_array().into_iter().flatten();
            listed
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        };
        // A call that begins soon after the one before goes on as that call: its work
        // is still told as it ends, and nothing waits for the user to speak first.
        let since = saved["call_active_ms"]
            .as_i64()
            .map(|active| wall_ms - active);
        if since.is_some_and(|since| (0..=RESUME_WITHIN_MS).contains(&since)) {
            resumed = texts("call_work");
            call.opening_answered = true;
        }
        let kept = saved["fragments"].as_array().map_or(&[][..], Vec::as_slice);
        let from = kept.len().saturating_sub(FRAGMENTS_KEPT);
        let kept = kept[from..].iter();
        call.fragments = kept
            .filter_map(|row| serde_json::from_value(row.clone()).ok())
            .collect();
        call.revision = saved["revision"].as_i64().unwrap_or(0);
        call.resume_revision = call.revision;
        let routed = saved["routed_revision"].as_i64();
        call.routed_revision = routed.unwrap_or(call.resume_revision);
        // A checkpoint tied to a connection can outlive a switch of voice
        // providers. Only its results can resume, never its pending commands.
        if saved["provider_session"].is_string() {
            call.keep_as_history();
        }
        call.results_sent = texts("results_sent");
        // What a stop silenced, where a Host that keeps it kept it: none where one did not.
        call.silenced = texts("silenced_results");
        call.results_seen = call.results_sent.union(&call.silenced).cloned().collect();
        if let Some(forwarded) = saved["forwarded_findings"].as_object() {
            call.forwarded = forwarded.clone();
        }
        if let Some(cursors) = saved["relay_cursors"].as_object() {
            call.cursors = cursors.clone();
        }
        if saved["narration"] == "off" {
            call.narration = "off".to_string();
        }
        call.earcons = saved["earcons"] != false;
        call.owned.extend(thread.work.iter().cloned());
        call.contexts = thread.contexts.to_vec();
        // Work that was handed on before this call is told when it is asked for, and never
        // by itself.
        call.background = call.owned.difference(&resumed).cloned().collect();
        call
    }

    pub fn revision(&self) -> i64 {
        self.revision
    }

    /// Up to where the talk was routed.
    pub fn routed_revision(&self) -> i64 {
        self.routed_revision
    }

    pub fn narration(&self) -> &str {
        &self.narration
    }

    pub fn earcons(&self) -> bool {
        self.earcons
    }

    fn keep_as_history(&mut self) {
        self.routed_revision = self.routed_revision.max(self.resume_revision);
        self.retire_requests();
    }

    pub fn use_gemini(&mut self) {
        self.voice_protocol = VoiceProtocol::Gemini;
        self.usage = super::usage::LiveUsage::new(super::usage::Billing::Gemini);
        // Gemini cannot bind a function to words from an earlier call,
        // including legacy snapshots with no connection tag.
        self.keep_as_history();
    }

    pub fn use_openai_realtime(&mut self) {
        self.voice_protocol = VoiceProtocol::OpenAIRealtime;
    }

    pub fn use_elevenlabs(&mut self) {
        self.voice_protocol = VoiceProtocol::ElevenLabs;
    }

    pub fn usage(&self) -> Value {
        self.usage.snapshot()
    }

    /// The Host's owner wants no cues, whatever was kept.
    pub fn without_earcons(&mut self) {
        self.earcons = false;
    }

    /// The user has spoken in this call and the voice has answered.
    pub fn opening_answered(&self) -> bool {
        self.opening_answered
    }

    pub fn fragments(&self) -> &[Fragment] {
        &self.fragments
    }

    /// How many routings are wanted or under way.
    pub fn routing(&self) -> usize {
        self.routing
    }

    /// The call is put through to an agent: the voice is told nothing new.
    pub fn held(&self) -> bool {
        self.held
    }

    /// The delegations that are this call's own to tell of, and those of them that were
    /// handed on before it.
    pub fn owned(&self) -> &BTreeSet<String> {
        &self.owned
    }

    pub fn background(&self) -> &BTreeSet<String> {
        &self.background
    }

    /// A delegation is this call's own.
    pub fn owns(&mut self, delegation_id: &str) {
        self.owned.insert(delegation_id.to_string());
    }

    /// Record a link verified by the Host before a replacement can preempt
    /// receipt delivery. A successor uses `call_work` to resume announcements.
    pub fn owns_and_checkpoint(&mut self, id: &str, now: Now) {
        if !id.is_empty() && self.owned.insert(id.to_owned()) {
            self.checkpoint(now);
        }
    }

    pub fn results_seen(&self) -> &BTreeSet<String> {
        &self.results_seen
    }

    /// The results that wait to be told, in their order.
    pub fn pending(&self) -> impl Iterator<Item = &str> {
        self.pending.iter().map(|row| row.delegation_id.as_str())
    }

    /// The cues that wait for the voice to be quiet: each with the agent it is pitched by.
    pub fn cues(&self) -> &[(String, String)] {
        &self.cues
    }

    /// The voice is heard speaking.
    pub fn speaking(&self) -> bool {
        self.speaking
    }

    pub fn progress_interval(&self) -> i64 {
        self.progress_interval
    }

    /// The text that is being told in parts, and every text that was.
    pub fn active_relay(&self) -> Option<&Relay> {
        self.active.as_ref().and_then(|key| self.relays.get(key))
    }

    pub fn relays(&self) -> impl Iterator<Item = &str> {
        self.relays.keys().map(String::as_str)
    }

    /// The voice said that the session is over.
    pub fn closed(&self) -> bool {
        self.closed
    }

    /// What the voice wants routed next, by the id it gave: taken out of the line.
    pub fn next_wanted(&mut self) -> Option<String> {
        (!self.wanted.is_empty()).then(|| self.wanted.remove(0))
    }

    pub fn wanted(&self) -> &[String] {
        &self.wanted
    }

    /// What is to be kept of the call, where anything changed since it was last asked for.
    pub fn to_keep(&mut self) -> Option<Value> {
        let wall_ms = self.dirty.take()?;
        // Only this call's work can be told by itself in a call that goes on in its place
        // (what is older is handed on there), so only of that is kept what was told and what
        // a stop silenced: the thread is every call's with the contact, and must not grow.
        let work: BTreeSet<&String> = self.owned.difference(&self.background).collect();
        let of_work = |ids: &BTreeSet<String>| -> Vec<String> {
            let ids = ids.iter().filter(|id| work.contains(id));
            ids.cloned().collect()
        };
        let older = self.forwarded.len().saturating_sub(FINDINGS_KEPT);
        let forwarded: Map<String, Value> =
            self.forwarded.clone().into_iter().skip(older).collect();
        let silenced = of_work(&self.silenced);
        // Only this socket can bind a Realtime request to its input item.
        // On any successor (including another provider), keep those words
        // as history. The active socket still needs its live routing boundary.
        let boundary = if self.openai_realtime() {
            self.revision
        } else {
            self.routed_revision
        };
        let mut kept = json!({
            "revision": self.revision,
            "fragments": self.fragments,
            "results_sent": of_work(&self.results_sent),
            "forwarded_findings": forwarded,
            "provider_session": self.provider_session,
            "relay_cursors": self.cursors,
            "narration": self.narration,
            "earcons": self.earcons,
            "routed_revision": boundary,
            "call_active_ms": wall_ms,
            "call_work": work,
        });
        if !silenced.is_empty() {
            kept["silenced_results"] = json!(silenced);
        }
        Some(kept)
    }

    /// The actions that were begun since this was last asked: to be written.
    pub fn begun(&mut self) -> Vec<Admission> {
        std::mem::take(&mut self.admissions)
    }

    /// A later microphone attack still has no words. Retire this
    /// proposal and all overlapping requests without enqueuing work.
    /// A receipt for something already done is still recorded normally.
    pub fn missing_gemini_tail(&mut self, id: &str, wire: &mut dyn Wire, now: Now) {
        if self.voice_protocol != VoiceProtocol::Gemini || !self.route_current(id) {
            return;
        }
        self.retire_input();
        self.discard_pending_readouts();
        self.checkpoint(now);
        self.append("commentary", "The end of the request may be missing. Ask the user to repeat the full request. Do not repeat work already handed off.", wire);
    }

    /// The talk is to be kept as it is now.
    pub(super) fn checkpoint(&mut self, now: Now) {
        self.dirty = Some(now.wall_ms);
    }

    /// The call ends: when, is kept with its thread, so that a call that begins soon after
    /// goes on as this one.
    pub fn ends(&mut self, now: Now) {
        self.readouts.clear();
        self.retire_input();
        self.checkpoint(now);
    }

    /// Tells the voice something of the Host's own. A text too long for one piece is cut,
    /// and says so: long texts are relayed in parts, and this is only the last guard.
    pub fn append(&mut self, kind: &str, content: &str, wire: &mut dyn Wire) {
        wire.voice(self.append_event(kind, content));
    }

    fn append_event(&mut self, kind: &str, content: &str) -> Value {
        let content = if content.chars().count() > APPEND_CHARS {
            let note = voice::cut_note();
            let room = APPEND_CHARS.saturating_sub(note.chars().count());
            format!("{}{note}", python::first(content, room))
        } else {
            content.to_string()
        };
        json!({
            "type": format!("session.{kind}.append"),
            "delegation_id": null,
            "event_id": self.ids.next(),
            "content": content,
        })
    }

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
        let Some(event) = phone::event(raw) else {
            wire.phone(json!({ "type": "oracle_v2.notice", "message": UNSUPPORTED }));
            return Phoned::Unsupported;
        };
        match event["type"].as_str().unwrap_or("") {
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
            "session.input_audio.append" if self.held => Phoned::Taken,
            "oracle_v2.input_ended" => {
                // A controller's explicit Done applies only to confirmed
                // Realtime calls. A route loss or mute cannot commit speech.
                if !self.held && self.voice_protocol == VoiceProtocol::OpenAIRealtime {
                    wire.voice(event);
                }
                Phoned::Taken
            }
            "oracle_v2.interrupt" => {
                self.readouts.clear();
                self.retire_input();
                if matches!(
                    self.voice_protocol,
                    VoiceProtocol::Gemini | VoiceProtocol::OpenAIRealtime
                ) {
                    // The phone already discarded the interrupted tail.
                    self.pending_drain = false;
                }
                if self.openai_realtime() && event.get("interrupt_id").is_some() {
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
                    let loud = audible(&sound);
                    if loud {
                        self.direct_microphone_onset(now);
                        self.last_input = now.ms;
                        if let Some(reply) = &mut self.direct_reply {
                            // More sound cannot resolve an outstanding tail or
                            // retroactively separate words across the reply.
                            let pending = reply.revision > self.routed_revision
                                && matches!(
                                    reply.audio,
                                    DirectAudio::Pending | DirectAudio::Uncertain
                                );
                            reply.audio = if reply.revision != self.revision || pending {
                                DirectAudio::Uncertain
                            } else {
                                DirectAudio::Separate
                            };
                        }
                    }
                    observe(&sound, loud);
                }
                wire.voice(event);
                Phoned::Taken
            }
        }
    }

    fn active_mut(&mut self) -> Option<&mut Relay> {
        let key = self.active.as_ref()?;
        self.relays.get_mut(key)
    }

    fn drain_audio(&mut self, wire: &mut dyn Wire) {
        if std::mem::take(&mut self.pending_drain) {
            wire.phone(json!({ "type": "oracle_v2.quiet" }));
        }
    }

    /// What the voice sent.
    pub fn voice(&mut self, event: &Value, wire: &mut dyn Wire, now: Now) {
        if event["type"] != "session.started"
            && self.usage.observe(event)
            && self.voice_protocol == VoiceProtocol::Gemini
        {
            let mut frame = self.usage.snapshot();
            frame["type"] = json!("oracle_v2.usage");
            wire.phone(frame);
        }
        match event["type"].as_str().unwrap_or("") {
            "oracle_v2.realtime_input" if self.openai_realtime() => {
                self.realtime_changed(event["item_id"].as_str());
            }
            "session.input_transcript.delta" if self.openai_realtime() => {
                self.realtime_words(event, wire, now);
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
            "oracle_v2.interrupt_ack" if self.openai_realtime() => wire.phone(event.clone()),
            "oracle_v2.realtime_audio_complete"
                if self.voice_protocol == VoiceProtocol::OpenAIRealtime =>
            {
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
                self.pending_drain = false;
                // The voice stopped for the user: what the phone still holds of its reply
                // is no longer the answer.
                self.speaking = false;
                if let Some(relay) = self.active_mut() {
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
    fn transcribed(&mut self, of_user: bool, event: &Value, wire: &mut dyn Wire, now: Now) {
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
        let realtime = self.openai_realtime();
        let has_live_fragment = self.fragments.len() > self.history_len;
        let goes_on = self.fragments.last_mut().filter(|last| {
            has_live_fragment
                && !(of_user && realtime)
                && last.role == role
                && last.provider_session.as_deref() == Some(session)
                && last.revision.is_none_or(|revision| revision > routed)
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
            });
        }
        let over = self.fragments.len().saturating_sub(FRAGMENTS_KEPT);
        self.evicted_fragments += over;
        for row in self.fragments.drain(..over).skip(self.history_len) {
            if direct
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

mod turns;
