use super::*;
use clarp_kernel::oracle::conversation::{
    Begin, Conversation, Hook, Ids, Now, Strategy, Thread, Wire,
};
use clarp_kernel::oracle::routing::{Fed, Route, Step};

mod typed;

#[test]
fn oracle_profile_limits_utf8_and_forwards_only_instructions() {
    for (prefix, expected) in [(32_764, 32_768), (32_765, 32_765), (32_768, 32_768)] {
        let words = format!("{}🌍tail", "a".repeat(prefix));
        let effect = Effect::Send(json!({"setup":{
            "model":"not-forwarded",
            "generationConfig":{"voice":"not-forwarded"},
            "tools":[{"functionDeclarations":[]}],
            "systemInstruction":{"parts":[{"text":words},{"text":"not-forwarded"}]}
        }}));
        assert_eq!(
            Input::setup(&[effect]),
            Ok(json!({"setup":{"podOracle":{
                "version":1,"instructions":&words[..expected]
            }}}))
        );
    }
    assert!(Input::setup(&[Effect::Send(json!({"setup":{}}))]).is_err());
}

#[test]
fn hold_clears_converter_and_text_without_ending_a_new_managed_turn() {
    let mut input = Input::default();
    let mut voice = gateway();
    let audio = json!({"type":"session.input_audio.append","audio":"AAAAAA=="});
    let text = json!({"type":"session.input_text.append","text":"new words"});
    let end = json!({"type":"session.input_audio.end"});
    assert!(input.send(&mut voice, &audio, 0.).is_ok());
    assert_ne!(input.phase, 0);
    let hold = json!({"type":"oracle_v2.suspend_input"});
    assert!(matches!(input.send(&mut voice, &hold, 1.), Ok(events)
        if matches!(events.as_slice(), [Effect::Send(frame)] if frame["realtimeInput"]["audioStreamEnd"]==true)));
    assert!(matches!(input.send(&mut voice, &hold, 1.), Ok(events) if events.is_empty()));
    assert_eq!(input.phase, 0);
    for msg in [&text, &end, &audio] {
        assert!(matches!(input.send(&mut voice, msg, 2.), Ok(events) if events.is_empty()));
    }
    let resume = json!({"type":"oracle_v2.resume_input"});
    assert!(matches!(input.send(&mut voice, &resume, 3.), Ok(events) if events.is_empty()));
    assert!(matches!(input.send(&mut voice, &audio, 3.1), Ok(events) if events.len() == 1));
    assert!(matches!(input.send(&mut voice, &end, 3.2), Ok(events) if events.len() == 1));
    assert!(matches!(input.send(&mut voice, &end, 3.3), Ok(events) if events.is_empty()));
    let mut stale = json!({"serverContent":{"inputTranscription":{"text":"old"},
        "outputTranscription":{"text":"still playing"}},
        "toolCall":{"functionCalls":[{"name":"delegate_to_agent","id":"x","args":{"request":"old"}}]},
        "toolCallCancellation":{"ids":["x"]}});
    assert!(input.prepare_reply(&mut stale).is_ok());
    assert!(stale.get("toolCall").is_none());
    assert!(stale["serverContent"].get("inputTranscription").is_none());
    assert_eq!(
        stale["serverContent"]["outputTranscription"]["text"],
        "still playing"
    );
    assert_eq!(stale["toolCallCancellation"]["ids"][0], "x");
    assert!(matches!(input.send(&mut voice, &text, 4.), Ok(events)
        if matches!(events.as_slice(),[Effect::Send(frame),Effect::Event(event)]
            if frame["realtimeInput"]["text"]=="new words" && event["delta"]=="new words")));
    assert!(matches!(input.send(&mut voice, &end, 5.), Ok(events)
        if matches!(events.as_slice(),[Effect::Send(frame)] if frame["realtimeInput"]["audioStreamEnd"]==true)));
}

fn gateway() -> Gemini {
    let mut voice = Gemini::new("model".into(), "managed".into(), 0.);
    voice.send(&json!({"type":"session.start"}), 0.);
    let ack = json!({"setupComplete":{}, "podOracleReady":1});
    voice.message(&ack, 0., String::new);
    voice
}

fn batch(ids: &[&str]) -> Value {
    let calls: Vec<_> = ids
        .iter()
        .map(|id| {
            json!({"id":id,"name":"delegate_to_agent","args":{"request":"private request"}})
        })
        .collect();
    json!({"toolCall":{"functionCalls":calls}})
}

fn request(id: &str) -> Value {
    let mut frame = batch(&[id]);
    frame["serverContent"] = json!({"inputTranscription":{"text":"private transcript"}});
    frame
}

fn empty_reply(voice: &mut Gemini, id: &str) {
    assert!(!voice.request_current(id));
    assert_eq!(voice.next_abandoned(), Some(id));
    let effects = voice.finished(id);
    assert!(
        matches!(effects.as_slice(), [Effect::Send(reply)] if *reply == json!({
            "toolResponse":{"functionResponses":[{
                "id":id, "name":"delegate_to_agent",
                "response":{"result":"","scheduling":"WHEN_IDLE"}
            }]}
        }))
    );
    assert!(voice.finished(id).is_empty());
}

#[test]
fn held_functions_owe_only_ids_even_after_resume_until_fresh_input() {
    let mut input = Input::default();
    let mut voice = gateway();
    for (control, id) in [
        ("oracle_v2.suspend_input", "held"),
        ("oracle_v2.resume_input", "after"),
    ] {
        assert!(input.send(&mut voice, &json!({"type":control}), 1.).is_ok());
        let mut blocked = request(id);
        blocked["serverContent"]["outputTranscription"] = json!({"text":"playing"});
        blocked["usageMetadata"] = json!({"thoughtsTokenCount":1});
        assert!(input.prepare_reply(&mut blocked).is_ok());
        assert!(blocked.get("toolCall").is_none());
        assert!(!blocked.to_string().contains("private"));
        let effects = voice.message(&blocked, 2., String::new);
        assert!(
            matches!(effects.as_slice(), [Effect::Event(usage), Effect::Event(playback)]
            if usage["type"] == "session.usage.updated"
                && playback["type"] == "session.output_transcript.delta"
                && playback["delta"] == "playing")
        );
        empty_reply(&mut voice, id);
    }
    let text = json!({"type":"session.input_text.append","text":"fresh"});
    assert!(input.send(&mut voice, &text, 3.).is_ok());
    // A new gateway slot for an old ID can close, but cannot route again.
    let mut replay = request("held");
    assert!(input.prepare_reply(&mut replay).is_ok());
    assert!(voice.message(&replay, 4., String::new).is_empty());
    empty_reply(&mut voice, "held");
    let mut fresh = request("fresh");
    fresh["serverContent"]["inputTranscription"]["text"] = json!("fresh");
    assert!(input.prepare_reply(&mut fresh).is_ok());
    let effects = voice.message(&fresh, 5., String::new);
    assert!(matches!(effects.as_slice(), [Effect::Event(e)]
        if e["type"] == "session.delegation.created" && e["delegation"]["id"] == "fresh"));
    assert!(voice.request_current("fresh") && voice.next_abandoned().is_none());
}

#[test]
fn a_held_cancellation_cannot_be_answered_or_replayed() {
    let mut input = Input::default();
    let mut voice = gateway();
    let _ = input.retire();
    let mut held = request("held");
    assert!(input.prepare_reply(&mut held).is_ok());
    assert!(voice.message(&held, 1., String::new).is_empty());
    assert_eq!(voice.next_abandoned(), Some("held"));
    let mut cancel = json!({"toolCallCancellation":{"ids":["held","later"]}});
    assert!(input.prepare_reply(&mut cancel).is_ok());
    assert!(voice.message(&cancel, 2., String::new).is_empty());
    assert!(voice.next_abandoned().is_none());
    assert!(voice.finished("held").is_empty());
    let text = json!({"type":"session.input_text.append","text":"fresh"});
    assert!(input.send(&mut voice, &text, 3.).is_ok());
    for id in ["held", "later"] {
        let mut replay = request(id);
        assert!(input.prepare_reply(&mut replay).is_ok());
        assert!(voice.message(&replay, 4., String::new).is_empty());
        assert!(!voice.request_current(id) && voice.finished(id).is_empty());
    }
    // The callback has an ID for withdrawal, never permission to act
    // on the typed input while a possible correction is missing.
    let mut mixed = correction("fresh", "held");
    mixed["toolCall"]["functionCalls"][0]["args"]["request"] = json!("fresh");
    mixed["serverContent"]["outputTranscription"] = json!({"text":"playing"});
    mixed["usageMetadata"] = json!({"thoughtsTokenCount":1});
    assert!(input.prepare_reply(&mut mixed).is_ok());
    assert!(!mixed.to_string().contains("private"));
    assert!(mixed["serverContent"].get("inputTranscription").is_none());
    let effects = voice.message(&mixed, 5., String::new);
    let [
        Effect::Event(usage),
        Effect::Event(playback),
        Effect::Event(e),
    ] = effects.as_slice()
    else {
        panic!("expected usage, playback and one callback");
    };
    assert_eq!(usage["type"], "session.usage.updated");
    assert_eq!(playback["type"], "session.output_transcript.delta");
    assert_eq!(playback["delta"], "playing");
    assert_eq!(e["type"], "session.delegation.created");
    assert_eq!(e["delegation"], json!({"id":"fresh","request":""}));
    assert!(!voice.request_current("fresh"));
    assert!(voice.next_abandoned().is_none());
    let mut cancel = json!({"toolCallCancellation":{"ids":["fresh"]}});
    assert!(input.prepare_reply(&mut cancel).is_ok());
    assert!(voice.message(&cancel, 6., String::new).is_empty());
    assert!(voice.finished("fresh").is_empty());
}

#[test]
fn a_replay_cannot_replace_a_live_reply_or_release_it_after_cancellation() {
    for cancelled in [false, true] {
        let mut input = Input::default();
        let mut voice = gateway();
        let mut first = request("active");
        assert!(input.prepare_reply(&mut first).is_ok());
        voice.message(&first, 1., String::new);
        voice.routing("active");
        let part = json!({"type":"session.commentary.append","content":"pending answer"});
        assert!(voice.send(&part, 2.).is_empty());
        let mut replay = request("active");
        assert!(input.prepare_reply(&mut replay).is_ok());
        assert!(voice.message(&replay, 3., String::new).is_empty());
        assert!(voice.request_current("active") && voice.next_abandoned().is_none());
        if cancelled {
            let mut cancel = json!({"toolCallCancellation":{"ids":["active"]}});
            assert!(input.prepare_reply(&mut cancel).is_ok());
            assert!(voice.message(&cancel, 4., String::new).is_empty());
        }
        let effects = voice.finished("active");
        if cancelled {
            // Neither a response to a withdrawn ID nor standalone speech.
            assert!(effects.is_empty());
        } else {
            assert!(matches!(effects.as_slice(), [Effect::Send(reply)]
                if reply["toolResponse"]["functionResponses"][0]["response"]["result"]
                    == "pending answer"));
        }
        assert!(voice.next_abandoned().is_none() && voice.finished("active").is_empty());
    }
}

struct Direct {
    input: Input,
    voice: Gemini,
    replies: Vec<Value>,
}

impl Wire for Direct {
    fn phone(&mut self, _: Value) {}

    fn voice(&mut self, event: Value) {
        if event["type"] == "session.input_audio.append" {
            assert!(
                matches!(self.input.send(&mut self.voice, &event, 0.), Ok(frames)
                if matches!(frames.as_slice(), [Effect::Send(_)]))
            );
        } else {
            assert!(self.voice.send(&event, 0.).is_empty());
        }
    }

    fn hook(&mut self, hook: Hook) {
        match hook {
            Hook::DelegationRouting(id) => {
                assert!(self.voice.request_current(&id));
                self.voice.routing(&id);
            }
            Hook::DelegationFinished(id) => {
                for effect in self.voice.finished(&id) {
                    let Effect::Send(frame) = effect else {
                        panic!("unexpected function effect");
                    };
                    self.replies
                        .push(frame["toolResponse"]["functionResponses"][0].clone());
                }
            }
            Hook::LocalInterrupt => panic!("unexpected interrupt"),
        }
    }
}

fn at(ms: i64) -> Now {
    Now { ms, wall_ms: ms }
}

impl Direct {
    fn open() -> (Self, Conversation) {
        let mut talk = Conversation::begin(
            Begin {
                provider_session: "call",
                principal: "phone",
                strategy: Strategy::DirectContact,
                contact: "agent",
                direct_prefix: "direct",
                thread: Thread {
                    thread_id: "thread",
                    saved: &Value::Null,
                    work: &[],
                    contexts: &[],
                    told: &[],
                },
                ids: Ids::new("test"),
            },
            0,
        );
        talk.use_gemini();
        talk.without_earcons();
        let link = Self {
            input: Input::default(),
            voice: gateway(),
            replies: Vec::new(),
        };
        (link, talk)
    }

    fn packet(&mut self, talk: &mut Conversation, frame: Value, ms: i64) {
        let mut n = 0;
        let events = self
            .input
            .receive(&mut self.voice, frame, ms as f64 / 1_000., || {
                n += 1;
                format!("{ms}-{n}")
            });
        let Ok(events) = events else {
            panic!("invalid managed frame");
        };
        for effect in events {
            let Effect::Event(event) = effect else {
                panic!("unexpected write before the finish hook");
            };
            talk.voice(&event, self, at(ms));
        }
        if talk.routing() != 0 {
            self.voice.withdraw_cancelled(talk, at(ms));
        }
    }

    fn microphone(&mut self, talk: &mut Conversation, ms: i64) {
        let audio = b64encode(&1_000_i16.to_le_bytes().repeat(480));
        let event = json!({"type":"session.input_audio.append","audio":audio});
        talk.phone(&event.to_string(), self, at(ms));
    }

    fn begin(&mut self, talk: &mut Conversation, id: &str, ms: i64, expected: Step) -> Route {
        assert_eq!(talk.next_wanted().as_deref(), Some(id));
        let mut route = talk.route(id);
        assert_eq!(
            talk.route_step(&mut route, Fed::Begin, &[], self, at(ms)),
            expected
        );
        route
    }

    fn handoff(&mut self, talk: &mut Conversation, id: &str, words: &str) {
        let now = at(talk.quiet_at());
        let mut route = self.begin(talk, id, now.ms, Step::Wait);
        let operation = format!("accepted-{id}");
        let receipt = clarp_kernel::oracle::tools::handed("accepted", &operation, "agent");
        let mut feed = |fed: Fed<'_>| talk.route_step(&mut route, fed, &[], self, now);
        assert!(matches!(feed(QUIET), Step::Write(_)));
        let Step::Do { arguments, .. } = feed(Fed::Written("path")) else {
            panic!("expected a direct handoff");
        };
        let request = arguments["request"].as_str().unwrap_or_default();
        assert_eq!(
            request
                .split_once("Current user message, verbatim:\n")
                .and_then(|(_, text)| text.split_once("\n\n<oracle-reference-data>"))
                .map(|(text, _)| text),
            Some(words)
        );
        assert_eq!(feed(Fed::Receipt(&receipt)), Step::Over);
        assert_eq!(talk.begun().len(), 1);
        assert!(
            matches!(self.replies.as_slice(), [reply] if reply["id"] == id
            && reply["response"]["result"].as_str()
                .is_some_and(|s| s.contains(operation.as_str())))
        );
        self.replies.clear();
    }

    fn close_unbound(&mut self, talk: &mut Conversation, id: &str, ms: i64) {
        assert!(!self.voice.request_current(id) && !talk.route_current(id));
        self.begin(talk, id, ms, Step::Over);
        assert_eq!(
            self.replies,
            [json!({"id":id,"name":"delegate_to_agent",
                "response":{"result":"","scheduling":"WHEN_IDLE"}})]
        );
        self.replies.clear();
        assert!(self.voice.finished(id).is_empty() && talk.begun().is_empty());
    }

    fn clarify_suffix(&mut self, talk: &mut Conversation, ms: i64) {
        let mut suffix = batch(&["z"]);
        suffix["serverContent"] = json!({"inputTranscription":{"text":"archive the report"}});
        self.packet(talk, suffix, ms);
        assert_eq!(talk.quiet_at(), ms + 1_000);
        let mut route = self.begin(talk, "z", ms + 1, Step::Wait);
        assert_eq!(
            talk.route_step(&mut route, QUIET, &[], self, at(ms + 1_000)),
            Step::Over
        );
        assert!(talk.begun().is_empty() && talk.wanted().is_empty());
        assert_eq!(
            (talk.routing(), talk.routed_revision()),
            (0, talk.revision())
        );
        assert!(
            matches!(self.replies.as_slice(), [reply] if reply["id"] == "z"
            && reply["response"]["scheduling"] == "WHEN_IDLE"
            && reply["response"]["result"].as_str().is_some_and(|s|
                s.contains("repeat the full request") && !s.contains("archive")))
        );
        self.replies.clear();
    }
}

const QUIET: Fed<'static> = Fed::Quiet {
    roster: &Value::Null,
    contact_there: true,
};

fn correction(first: &str, second: &str) -> Value {
    let mut frame = batch(&[first, second]);
    frame["serverContent"] = json!({"inputTranscription":{"text":"Actually, leave it alone."}});
    frame
}

#[test]
fn a_mixed_correction_cannot_dispatch_earlier_speech() {
    for mixed in [
        correction("x", "y"),
        correction("y", "x"),
        batch(&["x", "y"]),
    ] {
        let (mut link, mut talk) = Direct::open();
        link.packet(&mut talk, request("x"), 1);
        link.handoff(&mut talk, "x", "private transcript");
        let prefix = json!({"serverContent":{
            "inputTranscription":{"text":"Archive the report."}
        }});
        link.packet(&mut talk, prefix, 2_000);
        assert!(talk.revision() > talk.routed_revision());
        link.packet(&mut talk, mixed, 2_100);
        assert_eq!(talk.revision(), 2);
        assert_eq!(talk.routed_revision(), 2);
        empty_reply(&mut link.voice, "x");
        link.close_unbound(&mut talk, "y", 3_101);
        assert!(talk.wanted().is_empty());

        // Neither replaying Y nor offering a third ID can recover the prefix.
        link.packet(&mut talk, request("y"), 3_200);
        empty_reply(&mut link.voice, "y");
        link.packet(&mut talk, batch(&["z"]), 3_300);
        assert!(!talk.route_current("z"));
        link.begin(&mut talk, "z", 3_301, Step::Over);
        assert!(talk.begun().is_empty());
        link.replies.clear();

        // A new audible turn separates this request from the withheld one.
        link.microphone(&mut talk, 3_350);
        let words = json!({"serverContent":{"inputTranscription":{"text":"Check the notes."}}});
        link.packet(&mut talk, words, 3_400);
        link.packet(&mut talk, batch(&["fresh"]), 3_500);
        link.handoff(&mut talk, "fresh", "Check the notes.");
    }
}

#[test]
fn a_mixed_callback_between_deltas_cannot_authorize_only_the_suffix() {
    for ids in [["x", "y"], ["y", "x"]] {
        // Cover a split inside a single fragment and a delayed transcript
        // after the merge window, both without fresh microphone input.
        for (ms, cancel_y) in [(2_300, false), (4_300, true)] {
            let (mut link, mut talk) = Direct::open();
            link.packet(&mut talk, request("x"), 1);
            link.handoff(&mut talk, "x", "private transcript");
            let prefix = json!({"serverContent":{"inputTranscription":{"text":"Do not "}}});
            link.packet(&mut talk, prefix, 2_000);
            link.packet(&mut talk, batch(&ids), 2_100);
            assert_eq!((talk.revision(), talk.routed_revision()), (2, 2));
            empty_reply(&mut link.voice, "x");
            if cancel_y {
                let cancel = json!({"toolCallCancellation":{"ids":["y"]}});
                link.packet(&mut talk, cancel, 2_101);
                link.begin(&mut talk, "y", 2_102, Step::Over);
                assert!(link.replies.is_empty());
            } else {
                link.close_unbound(&mut talk, "y", 2_101);
            }
            assert_eq!(talk.routing(), 0);

            link.clarify_suffix(&mut talk, ms);
            assert_eq!(talk.revision(), 3);
            for id in ["x", "y", "z"] {
                assert!(!talk.route_current(id) && !link.voice.request_current(id));
                assert!(link.voice.finished(id).is_empty());
            }

            link.microphone(&mut talk, ms + 1_200);
            let mut fresh = batch(&["fresh"]);
            fresh["serverContent"] =
                json!({"inputTranscription":{"text":"Only check status."}});
            link.packet(&mut talk, fresh, ms + 1_300);
            link.handoff(&mut talk, "fresh", "Only check status.");
        }
    }
}

#[test]
fn a_mixed_correction_retires_a_waiting_route_but_keeps_a_launched_receipt() {
    for launched in [false, true] {
        let (mut link, mut talk) = Direct::open();
        let cancel = json!({"toolCallCancellation":{"ids":["cancelled"]}});
        link.packet(&mut talk, cancel, 0);
        let mut prefix = batch(&["waiting"]);
        prefix["serverContent"] = json!({"inputTranscription":{"text":"Do not "}});
        link.packet(&mut talk, prefix, 1);
        let mut route = link.begin(&mut talk, "waiting", 1, Step::Wait);
        if launched {
            let mut feed = |fed| talk.route_step(&mut route, fed, &[], &mut link, at(1_001));
            assert!(matches!(feed(QUIET), Step::Write(_)));
            assert!(matches!(feed(Fed::Written("file")), Step::Do { .. }));
            assert_eq!(talk.begun().len(), 1);
        }
        link.packet(&mut talk, correction("cancelled", "new"), 1_003);
        assert!(!link.voice.request_current("waiting") && !talk.route_current("waiting"));
        assert!(!link.voice.request_current("new") && !talk.route_current("new"));
        assert!(link.voice.next_abandoned().is_none());
        let receipt = clarp_kernel::oracle::tools::handed("accepted", "kept", "agent");
        let callback = if launched {
            Fed::Receipt(&receipt)
        } else {
            QUIET
        };
        assert_eq!(
            talk.route_step(&mut route, callback, &[], &mut link, at(2_100)),
            Step::Over
        );
        assert_eq!(talk.owned().contains("kept"), launched);
        assert!(talk.begun().is_empty());
        assert!(matches!(link.replies.as_slice(), [r]
            if r["id"] == "waiting" && r["response"]["result"] == ""));
        link.replies.clear();
        link.close_unbound(&mut talk, "new", 2_101);
        link.clarify_suffix(&mut talk, 2_200);
        assert_eq!(talk.owned().contains("kept"), launched);
    }
}

#[test]
fn sixteen_cancelled_reissues_cannot_repeat_work_or_take_fresh_words() {
    let (mut link, mut talk) = Direct::open();
    let labels: Vec<_> = (0..16).map(|n| n.to_string()).collect();
    let ids: Vec<_> = labels.iter().map(String::as_str).collect();
    let mut packet = batch(&ids);
    packet["serverContent"] = json!({"inputTranscription":{"text":"First request."}});
    link.packet(&mut talk, packet.clone(), 1);
    assert_eq!(talk.routing(), 16);
    link.handoff(&mut talk, "0", "First request.");
    let cancel = json!({"toolCallCancellation":{"ids":ids}});
    link.packet(&mut talk, cancel, 1_100);
    for id in &ids[1..] {
        link.begin(&mut talk, id, 1_101, Step::Over);
    }
    let words = json!({"serverContent":{"inputTranscription":{"text":"Fresh request."}}});
    link.packet(&mut talk, words, 2_000);
    link.packet(&mut talk, packet, 2_100);
    assert!(link.replies.is_empty() && link.voice.next_abandoned().is_none());
    assert!(talk.wanted().is_empty() && talk.begun().is_empty());
    assert!(ids.iter().all(|id| !link.voice.request_current(id)));
    link.packet(&mut talk, batch(&["fresh"]), 2_200);
    link.handoff(&mut talk, "fresh", "Fresh request.");
}
