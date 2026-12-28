//! Shared Oracle relay operations for the two Realtime WebSocket protocols.
//! Each provider keeps its own handshake, transcription and response state.
use std::collections::HashMap;
use std::time::Duration;

use clarp_kernel::oracle::{
    VoiceEffect as Effect,
    conversation::{Hook, audible},
};
use clarp_oracle::{ElevenEffect, ElevenHook, ElevenSession, realtime};
use serde_json::Value;
use tokio::time::Instant;

const PROVIDER_WAIT: Duration = Duration::from_secs(20);
/// How long the words of a user who hung up are waited for. Their phone waits five seconds in
/// all for the word that its call is over.
const LAST_WORDS_WAIT: Duration = Duration::from_secs(3);
/// How long the provider is given to hear somebody in the last sound of a call.
const LAST_ONSET_WAIT: Duration = Duration::from_millis(600);
/// How long nothing audible may come from the phone before an onset that the provider never
/// took as words is let go: a noise, or a microphone that was turned off in the middle.
const ONSET_WAIT: Duration = Duration::from_secs(10);

// Allocate the selected protocol state once at setup. A smaller provider
// need not reserve space for the other provider's response history.
enum Provider {
    ElevenLabs(Box<ElevenSession>),
    OpenAI(Box<realtime::Session>),
}

struct Deadline {
    since: Instant,
    current: bool,
}

pub(super) struct Session {
    provider: Provider,
    opened: Instant,
    waits: HashMap<realtime::ProviderWait, Deadline>,
    // Readouts wait for a terminal. A lost terminal must not block them
    // indefinitely on an otherwise live socket.
    last_output_progress: Option<Instant>,
    // Last published input sequence and whether its item is still bound.
    input: (usize, bool),
    // When somebody was last heard on the phone, or the provider heard an onset.
    heard: Instant,
    // When the user hung up.
    hung_up: Option<Instant>,
}

pub(super) fn convert_effects(effects: Vec<ElevenEffect>) -> Vec<Effect> {
    effects
        .into_iter()
        .map(|effect| match effect {
            ElevenEffect::Send(value) => Effect::Send(value),
            ElevenEffect::Audio(value) => Effect::Audio(value),
            ElevenEffect::Event(value) => Effect::Event(value),
        })
        .collect()
}

impl Session {
    pub(super) fn eleven(model: &str, voice: &str, direct: bool) -> Self {
        Self {
            provider: Provider::ElevenLabs(Box::new(ElevenSession::new(
                model.into(),
                voice.into(),
                direct,
            ))),
            opened: Instant::now(),
            waits: HashMap::new(),
            last_output_progress: None,
            input: (0, false),
            heard: Instant::now(),
            hung_up: None,
        }
    }

    pub(super) fn openai(direct: bool, language: Option<&str>) -> Self {
        Self {
            provider: Provider::OpenAI(Box::new(
                realtime::Session::new(direct, language).with_question_audio(|audio| {
                    clarp_kernel::python::b64decode(audio).is_some_and(|pcm| audible(&pcm))
                }),
            )),
            opened: Instant::now(),
            waits: HashMap::new(),
            last_output_progress: None,
            input: (0, false),
            heard: Instant::now(),
            hung_up: None,
        }
    }

    pub(super) fn provider(&self) -> &'static str {
        match &self.provider {
            Provider::ElevenLabs(_) => "elevenlabs",
            Provider::OpenAI(_) => "openai",
        }
    }

    pub(super) fn model(&self) -> &str {
        match &self.provider {
            Provider::ElevenLabs(session) => &session.model,
            Provider::OpenAI(_) => realtime::MODEL,
        }
    }

    /// Recheck after draining input behind a cue. An onset and the whole
    /// answer can precede the first change of transcript revision.
    pub(super) fn ready_for_readouts(&self) -> bool {
        match &self.provider {
            Provider::ElevenLabs(session) => session.ready_for_readouts() && !self.expired(),
            Provider::OpenAI(session) => session.ready_for_readouts() && !self.expired(),
        }
    }

    pub(super) fn expired(&self) -> bool {
        self.expired_at(Instant::now())
    }

    fn expired_at(&self, now: Instant) -> bool {
        self.deadline().is_some_and(|at| now >= at)
    }

    /// The user hung up, and what they said last may still come: until when it is waited for.
    pub(super) fn drains_until(&self) -> Option<Instant> {
        let Provider::OpenAI(session) = &self.provider else {
            return None;
        };
        let wait = match session.draining()? {
            realtime::Draining::Words => LAST_WORDS_WAIT,
            realtime::Draining::Onset => LAST_ONSET_WAIT,
        };
        Some(self.hung_up? + wait)
    }

    /// It is waited for no longer: the session is over.
    pub(super) fn drained(&mut self) -> Vec<Effect> {
        self.update(Instant::now(), |provider| match provider {
            Provider::ElevenLabs(_) => Vec::new(),
            Provider::OpenAI(session) => session.drained(),
        })
    }

    /// Bound the driver's next wait or transfer by the oldest obligation.
    /// New traffic cannot renew the budget for an earlier transition.
    pub(super) fn deadline(&self) -> Option<Instant> {
        let handshaking = match &self.provider {
            Provider::OpenAI(session) => session.handshaking(),
            Provider::ElevenLabs(session) => session.handshaking(),
        };
        let since = if handshaking {
            Some(self.opened)
        } else {
            self.awaiting_since()
                .into_iter()
                .chain(self.last_output_progress)
                .min()
        };
        since.map(|at| at + PROVIDER_WAIT)
    }

    /// The Host was busy with its own work for this long and read nothing of what the
    /// provider said meanwhile: that time is not the provider's.
    pub(super) fn excuse(&mut self, away: Duration) {
        for wait in self.waits.values_mut() {
            wait.since += away;
        }
        if let Some(since) = &mut self.last_output_progress {
            *since += away;
        }
    }

    fn awaiting_since(&self) -> Option<Instant> {
        self.waits.values().map(|deadline| deadline.since).min()
    }

    /// Keep each original start time until that exact wait settles. A new
    /// request in the same batch as the previous answer gets its full budget.
    fn observe_wait(&mut self, now: Instant, effects: &[ElevenEffect]) {
        let waiting = match &self.provider {
            Provider::OpenAI(session) => session.streaming(),
            Provider::ElevenLabs(session) => session.awaiting_provider(),
        };
        // Only a delta the adapter accepted for this response is progress.
        // PCM uploads, duplicate events and unrelated completions do not
        // renew the budget. A cancellation has its own fixed deadline.
        if !waiting {
            self.last_output_progress = None;
        } else if self.last_output_progress.is_none()
            || effects.iter().any(|effect| {
                let ElevenEffect::Event(event) = effect else {
                    return false;
                };
                matches!(
                    event["type"].as_str(),
                    Some("session.output_audio.delta" | "session.output_transcript.delta")
                )
            })
        {
            self.last_output_progress = Some(now);
        }
        let Provider::OpenAI(session) = &self.provider else {
            return;
        };
        for wait in session.provider_waits() {
            self.waits
                .entry(wait)
                .or_insert(Deadline {
                    since: now,
                    current: false,
                })
                .current = true;
        }
        // At most one response, one input and the bounded outstanding clears.
        self.waits
            .retain(|_, deadline| std::mem::take(&mut deadline.current));
    }

    pub(super) fn send(&mut self, event: &Value) -> Vec<Effect> {
        let now = Instant::now();
        if self.listening()
            && event["type"] == "session.input_audio.append"
            && let Some(audio) = event["audio"].as_str()
            && clarp_kernel::python::b64decode(audio).is_some_and(|pcm| audible(&pcm))
        {
            self.heard = now;
        }
        if event["type"] == "session.close" {
            self.hung_up.get_or_insert(now);
        }
        self.update(now, |provider| match provider {
            Provider::ElevenLabs(session) => session.send(event),
            Provider::OpenAI(session) => session.send(event),
        })
    }

    /// Time passed: an onset that came to nothing holds back what is to be read out no longer.
    pub(super) fn passes(&mut self, now: Instant) -> Vec<Effect> {
        if now.saturating_duration_since(self.heard) < ONSET_WAIT {
            return Vec::new();
        }
        if !self.listening() {
            return Vec::new();
        }
        self.update(now, |provider| match provider {
            Provider::ElevenLabs(session) => session.abandon_input(),
            Provider::OpenAI(session) => session.abandon_input(),
        })
    }

    /// Whether the provider heard somebody begin, and nothing came of it yet.
    fn listening(&self) -> bool {
        match &self.provider {
            Provider::ElevenLabs(session) => session.listening(),
            Provider::OpenAI(session) => session.listening(),
        }
    }

    pub(super) fn hook(&mut self, hook: Hook) -> Vec<Effect> {
        let converted = match hook {
            Hook::LocalInterrupt => ElevenHook::LocalInterrupt,
            Hook::DelegationRouting(id) => ElevenHook::DelegationRouting(id),
            Hook::DelegationFinished(id) => ElevenHook::DelegationFinished(id),
        };
        self.update(Instant::now(), |provider| match provider {
            Provider::ElevenLabs(session) => session.hook(converted),
            Provider::OpenAI(session) => session.hook(converted),
        })
    }

    pub(super) fn receive(&mut self, event: &Value) -> Vec<Effect> {
        self.receive_at(event, Instant::now())
    }

    fn receive_at(&mut self, event: &Value, now: Instant) -> Vec<Effect> {
        let elapsed_ms = i64::try_from(now.saturating_duration_since(self.opened).as_millis())
            .unwrap_or(i64::MAX);
        if event["type"] == "input_audio_buffer.speech_started" {
            self.heard = now;
        }
        self.update(now, |provider| match provider {
            Provider::ElevenLabs(session) => session.receive(event, elapsed_ms),
            Provider::OpenAI(session) => session.receive(event, elapsed_ms),
        })
    }

    fn update(
        &mut self,
        now: Instant,
        apply: impl FnOnce(&mut Provider) -> Vec<ElevenEffect>,
    ) -> Vec<Effect> {
        // A socket frame or a local cut can win the select against its
        // timer. Check before either can remove or replace the old wait.
        let effects = if self.expired_at(now)
            && let Provider::OpenAI(session) = &mut self.provider
        {
            session.timed_out()
        } else {
            apply(&mut self.provider)
        };
        self.observe_wait(now, &effects);
        let mut effects = convert_effects(effects);
        let Provider::OpenAI(session) = &self.provider else {
            return effects;
        };
        let item = session.input_item();
        // The first onset cuts a queued read even when both item IDs are
        // null. Local suspension can revoke a binding without another onset.
        // Publish either cut before any new words or delegation.
        let input = (session.input_sequence(), item.is_some());
        if self.input != input {
            self.input = input;
            effects.insert(
                0,
                Effect::Event(serde_json::json!({
                    "type":"oracle_v2.realtime_input", "item_id":item
                })),
            );
        }
        for effect in &mut effects {
            if let Effect::Event(value) = effect
                && matches!(
                    value["type"].as_str(),
                    Some("session.input_transcript.delta" | "session.delegation.created")
                )
                // The last words of a call name the item they are of.
                && value.get("source_item").is_none()
            {
                value["source_item"] = serde_json::json!(item);
            }
        }
        effects
    }
}

#[cfg(test)]
mod tests;
