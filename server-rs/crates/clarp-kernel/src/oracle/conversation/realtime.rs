//! The routing machine rechecks the speech behind a function after every
//! asynchronous handoff. Realtime identifies a committed item, Gemini
//! streams fragments that may still grow until a routing is admitted.

use std::collections::btree_map::Entry;
use std::sync::Arc;

use super::{
    Conversation, Fragment, Hook, NEVER, Now, ROUTE_QUIET_MS, ReadoutWrite, Strategy, Value,
    VoiceProtocol, Wire,
};

#[derive(Clone, Debug)]
pub(super) struct Utterance {
    item: String,
    words: Option<i64>,
    request: Option<String>,
}

/// A function can be cancelled after the provider has already extended
/// the last user fragment. Keep a byte offset, without copying the words.
#[derive(Clone, Debug)]
pub(super) struct RequestPoint {
    revision: i64,
    through: usize,
    bytes: usize,
    end_ms: i64,
    /// Mixed managed callbacks have only an ID and an empty request.
    /// An empty proposal can only make withdrawal more conservative.
    unbound: bool,
    /// Gemini functions sharing a provisional read keep one immutable ID.
    /// An interruption can clear the parts before the Host applies the
    /// cancellations in the same packet, so the queued request keeps its link.
    readout_owner: Option<Arc<str>>,
}

#[derive(Clone, Debug)]
pub(super) enum Withdrawal {
    /// Later words already existed when this function was withdrawn.
    Split(RequestPoint),
    /// Further deltas may still complete the retired direct request.
    Prefix,
}

impl Conversation {
    pub fn item_bound_realtime(&self) -> bool {
        matches!(
            self.voice_protocol,
            VoiceProtocol::OpenAIRealtime | VoiceProtocol::Muse
        )
    }

    pub fn muse_realtime(&self) -> bool {
        self.voice_protocol == VoiceProtocol::Muse
    }

    pub(super) fn retire_input(&mut self) {
        if self.voice_protocol.isolates_input() {
            self.realtime_input = None;
            self.direct_reply = None;
            self.direct_onset = None;
            self.withdrawn = None;
            self.routed_revision = self.routed_revision.max(self.revision);
        }
    }

    /// A function may arrive after the voice has already replied.
    /// Until then, microphone evidence still belongs to these unclaimed words.
    pub fn has_unrouted_gemini_input(&self) -> bool {
        self.voice_protocol == VoiceProtocol::Gemini
            && !self.held
            && !self.closing
            && !self.closed
            && self.revision > self.routed_revision
            && self.retired_revision.is_none_or(|cut| self.revision > cut)
            && !self.admitted.contains(&self.revision)
    }

    pub(in crate::oracle) fn retire_requests(&mut self) {
        self.retired_revision = Some(self.revision);
        self.history_len = self.fragments.len();
    }

    pub(super) fn realtime_changed(&mut self, item: Option<&str>) {
        let item = item.filter(|s| !s.is_empty());
        // Remember even an item confirmed while held. A replay after
        // rollback must neither reopen it nor retire the newer item.
        if item.is_some_and(|id| !self.seen_items.insert(id.to_owned())) {
            return;
        }
        self.retire_input();
        self.discard_pending_readouts();
        if !self.held
            && let Some(item) = item
        {
            self.realtime_input = Some(Utterance {
                item: item.to_owned(),
                words: None,
                request: None,
            });
        }
    }

    pub(super) fn realtime_words(&mut self, event: &Value, wire: &mut dyn Wire, now: Now) {
        if self.closing && self.voice_protocol == VoiceProtocol::OpenAIRealtime {
            // The user hung up while they were speaking. Their last words are kept with the
            // rest of the talk; no request can come of them any more.
            if !self.held && !self.closed && event["source_item"].is_string() {
                let mut words = event.clone();
                if let Some(fields) = words.as_object_mut() {
                    fields.remove("source_item");
                }
                self.transcribed(true, &words, wire, now);
            }
            return;
        }
        let Some(current) = &self.realtime_input else {
            return;
        };
        if self.held || current.words.is_some() || event["source_item"] != current.item {
            return;
        }
        let previous = self.revision;
        let mut words = event.clone();
        if let Some(fields) = words.as_object_mut() {
            fields.remove("source_item");
        }
        self.transcribed(true, &words, wire, now);
        if self.revision > previous
            && let Some(input) = &mut self.realtime_input
        {
            input.words = Some(self.revision);
        }
    }

    pub(super) fn requested(&mut self, event: &Value, wire: &mut dyn Wire) {
        let Some(id) = event["delegation"]["id"].as_str().filter(|s| !s.is_empty()) else {
            return;
        };
        // Another function can join while a later lookup in the plan runs.
        let readout_owner = match self.next_readout() {
            Some(ReadoutWrite::Function(owner)) if self.route_current(owner) => self
                .seen_at
                .get(owner)
                .and_then(|pending| pending.as_ref()?.readout_owner.clone()),
            _ => None,
        };
        if self.thinks_behind() {
            // The agent heard the user itself: nothing is routed for the voice.
            self.mind_is_asked(id);
            self.acknowledge(id, wire);
            return;
        }
        let Entry::Vacant(entry) = self.seen_at.entry(id.to_owned()) else {
            return;
        };
        let tail = self.fragments.last().filter(|r| r.of_user());
        entry.insert(Some(RequestPoint {
            revision: self.revision,
            through: self.evicted_fragments + self.fragments.len(),
            bytes: tail.map_or(0, |r| r.text.len()),
            end_ms: tail.map_or(0, |r| r.end_ms),
            unbound: event["delegation"]["request"] == "",
            readout_owner,
        }));
        self.routing += 1;
        if self.item_bound_realtime() && !self.bind_realtime_request(id, event) {
            self.finish_request(id, wire);
            return;
        }
        self.acknowledge(id, wire);
        // Gemini still needs an ordered finish hook for a retired function.
        // The queue alone never authorizes a routing.
        self.wanted.push(id.to_owned());
    }

    /// The provider can keep speaking while the Host prepares its
    /// result. Acknowledge the delegation before waiting for work.
    fn acknowledge(&mut self, id: &str, wire: &mut dyn Wire) {
        if self.live_webrtc() || (self.live_1_2 && self.narration == "off") {
            wire.voice(serde_json::json!({
                "type":"session.thinking.append", "content":"",
                "delegation_id":id, "event_id":self.ids.next(),
            }));
        }
    }

    pub(in crate::oracle) fn pending_revision(&self, id: &str) -> Option<i64> {
        self.seen_at.get(id)?.as_ref().map(|at| at.revision)
    }

    /// Capture the other eligible functions before the first part is
    /// queued. Routing can consume the entire span before the write.
    pub(super) fn bind_gemini_readout(&mut self, write: &ReadoutWrite) {
        if self.voice_protocol == VoiceProtocol::Gemini
            && self.strategy == Strategy::Operator
            && self.readouts.is_empty()
            && let ReadoutWrite::Function(owner) = write
            && self.route_current(owner)
        {
            let shared = Arc::<str>::from(owner.as_str());
            for id in std::iter::once(owner).chain(&self.wanted) {
                if self.route_current(id)
                    && let Some(Some(point)) = self.seen_at.get_mut(id)
                {
                    point.readout_owner = Some(Arc::clone(&shared));
                }
            }
        }
    }

    pub(in crate::oracle) fn gemini_readout_owner(&self, id: &str) -> Option<&str> {
        self.seen_at.get(id)?.as_ref()?.readout_owner.as_deref()
    }

    /// A cancellation retires the request and its words. Keep the pending
    /// identity until the normal finish hook, including across a tool receipt.
    pub fn withdraw_gemini_request(&mut self, id: &str, now: Now) {
        if self.voice_protocol != VoiceProtocol::Gemini {
            return;
        }
        if let Some(Some(point)) = self.seen_at.get(id)
            && point.revision > self.routed_revision
        {
            // A routing may already have admitted the longer sentence.
            // Its action positions cannot be reused for just the suffix.
            // Later words after admission start a new fragment and retire
            // that admission before a cancellation can reach here.
            let through = if self.admitted.contains(&self.revision) {
                self.revision
            } else {
                point.revision
            };
            // Withdrawal can precede the first acknowledgement, or come
            // from a mixed batch with no transcript or output at all. Keep
            // that uncertainty through the finish hook and further cuts.
            let separate = through < self.revision && self.direct_onset == Some(through);
            self.withdrawn = if self.strategy == Strategy::DirectContact
                && (self.withdrawn_direct_prefix()
                    || point.unbound
                    || (self.last_input != NEVER && !separate))
            {
                Some(Withdrawal::Prefix)
            } else if through < self.revision {
                Some(Withdrawal::Split(point.clone()))
            } else {
                None
            };
            self.routed_revision = through;
            self.checkpoint(now);
        }
    }

    pub(in crate::oracle) fn withdrawn_direct_prefix(&self) -> bool {
        matches!(self.withdrawn, Some(Withdrawal::Prefix))
    }

    /// Fresh sound can start a new request after quiet. An outstanding
    /// suffix already in the transcript must still be clarified first.
    pub(super) fn direct_microphone_onset(&mut self, now: Now) {
        let last = self.last_input.max(self.last_transcript);
        if self.voice_protocol == VoiceProtocol::Gemini
            && self.strategy == Strategy::DirectContact
            && now.ms.saturating_sub(last) > ROUTE_QUIET_MS
        {
            // Before cancellation, a second burst cannot account for an
            // earlier one whose transcript may still be outstanding.
            self.direct_onset = (self.last_input <= self.last_transcript).then_some(self.revision);
            if self.revision == self.routed_revision {
                self.withdrawn = None;
            }
        }
    }

    /// Preserve the original history. Split a merged fragment in just the
    /// router's copy if it contains both withdrawn and subsequent words.
    pub(in crate::oracle) fn copy_for_routing(&self, talk: &mut Vec<Fragment>) {
        talk.clone_from(&self.fragments);
        let Some(Withdrawal::Split(cut)) = &self.withdrawn else {
            return;
        };
        if cut.revision != self.routed_revision {
            return;
        }
        let Some(index) = cut.through.checked_sub(self.evicted_fragments + 1) else {
            return;
        };
        if let Some(suffix) = talk.get_mut(index)
            && suffix.of_user()
            && suffix
                .revision
                .is_some_and(|revision| revision > cut.revision)
            && cut.bytes > 0
            && cut.bytes < suffix.text.len()
        {
            let mut prefix = suffix.clone();
            suffix.text = prefix.text.split_off(cut.bytes);
            prefix.revision = Some(cut.revision);
            prefix.end_ms = cut.end_ms;
            talk.insert(index, prefix);
        }
    }

    pub(in crate::oracle) fn finish_request(&mut self, id: &str, wire: &mut dyn Wire) {
        if self.seen_at.get_mut(id).and_then(Option::take).is_some() {
            self.routing -= 1;
            if self.voice_protocol.adapted() {
                wire.hook(Hook::DelegationFinished(id.to_owned()));
            }
        }
    }

    fn bind_realtime_request(&mut self, id: &str, event: &Value) -> bool {
        let Some(current) = &mut self.realtime_input else {
            return false;
        };
        if self.held
            || current.request.is_some()
            || current.words != Some(self.revision)
            || event["source_item"] != current.item
        {
            return false;
        }
        current.request = Some(id.to_owned());
        true
    }

    /// A Gemini function needs unconsumed speech when it arrives. More
    /// fragments can follow, but a new turn cannot revive an old function.
    pub fn route_current(&self, id: &str) -> bool {
        if self.held || self.closing || self.closed {
            return false;
        }
        let Some(seen) = self.pending_revision(id) else {
            return false;
        };
        if self.retired_revision.is_some_and(|cut| seen <= cut) {
            return false;
        }
        match self.voice_protocol {
            VoiceProtocol::Gemini => seen > self.routed_revision,
            VoiceProtocol::OpenAIRealtime | VoiceProtocol::Muse => {
                self.realtime_input.as_ref().is_some_and(|input| {
                    input.request.as_deref() == Some(id) && input.words == Some(self.revision)
                })
            }
            _ => true,
        }
    }
}
