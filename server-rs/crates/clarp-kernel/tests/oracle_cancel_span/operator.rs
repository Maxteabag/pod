//! Check operator plans through admission, tool callbacks and the final voice write.

use super::*;
use clarp_kernel::oracle::conversation::ReadoutWrite;
use clarp_kernel::oracle::delegations::Delegation;
use clarp_kernel::oracle::{INTERNAL_PRIMARY_SESSION, tools};

fn asked(contact: &str) -> (Call, Route) {
    let mut call = Call::open(Path::Operator, contact);
    call.words("Check the report.");
    call.function("voice");
    let mut route = call.start("voice", Step::Wait);
    assert!(matches!(call.quiet(&mut route), Step::Ask(_)));
    (call, route)
}

fn action(name: &str, id: &str, args: Value) -> Value {
    json!({"type":"function_call","name":name,"call_id":id,"arguments":args.to_string()})
}

fn rejected(answer: Value) {
    let (mut call, mut route) = asked("demo");
    call.function("queued");
    assert_eq!(call.feed(&mut route, Fed::Answer(&answer)), Step::Over);
    assert!(call.talk.begun().is_empty(), "{answer}");
    assert!(call.link.appends.is_empty());
    assert_eq!(call.link.phone.last().unwrap()["type"], "oracle_v2.notice");
    assert!(!call.talk.route_current("queued"));
    call.start("queued", Step::Over);
    assert_eq!(call.talk.routing(), 0);
}

#[test]
fn failed_reasoning_after_a_valid_stop_invalidates_even_the_first_local_read() {
    let read = action("read_result", "read", json!({}));
    let stop = action("cancel_agent", "stop", json!({"agent":"demo"}));
    for marker in [
        json!({"type":"reasoning","status":"incomplete"}),
        json!({"type":"reasoning","status":"failed"}),
        json!({"type":"reasoning","error":{"message":"private"}}),
        json!({"type":"reasoning","incomplete_details":{"reason":"limit"}}),
        json!({"type":"other","status":"cancelled"}),
    ] {
        rejected(json!({"status":"completed","output":[stop,marker]}));
        rejected(json!({"output":[read,stop,marker]}));
    }
    rejected(json!({"error":{"message":"private"},"output":[stop]}));
}

#[test]
fn repeated_router_ids_never_receive_distinct_host_action_positions() {
    let first = action("cancel_agent", "one", json!({"agent":"demo"}));
    for other in [
        first.clone(),
        action("cancel_agent", "one", json!({"agent":"different"})),
        action("read_result", "one", json!({})),
        action(
            "delegate_to_agent",
            " one ",
            json!({"agent":"demo","request":"New work."}),
        ),
    ] {
        rejected(json!({"output":[first,other]}));
        rejected(json!({"status":"completed","output":[other,first]}));
    }
    for invalid in [Value::Null, json!(" "), json!(42)] {
        let mut bad = first.clone();
        bad["call_id"] = invalid;
        rejected(json!({"output":[bad]}));
    }
}

#[test]
fn an_ignored_agent_cannot_redirect_provenance_or_defeat_handoff_deduplication() {
    for contact in ["demo", INTERNAL_PRIMARY_SESSION] {
        for explicit in [false, true] {
            let (mut call, mut route) = asked(contact);
            let hand = |id, agent: &str| {
                action(
                    "investigate_with_oracle",
                    id,
                    json!({"agent":agent,"request":"Check the report."}),
                )
            };
            let mut answer = json!({"output":[
                {"type":"reasoning","status":"completed"},
                hand("one","not-the-contact"), hand("two","also-ignored")
            ]});
            if explicit {
                answer["status"] = json!("completed");
            }
            let Step::Write(file) = call.feed(&mut route, Fed::Answer(&answer)) else {
                panic!("contact handoff missing");
            };
            let binding = &file["handoff_binding"];
            assert_eq!(binding["target_session"], contact);
            assert_eq!(binding["call_id"], "one");
            let Step::Do {
                name,
                arguments,
                call_id,
                ..
            } = call.feed(&mut route, Fed::Written("file"))
            else {
                panic!("confirmed handoff missing");
            };
            assert!(arguments.get("agent").is_none());
            let roster = [tools::Agent {
                agent_id: "agent",
                session: contact,
                persona: "Primary",
                backend: "test",
                personality: "",
                archived: false,
                janitor: false,
            }];
            let wanted = (name.as_str(), &arguments, call_id.as_str());
            let tools::Plan::Hand { agent, .. } =
                tools::plan(wanted, "phone", &roster, contact).unwrap()
            else {
                panic!("the handoff did not target the contact");
            };
            assert_eq!(binding["target_session"], agent.session);
            let receipt = json!({"status":"queued","operation_id":"one"});
            assert_eq!(call.feed(&mut route, Fed::Receipt(&receipt)), Step::Over);
            assert_eq!(call.talk.begun().len(), 1);
        }
    }
}

fn unread() -> Delegation {
    serde_json::from_value(json!({
        "delegation_id":"unread","owner_principal":"phone","trace_id":"trace","client_msg_id":"msg",
        "agent_id":"agent","session":"demo","backend_session_id":"backend","request_text":"Check",
        "status":"completed","result_message_id":"reply","result_text":"Private report.",
        "error":"","created_at":1,"updated_at":2,"delivered_at":null
    }))
    .unwrap()
}

// The Host feeds leading appends into Gemini, then holds the first read and
// everything after it until the finish hook. A phone cue can delay that hook.
#[derive(Default)]
struct Queue {
    function: Option<String>,
    early: Vec<Value>,
    parts: Vec<Value>,
    phone: Vec<Value>,
    finish: Option<Hook>,
}

impl Wire for Queue {
    fn phone(&mut self, event: Value) {
        self.phone.push(event);
    }

    fn hook(&mut self, hook: Hook) {
        assert!(
            matches!(&hook, Hook::DelegationFinished(id) if Some(id) == self.function.as_ref())
        );
        assert!(self.finish.replace(hook).is_none());
    }

    fn voice(&mut self, event: Value) {
        if self.parts.is_empty() {
            self.early.push(event);
        } else {
            self.parts.push(event);
        }
    }

    fn readout(&mut self, event: Value) -> Option<ReadoutWrite> {
        let write = match &self.function {
            Some(id) => ReadoutWrite::Function(id.clone()),
            None => ReadoutWrite::Append(event["event_id"].as_str().unwrap().into()),
        };
        self.parts.push(event);
        Some(write)
    }
}

impl Queue {
    fn step(&mut self, call: &mut Call, route: &mut Route, fed: Fed<'_>) -> Step {
        self.function = Some(route.ident().to_owned());
        let now = call.now();
        let step = call.talk.route_step(route, fed, &[unread()], self, now);
        for event in self.early.drain(..) {
            call.link.voice(event);
        }
        step
    }

    fn finish(self, call: &mut Call) {
        let id = self.function.unwrap();
        if call.link.voice.request_current(&id)
            && call.talk.next_readout() == Some(&ReadoutWrite::Function(id))
        {
            for event in self.parts {
                call.link.voice(event);
            }
        }
        call.link.hook(self.finish.unwrap());
    }
}

fn only_answer<'a>(call: &'a Call, id: &str) -> &'a str {
    assert_eq!(call.link.responses.len(), 1);
    let answer = &call.link.responses[0];
    assert_eq!(answer["id"], id);
    answer["response"]["result"].as_str().unwrap()
}

fn announce(call: &mut Call, row: &Delegation) -> bool {
    let mut queue = Queue::default();
    let now = call.now();
    let claim = call
        .talk
        .ticked(std::slice::from_ref(row), None, &mut queue, now);
    assert!(claim.is_none());
    if queue.parts.is_empty() {
        assert!(call.talk.next_readout().is_none());
        return false;
    }
    assert_eq!(queue.parts.len(), 1);
    let event = &queue.parts[0];
    let write = ReadoutWrite::Append(event["event_id"].as_str().unwrap().into());
    assert_eq!(call.talk.next_readout(), Some(&write));
    let frames = call.link.voice.send(event, now.ms as f64 / 1000.);
    assert!(matches!(&frames[..], [Effect::Send(frame)]
        if frame["clientContent"]["turnComplete"] == true
            && frame.to_string().contains(row.result_text.as_str())));
    call.talk.readout_written(&write, now);
    true
}

fn waiting_at_handoff_cue() -> (Call, Queue) {
    let mut call = Call::open(Path::Operator, "demo");
    let mut earlier = unread();
    earlier.delegation_id = "earlier".into();
    earlier.result_text = "Earlier result.".into();
    call.talk.owns("earlier");
    assert!(announce(&mut call, &earlier));
    call.talk.owns("unread");
    call.words("Check ");
    call.function("x");
    let mut x = call.start("x", Step::Wait);
    call.words("the report.");
    call.function("y");
    let Step::Ask(question) = call.quiet(&mut x) else {
        panic!("operator question missing");
    };
    let current = &question["current_user_requests"][0];
    assert_eq!(current["text"], "Check the report.");
    let answer = json!({"output":[
        action("delegate_to_agent", "hand", json!({"agent":"demo","request":"Check."})),
        action("read_result", "read", json!({"operation_id":"unread"}))
    ]});
    let mut queue = Queue::default();
    let step = queue.step(&mut call, &mut x, Fed::Answer(&answer));
    assert!(matches!(step, Step::Write(_)));
    let step = queue.step(&mut call, &mut x, Fed::Written("file"));
    assert!(matches!(
        step,
        Step::Do {
            admitted: (2, 0),
            ..
        }
    ));
    assert_eq!(call.talk.begun().len(), 1);

    let now = call.now();
    call.talk.owns_and_checkpoint("launched", now);
    let saved = call.talk.to_keep().unwrap();
    assert_eq!(saved["call_work"], json!(["earlier", "launched", "unread"]));
    assert_eq!(saved["relay_cursors"], json!({"earlier":1}));
    let receipt = tools::handed("queued", "launched", "demo");
    let step = queue.step(&mut call, &mut x, Fed::Receipt(&receipt));
    assert_eq!(step, Step::Over);
    assert!(queue.phone.iter().any(|v| v["name"] == "handed_off"));
    assert_eq!(call.talk.routed_revision(), 2);
    assert_eq!(call.talk.routing(), 1);
    assert!(!call.talk.route_current("x") && call.link.voice.request_current("x"));
    let staged = queue.parts[0]["content"].as_str().unwrap();
    assert!(staged.contains("Private report."));
    (call, queue)
}

#[test]
fn withdrawing_a_queued_function_during_the_cue_revokes_only_the_unwritten_read() {
    for written in [false, true] {
        let (mut call, queue) = waiting_at_handoff_cue();
        let write = ReadoutWrite::Function("x".into());
        // The same revision alone is insufficient. This new ID never had
        // unconsumed words and cannot withdraw the previous function.
        call.function("late");
        assert!(!call.talk.route_current("late"));
        call.cancel(&["late"]);
        assert!(call.link.voice.request_current("x"));
        assert_eq!(call.talk.next_readout(), Some(&write));
        if !written {
            call.cancel(&["y", "y"]);
            assert!(!call.link.voice.request_current("x"));
            assert!(call.talk.next_readout().is_none());
        }
        queue.finish(&mut call);
        if written {
            let now = call.now();
            call.talk.readout_written(&write, now);
            call.cancel(&["y"]);
        }
        call.start("y", Step::Over);
        call.start("late", Step::Over);
        assert_eq!(call.talk.routing(), 0);
        assert!(call.talk.begun().is_empty());
        assert_eq!(call.link.finished, ["x", "y", "late"]);
        let body = only_answer(&call, "x");
        assert_eq!(body.contains("Private report."), written);
        if !written {
            assert!(body.contains("overlapped a cancellation"));
            assert!(!body.contains("restate") && !body.contains("Sent to the Host"));
        }

        // Neither a duplicate receipt nor a late one for the neutral close
        // changes the outcome. Only unwritten text is still eligible.
        let now = call.now();
        call.talk.readout_written(&write, now);
        let saved = call.talk.to_keep().unwrap();
        assert_eq!(saved["call_work"], json!(["earlier", "launched", "unread"]));
        let (cursors, sent) = if written {
            (
                json!({"earlier":1,"unread":1}),
                json!(["earlier", "unread"]),
            )
        } else {
            (json!({"earlier":1}), json!(["earlier"]))
        };
        assert_eq!(saved["relay_cursors"], cursors);
        assert_eq!(saved["results_sent"], sent);
        call.ms += 5_000;
        assert_eq!(announce(&mut call, &unread()), !written);
        call.ms += 5_000;
        assert!(!announce(&mut call, &unread()));
    }
}

#[test]
fn an_explicit_cancellation_wins_over_a_neutral_close_in_either_order() {
    for ids in [["x", "y"], ["y", "x"]] {
        let (mut call, queue) = waiting_at_handoff_cue();
        call.cancel(&ids);
        assert!(call.talk.next_readout().is_none());
        queue.finish(&mut call);
        call.start("y", Step::Over);
        assert_eq!(call.link.finished, ["x", "y"]);
        assert!(call.link.responses.is_empty());
        let saved = call.talk.to_keep().unwrap();
        assert_eq!(saved["call_work"], json!(["earlier", "launched", "unread"]));
        assert_eq!(saved["relay_cursors"], json!({"earlier":1}));
        assert_eq!(saved["results_sent"], json!(["earlier"]));
    }
}

fn waiting_for_status(prefix: bool) -> (Call, Route, Queue) {
    let (mut call, mut route) = asked("demo");
    call.talk.owns("unread");
    let status = |id| action("get_agent_status", id, json!({"agent":id}));
    let mut actions = vec![
        action("read_result", "read", json!({"operation_id":"unread"})),
        status("b"),
    ];
    if prefix {
        actions.insert(0, status("a"));
    }
    let answer = json!({"output":actions});
    let mut queue = Queue::default();
    let mut step = queue.step(&mut call, &mut route, Fed::Answer(&answer));
    if prefix {
        assert!(matches!(step, Step::Do { arguments, .. } if arguments["agent"] == "a"));
        let a = json!({"agent":"a","state":"idle","last_said":"First lookup."});
        step = queue.step(&mut call, &mut route, Fed::Receipt(&a));
        let early = call.link.appends[0]["content"].as_str().unwrap();
        assert!(early.contains("First lookup."));
    }
    assert!(matches!(step, Step::Do { arguments, .. } if arguments["agent"] == "b"));
    assert_eq!(queue.parts.len(), 1);
    let write = ReadoutWrite::Function("voice".into());
    assert_eq!(call.talk.next_readout(), Some(&write));
    (call, route, queue)
}

#[test]
fn a_cancelled_status_lookup_discards_the_read_and_any_earlier_short_answer() {
    for prefix in [false, true] {
        for cancelled in [false, true] {
            let (mut call, mut route, mut queue) = waiting_for_status(prefix);
            if cancelled {
                call.cancel(&["voice"]);
                assert!(!call.talk.readout_current(&route));
                assert!(call.talk.next_readout().is_none());
            }
            let b = json!({"agent":"b","state":"idle","last_said":"Second lookup."});
            let step = queue.step(&mut call, &mut route, Fed::Receipt(&b));
            assert_eq!(step, Step::Over);
            queue.finish(&mut call);
            assert_eq!(call.link.finished, ["voice"]);
            let before = call.talk.to_keep().unwrap();
            assert_eq!(before["relay_cursors"], json!({}));
            assert_eq!(before["results_sent"], json!([]));
            if cancelled {
                assert!(call.link.responses.is_empty());
            } else {
                let body = only_answer(&call, "voice");
                assert_eq!(body.contains("First lookup."), prefix);
                let read = body.find("Private report.").unwrap();
                if prefix {
                    assert!(body.find("First lookup.").unwrap() < read);
                }
                assert!(read < body.find("Second lookup.").unwrap());
                let write = ReadoutWrite::Function("voice".into());
                let now = call.now();
                call.talk.readout_written(&write, now);
                let saved = call.talk.to_keep().unwrap();
                assert_eq!(saved["results_sent"], json!(["unread"]));
                assert_eq!(saved["relay_cursors"], json!({"unread":1}));
            }
        }
    }
}

#[test]
fn a_request_queued_during_the_lookup_can_still_revoke_the_whole_response() {
    for when in ["during", "with correction", "after", "with interrupt"] {
        let (mut call, mut route, mut queue) = waiting_for_status(true);
        call.function("queued");
        if when == "during" {
            call.cancel(&["queued"]);
        } else if when == "with correction" {
            // The transcript in this packet advances the boundary before
            // the Host applies the cancellation to the conversation.
            call.packet(json!({
                "toolCallCancellation":{"ids":["queued"]},
                "serverContent":{"inputTranscription":{"text":"Only proofread."}}
            }));
            call.function("fresh");
        }
        let b = json!({"agent":"b","state":"idle","last_said":"Second lookup."});
        let step = queue.step(&mut call, &mut route, Fed::Receipt(&b));
        assert_eq!(step, Step::Over);
        if when == "after" {
            assert_eq!(queue.parts.len(), 2);
            call.cancel(&["queued"]);
        } else if when == "with interrupt" {
            // The playback flush discards the parts before the cancellation
            // reaches the conversation. It must still revoke the early prefix.
            call.packet(json!({
                "serverContent":{"interrupted":true},
                "toolCallCancellation":{"ids":["queued"]}
            }));
            let flushed = |v: &Value| v["type"] == "oracle_v2.playback_flush";
            assert!(call.link.phone.iter().any(flushed));
        }
        assert!(call.talk.next_readout().is_none());
        queue.finish(&mut call);
        call.start("queued", Step::Over);
        let body = only_answer(&call, "voice");
        assert!(body.contains("overlap"));
        assert_eq!(body.contains("restate"), when == "during");
        for private in ["First lookup.", "Private report.", "Second lookup."] {
            assert!(!body.contains(private));
        }
        assert_eq!(call.talk.to_keep().unwrap()["relay_cursors"], json!({}));
        if when == "with correction" {
            call.only_current("fresh", "Only proofread.");
        }
    }
}
