use super::*;
use ElevenEffect::{Event, Send};

fn ready(direct: bool) -> ElevenSession {
    let mut s = ElevenSession::new("model".into(), "voice".into(), direct);
    let setup = s.send(&json!({"type":"session.start","session":{}}));
    assert!(
        matches!(&setup[..], [Send(v)] if v["session"]["instructions"].as_str().is_some_and(|text| text.contains("Host admission receipt") && !text.contains("Call delegate_to_agent")))
    );
    s.receive(
        &json!({"type":"session.updated","session":{"model":"model"}}),
        0,
    );
    s
}

fn created(id: &str) -> Value {
    json!({"type":"response.created","response":{"id":id}})
}

fn done(id: &str) -> Value {
    json!({"type":"response.done","response":{"id":id,"status":"completed"}})
}

fn delta(id: &str, text: &str) -> Value {
    json!({"type":"response.output_audio_transcript.delta","response_id":id,"delta":text})
}

fn say(s: &mut ElevenSession) -> Vec<ElevenEffect> {
    s.send(&json!({"type":"session.commentary.append","content":"Host answer"}))
}

#[test]
fn both_strategies_route_once_and_only_speak_the_host_answer() {
    for direct in [false, true] {
        let mut s = ready(direct);
        let commit = json!({"type":"input_audio_buffer.committed","item_id":"u"});
        s.receive(&commit, 1);
        s.receive(&commit, 1);
        let heard = json!({"type":"conversation.item.input_audio_transcription.completed","item_id":"u","transcript":"Can you ask an agent to buy it?"});
        assert!(matches!(&s.receive(&heard, 2)[..], [Event(t),Event(d)]
            if t["type"]=="session.input_transcript.delta" && d["type"]=="session.delegation.created"
            && d["delegation"]["request"]==heard["transcript"] && d["delegation"]["id"]=="eleven-u"));
        assert!(s.receive(&heard, 3).is_empty());
        s.hook(ElevenHook::DelegationRouting("eleven-u".into()));
        assert!(say(&mut s).is_empty());
        let finish = ElevenHook::DelegationFinished("eleven-u".into());
        assert!(
            matches!(&s.hook(finish.clone())[..], [Send(v)] if v["type"]=="conversation.item.create")
        );
        assert!(s.hook(finish).is_empty());
        assert_eq!(s.receive(&created("auto"), 4), [Send(cancel("auto"))]);
        assert!(s.receive(&created("auto"), 5).is_empty());
        assert!(s.receive(&delta("auto", "I asked the team."), 6).is_empty());
        assert!(s.receive(&done("other"), 7).is_empty());
        assert!(
            matches!(&s.receive(&done("auto"),8)[..],[Send(v)] if v["type"]=="response.create")
        );
        assert!(s.receive(&done("auto"), 9).is_empty());
        assert!(s.receive(&created("read"), 10).is_empty());
        assert_eq!(s.receive(&created("stray"), 11), [Send(cancel("stray"))]);
        assert!(s.receive(&done("stray"), 12).is_empty());
        assert!(matches!(&s.receive(&delta("read","Yes"),13)[..],[Event(t)] if t["delta"]=="Yes"));
        assert!(s.receive(&done("read"), 14).is_empty());
        assert!(s.ready_for_readouts());
    }
}

#[test]
fn barge_in_cuts_pending_streaming_and_buffered_playback() {
    let onset = json!({"type":"input_audio_buffer.speech_started"});
    for stage in 0..3 {
        let mut s = ready(false);
        say(&mut s);
        if stage > 0 {
            s.receive(&created("host"), 1);
            s.receive(&delta("host", "[live"), 2);
            s.receive(
                &json!({"type":"response.output_audio.delta","response_id":"host","delta":"pcm"}),
                3,
            );
        }
        if stage == 2 {
            s.receive(&done("host"), 4);
        }
        let mut effects = s.receive(&onset, 5);
        if stage == 0 {
            effects.extend(s.receive(&created("host"), 6));
        }
        assert!(
            effects
                .iter()
                .any(|e| matches!(e,Event(v) if v["type"]=="session.output_audio.interrupted"))
        );
        assert_eq!(effects.contains(&Send(cancel("host"))), stage != 2);
        assert!(s.receive(&delta("host", "ly] ignored"), 7).is_empty());
        assert!(s.receive(&done("host"), 8).is_empty());
        assert!(!s.ready_for_readouts());
    }
}

#[test]
fn expression_cues_split_at_every_boundary_preserve_literals_and_flush_tail() {
    let text = "[lively] Hello [sighs] [friendly] world [0] [usize] [x] [API] [calm] [gentle] [reassuring] [concerned] blå [con";
    for (at, _) in text.char_indices() {
        let mut s = ready(false);
        say(&mut s);
        s.receive(&created("host"), 1);
        let mut got = String::new();
        for event in [
            delta("host", &text[..at]),
            delta("host", &text[at..]),
            done("host"),
        ] {
            for effect in s.receive(&event, 2) {
                let Event(v) = effect else {
                    panic!("unexpected effect")
                };
                assert_eq!(v["type"], "session.output_transcript.delta");
                assert_ne!(v["delta"], "");
                got.push_str(v["delta"].as_str().unwrap_or_default());
            }
        }
        assert_eq!(
            got, "Hello world [0] [usize] [x] [API] blå [con",
            "split at {at}"
        );
    }
}

#[test]
fn replayed_commentary_and_silent_receipts_never_queue_another_reply() {
    let mut s = ready(false);
    let update = json!({"type":"session.commentary.append","event_id":"read-1","content":"Hello"});
    assert_eq!(s.send(&update).len(), 2);
    s.receive(&created("host"), 1);
    assert!(s.send(&update).is_empty());
    s.hook(ElevenHook::DelegationRouting("route".into()));
    s.send(&json!({"type":"session.thinking.append","content":"Work admission only"}));
    let output = s.hook(ElevenHook::DelegationFinished("route".into()));
    assert!(matches!(&output[..],[Send(v)] if v["type"]=="conversation.item.create"));
    assert!(s.receive(&done("host"), 2).is_empty());
    assert!(s.send(&update).is_empty());
}

#[test]
fn a_cancel_that_crosses_the_end_of_an_answer_does_not_end_the_call() {
    let refused = |code: &str| json!({"type":"error","error":{"code":code}});
    let mut s = ready(false);
    s.receive(
        &json!({"type":"input_audio_buffer.committed","item_id":"u"}),
        1,
    );
    s.receive(
        &json!({"type":"conversation.item.input_audio_transcription.completed",
            "item_id":"u","transcript":"Find the fixture code."}),
        2,
    );
    say(&mut s);
    assert_eq!(s.receive(&created("auto"), 3), [Send(cancel("auto"))]);
    // The automatic answer was already complete when the cancel arrived, so the
    // provider refuses the cancel after the Host has asked for its own answer.
    assert!(matches!(&s.receive(&done("auto"), 4)[..], [Send(v)] if v["type"]=="response.create"));
    assert_eq!(s.receive(&refused("response_cancel_not_active"), 5), []);
    s.receive(&created("host"), 6);
    assert!(matches!(&s.receive(&delta("host", "FURU"), 7)[..], [Event(t)] if t["delta"]=="FURU"));
    s.receive(&done("host"), 8);
    // Any other refusal of a requested answer still ends the call with a reason.
    say(&mut s);
    assert!(
        matches!(&s.receive(&refused("invalid_request_error"), 9)[..], [Event(e), Event(c)]
            if e["type"]=="error" && c["reason"]=="provider_error")
    );
}
