//! What was being said when the speaker hung up.

use super::*;

fn close() -> Value {
    json!({"type":"session.close"})
}
fn packet() -> Value {
    json!({"type":"session.input_audio.append","audio":"6APo".repeat(1600)})
}
fn committed_by_us() -> Effect {
    Effect::Send(json!({"type":"input_audio_buffer.commit","event_id":"oracle-done-1"}))
}
fn over() -> Effect {
    Effect::Event(json!({"type":"session.closed","reason":"client_closed"}))
}

/// The words of an item, and nothing else, then maybe the end.
fn only_words(effects: &[Effect], item: &str, words: &str, ends: bool) {
    let [Effect::Event(said), rest @ ..] = effects else {
        panic!("{effects:?}");
    };
    assert_eq!(said["type"], "session.input_transcript.delta");
    assert_eq!(
        (&said["delta"], &said["source_item"]),
        (&json!(words), &json!(item))
    );
    assert_eq!(rest, if ends { vec![over()] } else { Vec::new() });
}

#[test]
fn speech_that_is_cut_by_a_hangup_is_committed_and_its_words_come_before_the_end() {
    for direct in [false, true] {
        let mut s = ready(direct);
        s.send(&packet());
        s.receive(&speech("a"), 1);
        assert_eq!(s.send(&close()), [committed_by_us()]);
        assert_eq!(s.draining(), Some(Draining::Words));
        assert!(!s.ready() && !s.awaiting_provider() && !s.ready_for_readouts());
        // Nothing more is taken, answered or asked, and a second hangup changes nothing.
        assert!(s.send(&packet()).is_empty());
        assert!(s.send(&close()).is_empty());
        assert!(
            s.send(&json!({"type":"session.commentary.append","content":"A result"}))
                .is_empty()
        );
        assert!(s.hook(Hook::LocalInterrupt).is_empty());
        assert!(s.receive(&commit("a"), 2).is_empty());
        assert!(s.receive(&heard("other", "not this"), 3).is_empty());
        only_words(&s.receive(&heard("a", "move it"), 4), "a", "move it", true);
        assert_eq!(s.draining(), None);
        assert!(s.receive(&heard("a", "move it"), 5).is_empty());
        assert!(s.drained().is_empty());
    }
}

#[test]
fn an_item_that_only_waits_for_its_words_waits_for_them_and_no_answer_is_kept() {
    let mut s = answering();
    assert!(s.send(&close()).is_empty());
    assert!(s.receive(&audio("r"), 7).is_empty());
    assert!(s.receive(&done("r", "completed", json!([])), 8).is_empty());
    only_words(&s.receive(&heard("a", "late"), 9), "a", "late", true);
    let mut s = ready(true);
    s.receive(&commit("a"), 1);
    assert!(s.send(&close()).is_empty());
    only_words(&s.receive(&heard("a", "late"), 2), "a", "late", true);
}

#[test]
fn an_onset_the_provider_reports_after_the_hangup_is_heard_and_one_that_never_comes_is_not() {
    let mut s = ready(false);
    s.send(&packet());
    assert!(s.send(&close()).is_empty());
    assert_eq!(s.draining(), Some(Draining::Onset));
    assert_eq!(s.receive(&speech("a"), 1), [committed_by_us()]);
    assert_eq!(s.draining(), Some(Draining::Words));
    // The commit may give it another ID.
    assert!(s.receive(&commit("b"), 2).is_empty());
    only_words(&s.receive(&heard("b", "yes"), 3), "b", "yes", true);

    let mut s = ready(false);
    s.send(&packet());
    s.send(&close());
    assert_eq!(s.drained(), [over()]);
    assert!(s.receive(&speech("a"), 1).is_empty());
}

#[test]
fn both_the_words_that_are_due_and_the_speech_after_them_are_kept() {
    let mut s = ready(true);
    s.send(&packet());
    s.receive(&commit("a"), 1);
    s.send(&packet());
    assert!(s.send(&close()).is_empty());
    let begun = s.receive(&speech("b"), 2);
    assert!(matches!(&begun[..], [Effect::Send(v)] if v["type"] == "input_audio_buffer.commit"));
    s.receive(&commit("b"), 3);
    only_words(&s.receive(&heard("b", "second"), 4), "b", "second", false);
    only_words(&s.receive(&heard("a", "first"), 5), "a", "first", true);
}

#[test]
fn a_hangup_ends_at_once_where_nothing_is_due_and_whenever_nothing_can_come() {
    // Nobody was heard and nothing was sent.
    assert_eq!(ready(false).send(&close()), [over()]);
    // The setup was never confirmed.
    assert_eq!(start(false, None).send(&close()), [over()]);
    let drain = || {
        let mut s = ready(false);
        s.send(&packet());
        s.receive(&speech("a"), 1);
        s.send(&close());
        s
    };
    // No words were in it, the commit was refused, the session failed, the Host gave up.
    let mut s = drain();
    s.receive(&commit("a"), 2);
    let failed = json!({"type":"conversation.item.input_audio_transcription.failed","item_id":"a"});
    assert_eq!(s.receive(&failed, 3), [over()]);
    let refused = json!({"type":"error","error":{"code":"input_audio_buffer_commit_empty",
        "event_id":"oracle-done-1"}});
    assert_eq!(drain().receive(&refused, 2), [over()]);
    let error = json!({"type":"error","error":{"message":"private"}});
    assert_eq!(drain().receive(&error, 2), [over()]);
    assert_eq!(drain().drained(), [over()]);
    // A commit the provider made by itself crosses ours: the refusal is of ours alone.
    let mut s = drain();
    s.receive(&commit("a"), 2);
    assert!(s.receive(&refused, 3).is_empty());
    only_words(&s.receive(&heard("a", "kept"), 4), "a", "kept", true);
}
