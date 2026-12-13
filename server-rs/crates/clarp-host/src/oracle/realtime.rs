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
}

fn convert_effects(effects: Vec<ElevenEffect>) -> Vec<Effect> {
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
            Provider::ElevenLabs(_) => true,
            Provider::OpenAI(session) => session.ready_for_readouts() && !self.expired(),
        }
    }

    pub(super) fn expired(&self) -> bool {
        self.expired_at(Instant::now())
    }

    fn expired_at(&self, now: Instant) -> bool {
        self.deadline().is_some_and(|at| now >= at)
    }

    /// Bound the driver's next wait or transfer by the oldest obligation.
    /// New traffic cannot renew the budget for an earlier transition.
    pub(super) fn deadline(&self) -> Option<Instant> {
        let Provider::OpenAI(session) = &self.provider else {
            return None;
        };
        let since = if session.handshaking() {
            Some(self.opened)
        } else {
            self.awaiting_since()
                .into_iter()
                .chain(self.last_output_progress)
                .min()
        };
        since.map(|at| at + PROVIDER_WAIT)
    }

    fn awaiting_since(&self) -> Option<Instant> {
        self.waits.values().map(|deadline| deadline.since).min()
    }

    /// Keep each original start time until that exact wait settles. A new
    /// request in the same batch as the previous answer gets its full budget.
    fn observe_wait(&mut self, now: Instant, effects: &[ElevenEffect]) {
        let Provider::OpenAI(session) = &self.provider else {
            return;
        };
        // Only a delta the adapter accepted for this response is progress.
        // PCM uploads, duplicate events and unrelated completions do not
        // renew the budget. A cancellation has its own fixed deadline.
        if !session.streaming() {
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
        self.update(Instant::now(), |provider| match provider {
            Provider::ElevenLabs(session) => session.send(event),
            Provider::OpenAI(session) => session.send(event),
        })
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
            {
                value["source_item"] = serde_json::json!(item);
            }
        }
        effects
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clarp_kernel::oracle::{
        conversation::{Begin, Conversation, Ids, Now, ReadoutWrite, Strategy, Thread, Wire},
        delegations::Delegation,
    };
    use serde_json::json;

    fn awaiting_confirmation(direct: bool) -> (Session, Value) {
        let mut session = Session::openai(direct, None);
        assert!(!session.ready_for_readouts());
        assert_eq!(
            session.deadline(),
            Some(session.opened + Duration::from_secs(20))
        );
        assert!(session.expired_at(session.opened + PROVIDER_WAIT));
        session.send(&json!({"type":"session.start","session":{}}));
        let setup = session.receive(&json!({
            "type":"session.created","session":{"type":"realtime","model":realtime::MODEL}
        }));
        let [Effect::Send(update)] = &setup[..] else {
            panic!("expected the Realtime setup");
        };
        assert!(!session.ready_for_readouts());
        let mut effective = update["session"].clone();
        effective["model"] = json!(realtime::MODEL);
        (
            session,
            json!({"type":"session.updated","session":effective}),
        )
    }

    fn ready(direct: bool) -> Session {
        let (mut session, ack) = awaiting_confirmation(direct);
        let accepted = session.receive(&ack);
        assert!(
            matches!(&accepted[..], [Effect::Event(event)] if event["type"] == "session.started")
        );
        assert!(session.ready_for_readouts());
        assert_eq!(session.deadline(), None);
        session
    }

    #[test]
    fn a_missing_clear_expires_while_quiet_and_successfully_closed_calls_do_not() {
        let mut session = ready(false);
        let future = session.opened + Duration::from_secs(3_600);
        assert!(!session.expired_at(future));
        session.send(&json!({"type":"oracle_v2.suspend_input"}));
        let Some(since) = session.awaiting_since() else {
            panic!("missing deadline for an outstanding clear");
        };
        session.send(&json!({"type":"session.input_audio.append","audio":"AQI="}));
        session.receive(&json!({"type":"rate_limits.updated"}));
        assert_eq!(session.awaiting_since(), Some(since));
        assert!(!session.expired_at(since + PROVIDER_WAIT - Duration::from_millis(1)));
        assert!(session.expired_at(since + PROVIDER_WAIT));
        assert!(
            session
                .receive(&json!({
                    "type":"input_audio_buffer.cleared","event_id":"cleared-1"
                }))
                .is_empty()
        );
        assert!(!session.expired_at(future));
        session.send(&json!({"type":"oracle_v2.suspend_input"}));
        assert!(session.expired_at(future));
        session.send(&json!({"type":"session.close"}));
        assert!(!session.expired_at(future));
    }

    #[test]
    fn readouts_wait_for_openai_confirmation_only() {
        let eleven = Session::eleven("model", "voice", false);
        assert!(eleven.ready_for_readouts());
        assert_eq!(eleven.deadline(), None);
        assert!(!eleven.expired_at(eleven.opened + PROVIDER_WAIT));
        let mut rejected = Session::openai(false, None);
        rejected.send(&json!({"type":"session.start","session":{}}));
        rejected.receive(&json!({"type":"session.created","session":{"model":"other"}}));
        assert!(!rejected.ready_for_readouts());
        let mut open = ready(true);
        open.send(&json!({"type":"session.close"}));
        assert!(!open.ready_for_readouts());
    }

    fn onset(item: &str) -> Value {
        json!({"type":"input_audio_buffer.speech_started","item_id":item})
    }

    fn commit(item: &str) -> Value {
        json!({"type":"input_audio_buffer.committed","item_id":item})
    }

    fn heard(item: &str, text: &str) -> Value {
        json!({"type":"conversation.item.input_audio_transcription.completed",
                "item_id":item,"transcript":text})
    }

    fn created(id: &str) -> Value {
        json!({"type":"response.created","response":{"id":id,"status":"in_progress"}})
    }

    #[test]
    fn the_first_onset_emits_a_cut_and_blocks_readouts_without_a_committed_item() {
        let cut = json!({"type":"oracle_v2.realtime_input","item_id":null});
        for direct in [false, true] {
            let mut s = ready(direct);
            s.send(&json!({"type":"session.input_audio.append","audio":"6APo".repeat(1600)}));
            let cue = s.opened + Duration::from_millis(4_501);
            assert!(s.ready_for_readouts());
            let start = onset("first");
            assert!(matches!(&s.receive_at(&start, cue)[..], [Effect::Event(e)] if e == &cut));
            assert!(!s.ready_for_readouts());
            assert_eq!(s.deadline(), None);
            assert!(s.receive_at(&start, cue).is_empty());
            assert!(s.receive_at(&heard("first", "Premature."), cue).is_empty());
            let stop = json!({"type":"input_audio_buffer.speech_stopped","item_id":"first",
                "audio_end_ms":100});
            assert!(s.receive_at(&stop, cue).is_empty());
            assert!(!s.ready_for_readouts());
            assert_eq!(s.deadline(), Some(cue + PROVIDER_WAIT));
            let bound = s.receive_at(&commit("first"), cue);
            assert!(matches!(&bound[..], [Effect::Event(e), ..]
                if e["type"] == "oracle_v2.realtime_input" && e["item_id"] == "first"));
            // Only an operator commit immediately requests an answer.
            assert_eq!(s.ready_for_readouts(), direct);
            assert!(s.receive_at(&start, cue).is_empty());
            assert_eq!(s.ready_for_readouts(), direct);
        }
    }

    #[derive(Default)]
    struct ReadoutQueue {
        voice: Vec<Value>,
        cues: usize,
    }

    impl Wire for ReadoutQueue {
        fn hook(&mut self, _: Hook) {
            panic!("no routing in this answer");
        }
        fn voice(&mut self, event: Value) {
            self.voice.push(event);
        }
        fn phone(&mut self, event: Value) {
            if event["type"] == "oracle_v2.cue" && event["name"] == "result" {
                self.cues += 1;
            }
        }
        fn readout(&mut self, event: Value) -> Option<ReadoutWrite> {
            let Some(id) = event["event_id"].as_str() else {
                panic!("missing append id");
            };
            let write = ReadoutWrite::Append(id.to_owned());
            self.voice.push(event);
            Some(write)
        }
    }

    fn resumed_operator() -> (Conversation, [Delegation; 1]) {
        let mut call = Conversation::begin(
            Begin {
                provider_session: "socket",
                principal: "phone",
                strategy: Strategy::Operator,
                contact: "demo",
                direct_prefix: "direct",
                thread: Thread {
                    thread_id: "thread",
                    saved: &json!({"call_active_ms":0,"call_work":["unread"]}),
                    work: &["unread".into()],
                    contexts: &[],
                    told: &[],
                },
                ids: Ids::new("result-"),
            },
            0,
        );
        call.use_openai_realtime();
        let Ok(row) = serde_json::from_value(json!({
            "delegation_id":"unread","owner_principal":"phone","trace_id":"trace","client_msg_id":"msg",
            "agent_id":"agent","session":"demo","backend_session_id":"backend","request_text":"Check",
            "status":"completed","result_message_id":"reply","result_text":"The report is ready.",
            "error":"","created_at":1,"updated_at":2,"delivered_at":null
        })) else {
            panic!("invalid delegation fixture");
        };
        (call, [row])
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn commit_during_cue_waits_for_the_user_answer_before_readout() {
        let mut s = ready(false);
        let mut queue = ReadoutQueue::default();
        let (mut call, rows) = resumed_operator();
        let at = |ms| Now { ms, wall_ms: ms };
        let opened = s.opened;
        let instant = |ms| opened + Duration::from_millis(ms);
        let tick = |s: &Session, call: &mut Conversation, queue: &mut ReadoutQueue, ms| {
            if s.ready_for_readouts() {
                call.tick(queue, at(ms));
                assert!(call.ticked(&rows, None, queue, at(ms)).is_none());
            }
        };
        let pcm = json!({"type":"session.input_audio.append","audio":"6APo".repeat(1600)});
        call.phone(&pcm.to_string(), &mut queue, at(0));
        assert!(matches!(
            &s.send(&queue.voice.pop().unwrap())[..],
            [Effect::Audio(_)]
        ));
        tick(&s, &mut call, &mut queue, 4_600);
        let old = call.next_readout().unwrap().clone();
        let original = queue.voice.pop().unwrap();
        assert_eq!(queue.cues, 1);
        let start = s.receive_at(&onset("new"), instant(4_610));
        let [Effect::Event(cut)] = &start[..] else {
            panic!("missing first onset");
        };
        call.voice(cut, &mut queue, at(4_610));
        let committed = s.receive_at(&commit("new"), instant(4_620));
        let [Effect::Event(bound), Effect::Send(request)] = &committed[..] else {
            panic!("missing user answer");
        };
        assert_eq!(request["response"]["metadata"]["oracle_item_id"], "new");
        call.voice(bound, &mut queue, at(4_620));
        call.readout_written(&old, at(4_630));
        // No new loud PCM or words reset the kernel's silence clock.
        tick(&s, &mut call, &mut queue, 4_850);
        assert!(s.receive_at(&created("answer"), instant(4_900)).is_empty());
        tick(&s, &mut call, &mut queue, 5_100);
        assert!(call.next_readout().is_none());
        assert!(queue.voice.is_empty());
        assert_eq!(queue.cues, 1);
        assert_eq!(call.pending().collect::<Vec<_>>(), ["unread"]);

        // A terminal without a function is a safe boundary even if the
        // input transcript has yet to arrive.
        let end = json!({"type":"response.done","response":{
            "id":"answer","status":"completed","output":[]
        }});
        assert!(s.receive_at(&end, instant(5_200)).is_empty());
        assert_eq!(s.deadline(), None);
        tick(&s, &mut call, &mut queue, 5_350);
        let current = call.next_readout().unwrap().clone();
        assert_ne!(old, current);
        let retry = queue.voice.pop().unwrap();
        assert_eq!(retry["content"], original["content"]);
        assert_eq!(queue.cues, 2);
        let frames = s.send(&retry);
        let [Effect::Send(item), Effect::Send(speak)] = &frames[..] else {
            panic!("the readout needs both text and a request to speak it");
        };
        assert_eq!(item["type"], "conversation.item.create");
        let content = item["item"]["content"][0]["text"].as_str().unwrap();
        assert!(content.contains("The report is ready."));
        assert_eq!(speak["type"], "response.create");
        assert_eq!(speak["response"]["tool_choice"], "none");
        assert!(!s.ready_for_readouts());
        assert!(call.active_relay().is_none());
        call.readout_written(&current, at(5_351));
        let saved = call.to_keep().unwrap();
        assert_eq!(saved["results_sent"], json!(["unread"]));
        assert_eq!(saved["relay_cursors"], json!({"unread":1}));
    }

    #[test]
    fn only_new_accepted_onsets_cut_readouts_during_rollback_and_overlap() {
        let mut s = ready(true);
        s.send(&json!({"type":"oracle_v2.suspend_input"}));
        s.send(&json!({"type":"session.input_audio.append","audio":"6APo".repeat(1600)}));
        assert!(s.receive(&onset("fenced")).is_empty());
        s.receive(&json!({"type":"input_audio_buffer.cleared","event_id":"clear"}));
        assert!(s.receive(&onset("fenced")).is_empty());
        assert!(s.ready_for_readouts());
        for item in ["a", "b"] {
            assert!(matches!(&s.receive(&onset(item))[..], [Effect::Event(e)]
                if e["type"] == "oracle_v2.realtime_input" && e["item_id"].is_null()));
            assert!(s.receive(&onset(item)).is_empty());
            assert!(!s.ready_for_readouts());
        }
        s.hook(Hook::LocalInterrupt);
        assert!(!s.ready_for_readouts());
        s.send(&json!({"type":"oracle_v2.suspend_input"}));
        s.receive(&json!({"type":"input_audio_buffer.cleared","event_id":"next"}));
        assert!(s.ready_for_readouts());
    }

    #[test]
    fn done_before_onset_binds_only_the_confirmed_manual_id() {
        let mut s = ready(true);
        s.send(&json!({"type":"session.input_audio.append","audio":"6APo".repeat(1600)}));
        assert!(s.send(&json!({"type":"oracle_v2.input_ended"})).is_empty());
        assert!(
            matches!(&s.receive(&onset("vad"))[..], [Effect::Event(cut), Effect::Send(done)]
            if cut["type"] == "oracle_v2.realtime_input" && cut["item_id"].is_null()
                && done["type"] == "input_audio_buffer.commit")
        );
        assert!(!s.ready_for_readouts());
        assert!(
            matches!(&s.receive(&commit("assigned"))[..], [Effect::Event(e)]
            if e["type"] == "oracle_v2.realtime_input" && e["item_id"] == "assigned")
        );
        assert!(s.receive(&heard("vad", "Discard.")).is_empty());
        assert!(matches!(&s.receive(&heard("assigned", "Keep."))[..],
            [Effect::Event(words), Effect::Event(request)]
            if words["source_item"] == "assigned" && request["source_item"] == "assigned"
                && request["delegation"]["id"] == "realtime-assigned"));
    }

    #[test]
    fn elevenlabs_keeps_its_own_listening_and_transcript_rules() {
        let mut s = Session::eleven("model", "voice", true);
        s.send(&json!({"type":"session.start","session":{}}));
        s.receive(&json!({"type":"session.updated","session":{"model":"model"}}));
        assert!(s.receive(&onset("a")).is_empty());
        assert!(s.ready_for_readouts());
        assert_eq!(s.deadline(), None);
        assert!(s.receive(&commit("a")).is_empty());
        assert!(matches!(&s.receive(&heard("a", "Keep."))[..],
            [Effect::Event(words), Effect::Event(request)]
            if words.get("source_item").is_none() && request.get("source_item").is_none()
                && request["delegation"]["id"] == "eleven-a"));
    }

    // Move the existing waits back without sleeping or moving the socket clock.
    fn age(session: &mut Session, ms: u64) -> Instant {
        let since = session.opened - Duration::from_millis(ms);
        assert!(!session.waits.is_empty());
        for deadline in session.waits.values_mut() {
            deadline.since = since;
        }
        since
    }

    fn assert_timeout(s: &Session, effects: &[Effect], retire_input: bool) {
        let [before @ .., Effect::Event(error), Effect::Event(end)] = effects else {
            panic!("expected a terminal timeout, got {effects:?}")
        };
        if retire_input {
            assert!(matches!(before, [Effect::Event(cut)]
                if cut["type"] == "oracle_v2.realtime_input" && cut["item_id"].is_null()));
        } else {
            assert!(before.is_empty());
        }
        assert_eq!(error["type"], "error");
        assert_eq!(end["type"], "session.closed");
        assert_eq!(end["reason"], "provider_error");
        assert!(!s.ready_for_readouts());
        assert_eq!(s.deadline(), None);
    }

    #[test]
    fn a_late_setup_confirmation_cannot_open_the_microphone() {
        let (mut s, ack) = awaiting_confirmation(false);
        let effects = s.receive_at(&ack, s.opened + PROVIDER_WAIT);
        assert_timeout(&s, &effects, false);
        assert!(s.receive(&ack).is_empty());
    }

    #[test]
    fn only_progress_on_the_active_response_extends_the_readout_stall_deadline() {
        for late in [
            json!({"type":"response.done","response":{"id":"answer","status":"completed"}}),
            json!({"type":"response.output_audio.delta","response_id":"answer","delta":"6AM="}),
        ] {
            let mut s = ready(false);
            let start = s.opened + Duration::from_secs(1);
            s.receive_at(&commit("a"), start);
            s.receive_at(&created("answer"), start);
            assert!(!s.ready_for_readouts());
            assert_eq!(s.deadline(), Some(start + PROVIDER_WAIT));
            let audio = json!({"type":"response.output_audio.delta",
                "event_id":"pcm","response_id":"answer","delta":"6AM="});
            let words = json!({"type":"response.output_audio_transcript.delta",
                "event_id":"text","response_id":"answer","delta":"Hello."});
            // The answer can last longer than the control budget.
            let interval = PROVIDER_WAIT - Duration::from_millis(1);
            let first = start + interval;
            let second = first + interval;
            for (delta, last) in [(&audio, first), (&words, second)] {
                assert_eq!(s.receive_at(delta, last).len(), 1);
                assert_eq!(s.deadline(), Some(last + PROVIDER_WAIT));
                assert!(!s.ready_for_readouts());
            }
            let due = second + PROVIDER_WAIT;
            let input = s.receive_at(&heard("a", "Hello."), due - Duration::from_millis(1));
            assert!(
                matches!(&input[..], [Effect::Event(e)] if e["type"] == "session.input_transcript.delta")
            );
            assert_eq!(s.deadline(), Some(due));
            for stale in [
                audio,
                words,
                created("answer"),
                json!({"type":"rate_limits.updated"}),
                json!({"type":"response.output_audio.delta","response_id":"other","delta":"6AM="}),
                json!({"type":"response.done","response":{"id":"other","status":"completed"}}),
            ] {
                assert!(
                    s.receive_at(&stale, due - Duration::from_nanos(1))
                        .is_empty()
                );
                assert_eq!(s.deadline(), Some(due));
            }
            let effects = s.receive_at(&late, due);
            assert_timeout(&s, &effects, true);
        }
    }

    #[test]
    fn direct_transcription_expires_during_or_immediately_after_an_unrelated_readout() {
        for finished in [false, true] {
            let mut s = ready(true);
            s.receive(&commit("pending"));
            let due = age(&mut s, 10_000) + PROVIDER_WAIT;
            s.send(&json!({"type":"session.commentary.append","content":"Earlier result"}));
            assert_eq!(s.waits.len(), 2);
            assert_eq!(s.deadline(), Some(due));
            s.receive(&created("read"));
            s.receive(
                &json!({"type":"response.output_audio.delta","response_id":"read","delta":"6AM="}),
            );
            assert_eq!(s.deadline(), Some(due));
            if finished {
                s.receive(
                    &json!({"type":"response.done","response":{"id":"read","status":"completed"}}),
                );
            }
            assert_eq!(s.deadline(), Some(due));
            assert!(!s.expired_at(due - Duration::from_nanos(1)));
            assert!(s.expired_at(due));
            let late = heard("pending", "Never hand this on.");
            let effects = s.receive_at(&late, due + Duration::from_millis(50));
            assert_timeout(&s, &effects, true);
            assert!(s.receive(&late).is_empty());
        }
    }

    #[test]
    fn an_expired_wait_cannot_be_withdrawn_by_local_input_or_its_receipt() {
        for step in ["hook", "hold", "receipt"] {
            let mut s = ready(true);
            s.receive(&commit("a"));
            let hold = json!({"type":"oracle_v2.suspend_input"});
            if step == "receipt" {
                s.send(&hold);
            }
            age(&mut s, 20_050);
            assert!(!s.ready_for_readouts());
            let effects = match step {
                "hook" => s.hook(Hook::LocalInterrupt),
                "hold" => s.send(&hold),
                _ => s.receive(&json!({"type":"input_audio_buffer.cleared","event_id":"late"})),
            };
            assert_timeout(&s, &effects, step != "receipt");
        }
    }

    #[test]
    fn an_expired_commit_creation_or_cancellation_cannot_start_another_transition() {
        for wait in ["commit", "creation", "cancellation"] {
            let mut s = ready(false);
            s.send(&json!({"type":"session.input_audio.append","audio":"6APo".repeat(1600)}));
            s.receive(&json!({"type":"input_audio_buffer.speech_started","item_id":"a"}));
            s.send(&json!({"type":"oracle_v2.input_ended"}));
            let mut receipt = commit("a");
            if wait != "commit" {
                s.receive(&receipt);
                receipt = created("answer");
            }
            if wait == "cancellation" {
                s.receive(&receipt);
                s.receive(&heard("a", "Send it."));
                s.receive(&json!({"type":"input_audio_buffer.speech_started","item_id":"b"}));
                s.receive(&commit("b"));
                s.receive(&heard("b", "Save a draft instead."));
                receipt =
                    json!({"type":"response.done","response":{"id":"answer","status":"cancelled"}});
            }
            let Some(due) = s.deadline() else {
                panic!("missing {wait} deadline")
            };
            let effects = s.receive_at(&receipt, due);
            assert_timeout(&s, &effects, wait != "commit");
        }
    }

    #[test]
    fn a_correction_requested_at_cancellation_receipt_gets_a_new_deadline() {
        let mut s = ready(false);
        s.receive(&commit("a"));
        s.receive(&created("answer"));
        s.receive(&heard("a", "Send it."));
        s.receive(&json!({"type":"input_audio_buffer.speech_started","item_id":"b"}));
        let Some(cancelled) = s.awaiting_since() else {
            panic!("missing cancellation deadline")
        };
        s.receive(&commit("b"));
        s.receive(&heard("b", "Save a draft instead."));
        assert_eq!(s.awaiting_since(), Some(cancelled));
        let done = json!({"type":"response.done","response":{"id":"answer","status":"cancelled"}});
        let received = cancelled + Duration::from_millis(19_900);
        assert!(
            matches!(&s.receive_at(&done, received)[..], [Effect::Send(v)]
            if v["type"] == "response.create" && v["response"]["metadata"]["oracle_item_id"] == "b"
                && v["response"]["tool_choice"] == "auto")
        );
        let Some(requested) = s.awaiting_since() else {
            panic!("missing creation deadline")
        };
        assert_eq!(requested, received);
        assert!(!s.expired_at(cancelled + Duration::from_millis(20_100)));
        assert!(s.expired_at(requested + PROVIDER_WAIT));
        assert!(s.receive_at(&done, received).is_empty());
        assert_eq!(s.awaiting_since(), Some(requested));
        s.receive_at(&created("draft"), received + Duration::from_millis(200));
        assert!(!s.expired_at(requested + PROVIDER_WAIT));
    }

    #[test]
    fn a_pre_creation_interrupt_waits_for_the_original_creation_then_for_cancellation() {
        let mut s = ready(false);
        s.receive(&commit("a"));
        let original = age(&mut s, 10_000);
        s.hook(Hook::LocalInterrupt);
        assert_eq!(s.awaiting_since(), Some(original));
        let cancellation = original + Duration::from_millis(19_900);
        s.receive_at(&created("late"), cancellation);
        assert!(!s.expired_at(original + PROVIDER_WAIT));
        s.receive_at(
            &json!({"type":"error","error":{
                "code":"response_cancel_not_active","event_id":"cancel-late"
            }}),
            cancellation + Duration::from_secs(18),
        );
        assert_eq!(s.awaiting_since(), Some(cancellation));
        assert!(s.expired_at(cancellation + PROVIDER_WAIT));
    }

    #[test]
    fn each_clear_keeps_its_original_deadline_across_other_progress() {
        let mut s = ready(false);
        s.receive(&commit("a"));
        let hold = json!({"type":"oracle_v2.suspend_input"});
        s.send(&hold);
        assert_eq!(s.waits.len(), 2);
        let first = age(&mut s, 10_000);
        s.send(&hold);
        assert_eq!(s.waits.len(), 3);
        assert_eq!(s.deadline(), Some(first + PROVIDER_WAIT));
        let second = s.waits.values().map(|d| d.since).max();
        s.receive(&created("answer"));
        assert_eq!(s.waits.len(), 2);
        assert!(s.expired_at(first + PROVIDER_WAIT));
        let ack = json!({"type":"input_audio_buffer.cleared","event_id":"first"});
        s.receive(&ack);
        assert_eq!(s.awaiting_since(), second);
        assert_eq!(s.deadline(), second.map(|at| at + PROVIDER_WAIT));
        assert!(!s.expired_at(first + PROVIDER_WAIT));
        let aged = age(&mut s, 10_000);
        s.receive(&ack);
        s.receive(&json!({"type":"response.done","response":{"id":"answer","status":"completed"}}));
        assert_eq!(s.awaiting_since(), Some(aged));
        assert!(s.expired_at(aged + PROVIDER_WAIT));
        s.receive(&json!({"type":"input_audio_buffer.cleared","event_id":"second"}));
        assert_eq!(s.awaiting_since(), None);
    }

    #[test]
    fn manual_commit_transcript_and_repeat_have_separate_budgets() {
        let mut s = ready(true);
        s.send(&json!({"type":"session.input_audio.append","audio":"6APo".repeat(1600)}));
        s.receive(&json!({"type":"input_audio_buffer.speech_started","item_id":"a"}));
        s.send(&json!({"type":"oracle_v2.input_ended"}));
        let Some(commit_due) = s.deadline() else {
            panic!("missing manual commit deadline")
        };
        let committed = commit_due - Duration::from_millis(100);
        s.receive_at(&commit("manual"), committed);
        let words_due = committed + PROVIDER_WAIT;
        assert_eq!(s.deadline(), Some(words_due));
        s.receive_at(&commit("manual"), commit_due);
        assert_eq!(s.deadline(), Some(words_due));
        let failed = json!({"type":"conversation.item.input_audio_transcription.failed",
            "item_id":"manual","error":{"message":"private"}});
        let admitted = words_due - Duration::from_nanos(1);
        assert!(
            matches!(&s.receive_at(&failed, admitted)[..], [Effect::Send(prompt)]
            if prompt["response"]["tool_choice"] == "none"
            && prompt["response"]["metadata"]["oracle_item_id"] == "manual")
        );
        assert!(s.receive_at(&heard("manual", "late"), words_due).is_empty());
        assert_eq!(s.deadline(), Some(admitted + PROVIDER_WAIT));
    }

    fn press(s: &mut Session, item: &str, expected: &str) {
        s.send(&json!({"type":"session.input_audio.append","audio":"6APo".repeat(1600)}));
        s.receive(&onset(item));
        assert!(
            matches!(&s.send(&json!({"type":"oracle_v2.input_ended"}))[..],
            [Effect::Send(v)] if v["type"] == "input_audio_buffer.commit"
                && v["event_id"] == expected)
        );
    }

    #[test]
    fn a_retired_done_and_the_listening_gate_belong_only_to_their_socket() {
        let mut held = ready(true);
        let mut other = ready(true);
        press(&mut held, "a", "oracle-done-1");
        press(&mut other, "a", "oracle-done-1");
        held.send(&json!({"type":"oracle_v2.suspend_input"}));
        held.receive(&json!({"type":"input_audio_buffer.cleared","event_id":"clear"}));
        press(&mut held, "b", "oracle-done-2");
        let assigned = commit("assigned");
        let words = heard("assigned", "Keep it.");
        assert!(held.receive(&assigned).is_empty());
        assert!(matches!(&other.receive(&assigned)[..], [Effect::Event(e)]
            if e["type"] == "oracle_v2.realtime_input" && e["item_id"] == "assigned"));
        assert!(held.receive(&words).is_empty());
        assert!(!held.ready_for_readouts());
        assert!(other.ready_for_readouts());
        assert!(
            matches!(&other.receive(&words)[..], [_, Effect::Event(request)]
            if request["source_item"] == "assigned"
                && request["delegation"]["id"] == "realtime-assigned")
        );
    }

    #[test]
    fn reassigned_receipts_after_rollback_cannot_move_the_commit_deadline() {
        let mut s = ready(true);
        press(&mut s, "a", "oracle-done-1");
        s.send(&json!({"type":"oracle_v2.suspend_input"}));
        s.receive(&json!({"type":"input_audio_buffer.cleared","event_id":"clear"}));
        press(&mut s, "b", "oracle-done-2");
        let Some(due) = s.deadline() else {
            panic!("missing commit deadline")
        };
        for event in [
            commit("assigned-a"),
            commit("assigned-b"),
            heard("assigned-a", "Discard."),
            heard("assigned-b", "Keep."),
        ] {
            assert!(
                s.receive_at(&event, due - Duration::from_millis(1))
                    .is_empty()
            );
            assert_eq!(s.deadline(), Some(due));
        }
        let effects = s.receive_at(&commit("b"), due);
        assert_timeout(&s, &effects, false);
    }

    #[test]
    fn words_exactly_at_the_deadline_cannot_release_a_waiting_function() {
        let mut s = ready(false);
        s.receive(&commit("a"));
        let started = Instant::now();
        s.receive_at(&created("answer"), started);
        assert_eq!(s.awaiting_since(), None);
        assert_eq!(s.deadline(), Some(started + PROVIDER_WAIT));
        s.receive(&json!({"type":"response.done","response":{
            "id":"answer","status":"completed","output":[{"type":"function_call",
            "name":"delegate_to_agent","status":"completed","call_id":"route",
            "arguments":r#"{"request":"Send it."}"#}]
        }}));
        let Some(due) = s.deadline() else {
            panic!("missing transcript deadline")
        };
        let effects = s.receive_at(&heard("a", "Send it."), due);
        assert_timeout(&s, &effects, true);
    }

    #[test]
    fn a_question_needs_audio_the_conversation_would_forward() {
        let failed = json!({"type":"conversation.item.input_audio_transcription.failed",
            "item_id":"a","error":{"message":"private"}});
        for failure in [heard("a", ""), failed] {
            for status in ["completed", "incomplete"] {
                retry_after_silence(&failure, status);
            }
        }
    }

    fn retry_after_silence(failure: &Value, status: &str) {
        let mut s = ready(true);
        s.receive(&commit("a"));
        let prompt = s.receive(failure);
        let [Effect::Send(first)] = &prompt[..] else {
            panic!("expected a tool-free question")
        };
        assert!(!s.ready_for_readouts());
        s.receive(&created("question"));
        let frame = |id: &str, delta: &str| {
            json!({
                "type":"response.output_audio.delta","response_id":id,"delta":delta
            })
        };
        let terminal = |id: &str, status: &str| {
            json!({
                "type":"response.done","response":{"id":id,"status":status,"output":[]}
            })
        };
        let silence = clarp_kernel::python::b64encode(&[0; 1920]);
        for delta in [" ", "invalid base64", silence.as_str()] {
            assert!(s.receive(&frame("question", delta)).is_empty());
        }
        assert!(
            matches!(&s.receive(&terminal("question", status))[..], [Effect::Send(retry)]
            if retry == first && retry["response"]["tool_choice"] == "none")
        );
        assert!(s.deadline().is_some());
        assert!(!s.ready_for_readouts());
        s.receive(&created("retry"));
        let speech = clarp_kernel::python::b64encode(&[0xe8, 0x03].repeat(960));
        assert!(s.receive(&frame("question", &speech)).is_empty());
        assert!(
            matches!(&s.receive(&frame("retry", &speech))[..], [Effect::Event(e)]
            if e["type"] == "session.output_audio.delta" && e["delta"] == speech)
        );
        assert!(
            matches!(&s.receive(&terminal("retry", "completed"))[..], [Effect::Event(e)]
            if e["type"] == "oracle_v2.realtime_audio_complete")
        );
        assert!(s.ready_for_readouts());
        s.receive(&commit("fresh"));
        assert!(
            matches!(&s.receive(&heard("fresh", "Keep it."))[..], [_, Effect::Event(e)]
            if e["type"] == "session.delegation.created" && e["source_item"] == "fresh")
        );
    }

    #[test]
    fn cancelled_narration_keeps_the_direct_binding_but_suspension_revokes_it() {
        for suspend in [false, true] {
            let mut s = ready(true);
            assert!(
                matches!(&s.receive(&commit("pending"))[..], [Effect::Event(e)]
                if e["type"] == "oracle_v2.realtime_input" && e["item_id"] == "pending")
            );
            s.send(&json!({"type":"session.commentary.append","content":"Previous result"}));
            s.receive(&created("read"));
            s.receive(
                &json!({"type":"response.output_audio.delta","response_id":"read","delta":"6AM="}),
            );
            if suspend {
                assert!(
                    matches!(&s.send(&json!({"type":"oracle_v2.suspend_input"}))[..],
                    [Effect::Event(retire), Effect::Send(clear)]
                    if retire["type"] == "oracle_v2.realtime_input" && retire["item_id"].is_null()
                    && clear["type"] == "input_audio_buffer.clear")
                );
            }
            let done = s.receive(&json!({"type":"response.done","response":{
                "id":"read","status":"cancelled","output":[]
            }}));
            let words = s.receive(&heard("pending", "Keep it."));
            assert!(matches!(&done[..], [Effect::Event(cut)]
                if cut["type"] == "session.output_audio.interrupted"));
            if suspend {
                assert!(words.is_empty());
            } else {
                assert!(
                    matches!(&words[..], [Effect::Event(text), Effect::Event(delegate)]
                    if text["source_item"] == "pending" && delegate["source_item"] == "pending"
                    && delegate["delegation"]["request"] == "Keep it.")
                );
            }
        }
    }
}
