#![allow(clippy::unwrap_used)]

use super::*;
use serde_json::json;

fn connecting() -> Second {
    let mut s = Second {
        machine: Gemini::new("model".into(), "voice".into(), 0.),
        destination: Destination::Personal(String::new()),
        opened: Instant::now(),
        microphone: Microphone::AwaitingPcm,
    };
    s.machine.languages = vec!["no".into()];
    let start = json!({"type":"session.start","session":{"instructions":"original"}});
    let effects = s.send_personal(&start, Duration::ZERO);
    let [Effect::Send(frame)] = effects.as_slice() else {
        panic!("expected one setup");
    };
    assert_eq!(
        frame["setup"]["inputAudioTranscription"]["languageCodes"],
        json!(["no"])
    );
    assert!(s.send_personal(&start, Duration::ZERO).is_empty());
    s
}

#[test]
fn only_setup_leaves_before_the_first_ack_and_only_a_valid_ack_can_begin() {
    let mut s = connecting();
    for early in [
        json!({"type":"session.input_audio.append","audio":"AAAA"}),
        json!({"type":"session.instructions.append","content":"off"}),
        json!({"type":"session.thinking.append","content":"context"}),
        json!({"type":"session.commentary.append","content":"answer"}),
    ] {
        assert!(
            s.send_personal(&early, Duration::from_millis(500))
                .is_empty()
        );
    }
    for premature in [
        json!({"setupComplete":null}),
        json!({"setupComplete":false,
            "sessionResumptionUpdate":{"resumable":true,"newHandle":"bad"}}),
        json!({"serverContent":{"turnComplete":true,"inputTranscription":{"text":"early"}}}),
        json!({"usageMetadata":{"thoughtsTokenCount":123}}),
        json!({"setupComplete":{},
            "toolCall":{"functionCalls":[{"id":"bad","name":"delegate_to_agent"}]}}),
    ] {
        assert!(s.receive(premature, 1.).unwrap().is_empty());
    }
    assert!(!s.machine.began);
    assert!(s.machine.handle().is_none());
    assert!(s.machine.finished("bad").is_empty());
    let ack = json!({"setupComplete":{},
        "sessionResumptionUpdate":{"resumable":true,"newHandle":"ok"}});
    let effects = s.receive(ack.clone(), 2.).unwrap();
    assert!(matches!(effects.as_slice(), [Effect::Event(e)] if e["type"] == "session.started"));
    assert!(s.receive(ack, 2.).unwrap().is_empty());
    assert_eq!(s.machine.handle(), Some(&json!("ok")));
    assert!(!s.setup_expired_at(100.));
}

#[test]
fn the_conversation_reapplies_only_the_current_narration_setting_on_start() {
    use clarp_kernel::oracle::conversation::{
        Begin, Conversation, Ids, Now, Strategy, Thread, Wire,
    };

    #[derive(Default)]
    struct ToVoice(Vec<Value>);
    impl Wire for ToVoice {
        fn voice(&mut self, event: Value) {
            self.0.push(event);
        }
        fn hook(&mut self, _: Hook) {}
        fn phone(&mut self, _: Value) {}
    }
    let now = Now { ms: 1, wall_ms: 1 };
    for off in [true, false] {
        let mut s = connecting();
        let mut wire = ToVoice::default();
        let begin = Begin {
            provider_session: "session",
            principal: "phone",
            strategy: Strategy::Operator,
            contact: "agent",
            direct_prefix: "direct",
            thread: Thread {
                thread_id: "test",
                saved: &Value::Null,
                work: &[],
                contexts: &[],
                told: &[],
            },
            ids: Ids::new("test"),
        };
        let mut call = Conversation::begin(begin, 0);
        call.use_gemini();
        for setting in ["off", "on"].into_iter().chain(off.then_some("off")) {
            let event = json!({"type":"oracle_v2.preferences","narration":setting});
            call.phone(&event.to_string(), &mut wire, now);
            let early = wire.0.pop().unwrap();
            assert!(s.send_personal(&early, Duration::ZERO).is_empty());
        }
        let started = s.receive(json!({"setupComplete":{}}), 1.).unwrap();
        let [Effect::Event(event)] = started.as_slice() else {
            panic!("missing start");
        };
        call.voice(event, &mut wire, now);
        assert_eq!(wire.0.len(), usize::from(off));
        if off {
            let sent = s.send_personal(&wire.0[0], Duration::from_secs(1));
            let [Effect::Send(frame)] = sent.as_slice() else {
                panic!("missing preference");
            };
            let context = &frame["clientContent"];
            assert_eq!(context["turnComplete"], false);
            assert_eq!(
                context["turns"][0]["parts"][0]["text"],
                format!(
                    "[Host, context] {}",
                    clarp_kernel::oracle::voice::narration(true)
                )
            );
        }
    }
}

#[test]
fn unrelated_activity_never_extends_setup_and_a_late_ack_cannot_clear_expiry() {
    let mut s = connecting();
    let limit = gemini::SETUP_SECONDS as f64;
    assert!(
        s.receive(json!({"usageMetadata":{}}), limit - 0.001)
            .unwrap()
            .is_empty()
    );
    assert!(!s.setup_expired_at(limit - 0.001));
    assert!(s.setup_expired_at(limit));
    assert!(s.receive(json!({"setupComplete":{}}), limit).is_err());
    assert!(!s.machine.began);
    let close = s.send_personal(
        &json!({"type":"session.close"}),
        Duration::from_secs_f64(limit),
    );
    assert!(matches!(close.as_slice(), [Effect::Event(e)] if e["type"] == "session.closed"));
    assert!(!s.setup_expired_at(limit));
}

fn pcm() -> Value {
    json!({"type":"session.input_audio.append","audio":"AQI="})
}

fn streaming() -> Second {
    let mut s = connecting();
    let ack = json!({"setupComplete":{},
        "sessionResumptionUpdate":{"resumable":true,"newHandle":"first"}});
    s.receive(ack, 0.).unwrap();
    let at = Duration::from_millis(10);
    let first = s.send_personal(&pcm(), at);
    assert!(matches!(first.as_slice(), [Effect::Audio(_)]));
    // Only apply's successful socket write arms the timer.
    assert_eq!(s.microphone, Microphone::AwaitingPcm);
    s.microphone = Microphone::Streaming(at);
    s
}

fn is_end(effect: &Effect) -> bool {
    matches!(effect, Effect::Send(v) if *v == json!({"realtimeInput":{"audioStreamEnd":true}}))
}

#[test]
fn a_pause_between_ticks_closes_before_the_next_pcm_and_never_twice() {
    let mut s = streaming();
    assert!(s.pause_at(Duration::from_millis(1_000)).is_none());
    assert!(s.pause_at(Duration::from_millis(1_010)).is_none());
    let at = Duration::from_millis(1_110);
    let resumed = s.send_personal(&pcm(), at);
    assert!(matches!(resumed.as_slice(), [end, Effect::Audio(v)]
        if is_end(end) && v["realtimeInput"]["audio"]["data"] == "AQI="));
    assert_eq!(s.microphone, Microphone::Paused);
    s.microphone = Microphone::Streaming(at);
    assert!(s.pause_at(Duration::from_millis(1_250)).is_none());
    assert!(is_end(&s.pause_at(Duration::from_millis(2_111)).unwrap()));
    assert!(s.pause_at(Duration::from_secs(3)).is_none());
    let next = s.send_personal(&pcm(), Duration::from_secs(4));
    assert!(matches!(next.as_slice(), [Effect::Audio(_)]));
}

#[test]
fn replacement_preserves_the_input_deadline_without_replaying_audio() {
    for ms in [500, 1_010, 1_011] {
        let mut s = streaming();
        let setup = s.machine.resume_setup().unwrap();
        assert_eq!(setup["setup"]["sessionResumption"]["handle"], "first");
        let ack = json!({"setupComplete":{},
            "sessionResumptionUpdate":{"resumable":true,"newHandle":"second"}});
        let resumed = s
            .resumed("go_away", ack, Duration::from_millis(ms))
            .unwrap();
        assert_eq!(s.machine.handle(), Some(&json!("second")));
        assert!(matches!(&resumed[0], Effect::Event(e) if e["source"]["type"] == "gemini.resumed"));
        let delayed = s.pause_at(Duration::from_millis(1_011));
        if ms <= 1_010 {
            assert_eq!(resumed.len(), 1);
            assert!(is_end(&delayed.unwrap()));
        } else {
            assert!(matches!(resumed.as_slice(), [_, end] if is_end(end)));
            assert!(delayed.is_none());
        }
        assert!(s.pause_at(Duration::from_secs(2)).is_none());
    }
}

fn request(id: &str) -> Value {
    json!({
        "serverContent":{"inputTranscription":{"text":"new words"}},
        "toolCall":{"functionCalls":[{
            "name":"delegate_to_agent","id":id,"args":{"request":"new words"}
        }]}
    })
}

fn events(effects: &[Effect]) -> Vec<&str> {
    effects
        .iter()
        .map(|effect| match effect {
            Effect::Event(e) => e["type"].as_str().unwrap(),
            _ => panic!("unexpected provider write"),
        })
        .collect()
}

#[test]
fn handoff_closes_input_once_and_preserves_output_until_it_drains() {
    let mut s = streaming();
    let mut packet = request("before");
    packet["serverContent"]["modelTurn"] = json!({"parts":[{"inlineData":{"data":"AQI="}}]});
    packet["goAway"] = json!({"timeLeft":"9s"});
    let before = s.receive(packet.clone(), 0.02).unwrap();
    assert_eq!(
        events(&before),
        [
            "session.output_audio.delta",
            "session.input_transcript.delta",
            "session.delegation.created"
        ]
    );
    assert!(s.machine.request_current("before"));
    s.machine.routing("before");
    let old = json!({"type":"session.commentary.append","content":"before the hold"});
    assert!(s.send_personal(&old, Duration::from_millis(25)).is_empty());
    let mut queued = VecDeque::new();
    for effect in before {
        if let Effect::Event(event) = effect {
            queued.push_back(event);
        }
    }
    discard_input_events(&mut queued);
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0]["type"], "session.output_audio.delta");

    let hold = json!({"type":"oracle_v2.suspend_input"});
    let now = Duration::from_millis(30);
    let end = s.send_personal(&hold, now);
    assert!(matches!(end.as_slice(), [one] if is_end(one)));
    assert!(!s.machine.request_current("before"));
    assert!(!s.machine.due(0.04));
    assert!(s.send_personal(&hold, now).is_empty());
    assert!(s.send_personal(&pcm(), now).is_empty());
    packet["toolCall"] = request("held")["toolCall"].clone();
    packet["serverContent"]["outputTranscription"] = json!({"text":"old reply"});
    packet["serverContent"]["turnComplete"] = json!(true);
    let held = s.receive(packet, 0.05).unwrap();
    assert_eq!(
        events(&held),
        [
            "session.output_audio.delta",
            "session.output_transcript.delta",
            "oracle_v2.gemini_audio_complete"
        ]
    );
    assert!(s.pause_at(Duration::from_secs(2)).is_none());
    let resume = json!({"type":"oracle_v2.resume_input"});
    assert!(s.send_personal(&resume, Duration::from_secs(3)).is_empty());
    assert!(s.receive(request("late"), 3.1).unwrap().is_empty());
    for id in ["before", "held", "late"] {
        assert!(s.machine.finished(id).is_empty());
    }

    let at = Duration::from_millis(3_200);
    // Resume alone cannot let the old provider speak for a new turn.
    assert_eq!(s.microphone, Microphone::HeldWithInput);
    assert!(s.send_personal(&pcm(), at).is_empty());
    assert!(s.machine.rollback_setup("call", &[]).is_some());
    s.microphone = Microphone::Held;
    s.send_personal(&resume, at);
    let fresh = s.send_personal(&pcm(), at);
    assert!(matches!(fresh.as_slice(), [Effect::Audio(_)]));
    // Preparing a write is insufficient, including on a resumable socket.
    assert!(s.receive(request("unwritten"), 3.21).unwrap().is_empty());
    let written = Duration::from_millis(3_220);
    s.microphone = Microphone::Streaming(written);
    assert!(s.send_personal(&resume, written).is_empty());
    for stale in ["before", "held", "late", "unwritten"] {
        assert!(s.receive(request(stale), 3.25).unwrap().is_empty());
    }
    assert_eq!(
        events(&s.receive(request("fresh"), 3.3).unwrap()),
        [
            "session.input_transcript.delta",
            "session.delegation.created"
        ]
    );
    assert!(is_end(&s.pause_at(Duration::from_secs(5)).unwrap()));
}

#[test]
fn an_ordinary_pause_accepts_the_tail_but_a_hold_does_not() {
    let mut s = streaming();
    let at = Duration::from_secs(2);
    assert!(is_end(&s.pause_at(at).unwrap()));
    assert_eq!(
        events(&s.receive(request("tail"), 2.1).unwrap()),
        [
            "session.input_transcript.delta",
            "session.delegation.created"
        ]
    );
    let hold = json!({"type":"oracle_v2.suspend_input"});
    assert!(s.send_personal(&hold, Duration::from_secs(3)).is_empty());
    assert!(s.receive(request("held"), 3.1).unwrap().is_empty());
    let resume = json!({"type":"oracle_v2.resume_input"});
    assert!(s.send_personal(&resume, Duration::from_secs(4)).is_empty());
    assert!(s.receive(request("stale"), 4.1).unwrap().is_empty());
}

#[test]
fn a_hold_during_setup_survives_both_setup_and_replacement() {
    let mut s = connecting();
    let hold = json!({"type":"oracle_v2.suspend_input"});
    assert!(s.send_personal(&hold, Duration::ZERO).is_empty());
    let ack = json!({"setupComplete":{},
        "sessionResumptionUpdate":{"resumable":true,"newHandle":"first"}});
    assert_eq!(
        events(&s.receive(ack.clone(), 0.1).unwrap()),
        ["session.started"]
    );
    assert!(s.send_personal(&pcm(), Duration::from_secs(1)).is_empty());
    assert!(s.machine.resume_setup().is_some());
    let resumed = s.resumed("go_away", ack, Duration::from_secs(2)).unwrap();
    assert_eq!(events(&resumed), ["oracle_v2.provider_observation"]);
    assert!(s.send_personal(&pcm(), Duration::from_secs(3)).is_empty());
    let resume = json!({"type":"oracle_v2.resume_input"});
    assert!(s.send_personal(&resume, Duration::from_secs(4)).is_empty());
    assert!(s.receive(request("early"), 4.1).unwrap().is_empty());
    let fresh = s.send_personal(&pcm(), Duration::from_secs(5));
    assert!(matches!(fresh.as_slice(), [Effect::Audio(_)]));
}

#[test]
fn interrupt_drops_staged_gemini_words_but_preserves_usage_and_cancellation() {
    let mut s = streaming();
    let _ = s.receive(request("before"), 0.01).unwrap();
    assert!(s.machine.request_current("before"));
    assert!(matches!(s.interrupt().as_slice(),[e] if is_end(e)));
    assert!(!s.machine.request_current("before"));
    let mut suffix = request("suffix");
    suffix["usageMetadata"] = json!({"promptTokenCount":3});
    suffix["toolCallCancellation"] = json!({"ids":["before"]});
    let effects = s.receive(suffix, 0.02).unwrap();
    assert_eq!(events(&effects), ["session.usage.updated"]);
    assert!(s.interrupt().is_empty());
    assert!(s.receive(request("late"), 0.03).unwrap().is_empty());
    let silence = json!({"realtimeInput":{"audio":{"data":"AAAAAA=="}}});
    s.audio_written(&silence, Duration::from_millis(31));
    assert!(s.receive(request("in_silence"), 0.032).unwrap().is_empty());
    assert!(is_end(&s.end_input().unwrap()));
    assert!(
        s.receive(request("after_silence"), 0.033)
            .unwrap()
            .is_empty()
    );
    // A new audible packet can restore capture, never a previously seen ID.
    let voice = json!({"realtimeInput":{"audio":{"data":"6APoAw=="}}});
    s.audio_written(&voice, Duration::from_millis(40));
    assert!(s.receive(request("late"), 0.05).unwrap().is_empty());
    assert_eq!(
        events(&s.receive(request("new"), 0.06).unwrap()),
        [
            "session.input_transcript.delta",
            "session.delegation.created"
        ]
    );
    assert!(s.machine.request_current("new"));
}

#[test]
fn a_missing_tail_cannot_prefix_a_question_with_an_unconfirmed_answer() {
    let mut s = streaming();
    s.receive(request("pending"), 0.01).unwrap();
    s.machine.routing("pending");
    for (kind, words) in [
        ("session.instructions.append", "use the requested voice"),
        ("session.commentary.append", "obsolete status"),
    ] {
        let frame = json!({"type":kind,"content":words});
        assert!(
            s.send_personal(&frame, Duration::from_millis(30))
                .is_empty()
        );
    }
    s.machine.withhold_answer("pending");
    let question = json!({"type":"session.commentary.append","content":"Please repeat."});
    assert!(
        s.send_personal(&question, Duration::from_millis(40))
            .is_empty()
    );
    let effects = s.machine.finished("pending");
    assert!(
        matches!(&effects[..], [Effect::Send(frame)] if frame["toolResponse"]["functionResponses"][0]["response"]["result"]=="use the requested voice\n\nPlease repeat.")
    );
}
