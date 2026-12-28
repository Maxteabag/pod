//! The end of a session whose speaker was heard. The provider commits an utterance only once
//! it has ended, and says its words later still, so a hangup can come before either. The
//! buffer is committed as for a Done, and the session stays open until the words of every
//! committed item have come. They are history: nothing is answered, asked or routed.
//!
//! The session has no clock. The Host ends the wait ([`Session::drained`]).

use super::*;

/// What a session that was closed still waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Draining {
    /// The words of something the provider heard.
    Words,
    /// Sound went out that the provider has not said it heard anybody in. An onset may still
    /// come, soon after the sound, or never.
    Onset,
}

#[derive(Default)]
pub(super) struct Drain {
    /// Onsets whose commit has not come, the oldest first.
    onsets: Vec<String>,
    /// Committed items whose words have not come.
    due: Vec<String>,
    may_start: bool,
}

impl Drain {
    fn waits_for(&self) -> Option<Draining> {
        if !self.onsets.is_empty() || !self.due.is_empty() {
            Some(Draining::Words)
        } else {
            self.may_start.then_some(Draining::Onset)
        }
    }
}

impl Session {
    pub fn draining(&self) -> Option<Draining> {
        match &self.phase {
            Phase::Draining(drain) => drain.waits_for(),
            _ => None,
        }
    }

    /// The Host waits no longer, or the provider is gone.
    pub fn drained(&mut self) -> Vec<Effect> {
        let mut effects = Vec::new();
        if matches!(self.phase, Phase::Draining(_)) {
            self.close("client_closed", &mut effects);
        }
        effects
    }

    /// The speaker hung up.
    pub(super) fn hang_up(&mut self, effects: &mut Vec<Effect>) {
        if matches!(self.phase, Phase::Draining(_)) {
            return;
        }
        let mut drain = Drain::default();
        if self.ready() {
            match &self.speech {
                Speech::Listening(item) => {
                    let item = item.clone();
                    if self.commit_rest(effects) {
                        drain.onsets.push(item);
                    }
                }
                Speech::Committed(turn) => {
                    if matches!(
                        turn.words,
                        Words::Pending | Words::HistoryOnly | Words::ToolWaiting { .. }
                    ) {
                        drain.due.push(turn.item.clone());
                    }
                    self.input.finish();
                }
                Speech::Quiet | Speech::Unclear => {
                    self.input.finish();
                }
            }
            drain.may_start = self.input.ended() && self.input.accepts_start();
        }
        self.speech = Speech::Quiet;
        self.phase = Phase::Draining(drain);
        self.settle(effects);
    }

    /// Commits what is left of an onset. Whether a commit is to come.
    fn commit_rest(&mut self, effects: &mut Vec<Effect>) -> bool {
        if let input::End::Commit(id) = self.input.finish() {
            effects.push(Send(
                json!({"type":"input_audio_buffer.commit","event_id":id}),
            ));
        }
        self.input.awaiting_commit()
    }

    fn settle(&mut self, effects: &mut Vec<Effect>) {
        if matches!(&self.phase, Phase::Draining(drain) if drain.waits_for().is_none()) {
            self.close("client_closed", effects);
        }
    }

    pub(super) fn drain(&mut self, event: &Value, ms: i64, effects: &mut Vec<Effect>) {
        let item = nonempty(&event["item_id"]);
        let kind = event["type"].as_str().unwrap_or_default();
        // The phase holds the drain, and the input beside it answers for the buffer.
        let Phase::Draining(mut drain) = mem::replace(&mut self.phase, Phase::Closed) else {
            return;
        };
        match (kind, item) {
            ("error", _) => {
                let error = &event["error"];
                if self.input.redundant(error) || error["code"] == "response_cancel_not_active" {
                } else if error["code"] == "input_audio_buffer_commit_empty" {
                    // Nothing was left to commit. Items committed before still have words.
                    drain.onsets.clear();
                } else {
                    // The session failed, and there is nobody left to tell.
                    drain = Drain::default();
                }
            }
            ("input_audio_buffer.speech_started", Some(item))
                if drain.may_start && self.seen_items.insert(item.to_owned()) =>
            {
                drain.may_start = false;
                self.input.started(event, &Speech::Quiet);
                if self.commit_rest(effects) {
                    drain.onsets.push(item.to_owned());
                }
            }
            ("input_audio_buffer.committed", Some(item)) if !self.input.retired_commit(item) => {
                let onset = drain.onsets.iter().position(|onset| onset == item);
                if onset.is_some() || self.seen_items.insert(item.to_owned()) {
                    // A commit can give the item another ID than its onset had.
                    if !drain.onsets.is_empty() {
                        drain.onsets.remove(onset.unwrap_or(0));
                    }
                    self.input.committed(onset.is_some());
                    drain.due.push(item.to_owned());
                }
            }
            (
                "conversation.item.input_audio_transcription.completed"
                | "conversation.item.input_audio_transcription.failed",
                Some(item),
            ) => {
                if let Some(at) = drain.due.iter().position(|due| due == item) {
                    drain.due.remove(at);
                    if kind.ends_with(".completed")
                        && let Some(text) = nonempty(&event["transcript"])
                        && let Event(mut words) = transcript("input", event, text, ms)
                    {
                        words["source_item"] = json!(item);
                        effects.push(Event(words));
                    }
                }
            }
            _ => {}
        }
        self.phase = Phase::Draining(drain);
        self.settle(effects);
    }
}
