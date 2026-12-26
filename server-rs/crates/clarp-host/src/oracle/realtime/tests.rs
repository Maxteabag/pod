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
    assert!(matches!(&accepted[..], [Effect::Event(event)] if event["type"] == "session.started"));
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
fn readouts_wait_for_provider_confirmation() {
    let eleven = Session::eleven("model", "voice", false);
    assert!(!eleven.ready_for_readouts());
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
    assert!(!s.ready_for_readouts());
    assert_eq!(s.deadline(), None);
    assert!(s.receive(&commit("a")).is_empty());
    assert!(matches!(&s.receive(&heard("a", "Keep."))[..],
        [Effect::Event(words), Effect::Event(request)]
        if words.get("source_item").is_none() && request.get("source_item").is_none()
            && request["delegation"]["id"] == "eleven-a"));
}

#[test]
fn an_onset_elevenlabs_never_takes_as_words_lets_the_readouts_go_on() {
    let mut s = Session::eleven("model", "voice", true);
    s.send(&json!({"type":"session.start","session":{}}));
    assert_eq!(s.deadline(), Some(s.opened + PROVIDER_WAIT), "the setup");
    s.receive(&json!({"type":"session.updated","session":{"model":"model"}}));
    let began = Instant::now();
    s.receive_at(&onset("a"), began);
    let answer = json!({"type":"session.commentary.append","content":"It is done."});
    assert_eq!(
        s.send(&answer).len(),
        1,
        "the voice is not asked to speak yet"
    );
    assert!(
        s.passes(began + ONSET_WAIT - Duration::from_millis(1))
            .is_empty()
    );
    assert!(!s.ready_for_readouts());
    assert!(
        matches!(&s.passes(began + ONSET_WAIT)[..], [Effect::Send(e)]
        if e["type"] == "response.create")
    );
    // Words that come after all are still the user's.
    s.receive(&commit("a"));
    assert!(matches!(&s.receive(&heard("a", "Keep."))[..],
        [Effect::Event(_), Effect::Event(request)]
        if request["delegation"]["id"] == "eleven-a"));
}

#[test]
fn an_onset_openai_never_ends_lets_the_readouts_go_on_and_its_words_still_count() {
    let mut s = ready(true);
    s.send(&json!({"type":"session.input_audio.append","audio":"6APo".repeat(1600)}));
    let began = Instant::now();
    s.receive_at(&onset("a"), began);
    s.send(&json!({"type":"session.commentary.append","content":"It is done."}));
    assert!(!s.ready_for_readouts());
    assert!(
        s.passes(began + ONSET_WAIT - Duration::from_millis(1))
            .is_empty()
    );
    let spoken = s.passes(began + ONSET_WAIT);
    assert!(matches!(&spoken[..], [Effect::Send(e)] if e["type"] == "response.create"));
    s.receive(&created("readout"));
    s.receive(&json!({"type":"response.done","response":{"id":"readout","status":"completed"}}));
    assert!(s.ready_for_readouts());
    // The user ends the input after all: its commit is waited for as any is.
    s.send(&json!({"type":"oracle_v2.input_ended"}));
    assert!(!s.ready_for_readouts());
    assert!(s.deadline().is_some());
    assert!(s.passes(began + ONSET_WAIT * 2).is_empty());
    s.receive(&commit("a"));
    assert!(matches!(&s.receive(&heard("a", "Keep."))[..],
        [Effect::Event(words), Effect::Event(request)]
        if words["delta"] == "Keep." && request["delegation"]["id"] == "realtime-a"));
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

mod deadlines;

#[test]
fn eleven_missing_cancellation_terminal_cannot_block_future_turns_forever() {
    let mut s = Session::eleven("model", "voice", false);
    s.send(&json!({"type":"session.start","session":{}}));
    s.receive(&json!({"type":"session.updated","session":{"model":"model"}}));
    s.receive(&commit("a"));
    s.receive(&heard("a", "Question"));
    s.receive(&json!({"type":"response.created","response":{"id":"auto"}}));
    let Some(deadline) = s.deadline() else {
        panic!("missing ElevenLabs cancellation deadline");
    };
    s.receive(&json!({"type":"response.output_audio.delta","response_id":"auto","delta":"late"}));
    assert!(s.expired_at(deadline));
    s.receive(&json!({"type":"response.done","response":{"id":"auto","status":"cancelled"}}));
    assert_eq!(s.deadline(), None);
    assert!(s.ready_for_readouts());
}

#[test]
fn the_time_the_host_was_away_is_not_the_providers() {
    let mut s = Session::eleven("eleven_realtime_v1_max", "brian", true);
    s.send(&json!({"type":"session.start","session":{}}));
    s.receive(&json!({"type":"session.updated","session":{"model":"eleven_realtime_v1_max"}}));
    assert!(s.ready_for_readouts());
    let at = s.opened + Duration::from_secs(5);
    s.receive_at(
        &json!({"type":"input_audio_buffer.committed","item_id":"words"}),
        at,
    );
    assert_eq!(s.deadline(), Some(at + PROVIDER_WAIT));
    // The Host stood still for longer than the provider is given to answer.
    let away = Duration::from_millis(30_766);
    s.excuse(away);
    assert!(!s.expired_at(at + away));
    assert_eq!(s.deadline(), Some(at + away + PROVIDER_WAIT));
}
