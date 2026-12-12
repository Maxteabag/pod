//! Feed the normalized provider boundary through the actual routing machine.
#![allow(clippy::unwrap_used)]
use clarp_kernel::oracle::conversation::{
    Begin, Conversation, Hook, Ids, Now, Strategy, Thread, Wire,
};
use clarp_kernel::oracle::routing::{Fed, Route, Step};
use serde_json::{Value, json};

#[derive(Default)]
struct Output {
    phone: Vec<Value>,
    voice: Vec<Value>,
    finished_at: Option<usize>,
    hooks: Vec<Hook>,
}
impl Wire for Output {
    fn phone(&mut self, frame: Value) {
        self.phone.push(frame)
    }
    fn voice(&mut self, event: Value) {
        self.voice.push(event)
    }
    fn hook(&mut self, h: Hook) {
        if matches!(h, Hook::DelegationFinished(_)) {
            self.finished_at = Some(self.voice.len());
        }
        self.hooks.push(h)
    }
}

fn now(ms: i64) -> Now {
    Now {
        ms,
        wall_ms: 1_800_000_000_000 + ms,
    }
}

fn setup(strategy: Strategy) -> (Conversation, Output) {
    let mut call = resume(strategy, "call", &Value::Null);
    call.use_openai_realtime();
    (call, Output::default())
}

fn resume(strategy: Strategy, provider_session: &str, saved: &Value) -> Conversation {
    let thread = Thread {
        thread_id: "turn-check",
        saved,
        work: &[],
        contexts: &[],
        told: &[],
    };
    let begin = Begin {
        provider_session,
        principal: "listener",
        strategy,
        contact: "demo",
        direct_prefix: "direct",
        thread,
        ids: Ids::new("test-"),
    };
    Conversation::begin(begin, now(0).wall_ms)
}

fn change(c: &mut Conversation, w: &mut Output, item: Option<&str>, ms: i64) {
    c.voice(
        &json!({"type":"oracle_v2.realtime_input","item_id":item}),
        w,
        now(ms),
    );
}

fn words(c: &mut Conversation, w: &mut Output, item: &str, s: &str, ms: i64) {
    c.voice(
        &json!({"type":"session.input_transcript.delta","event_id":format!("asr-{item}"),
        "source_item":item,"delta":s,"start_ms":ms,"end_ms":ms}),
        w,
        now(ms),
    );
}

fn request(c: &mut Conversation, w: &mut Output, item: &str, id: &str, ms: i64) {
    c.voice(
        &json!({"type":"session.delegation.created","source_item":item,
        "delegation":{"id":id,"request":"untrusted summary"}}),
        w,
        now(ms),
    );
}

fn waiting(c: &mut Conversation, w: &mut Output, item: &str, ms: i64) -> Route {
    let id = c.next_wanted().unwrap();
    assert_eq!(id, item);
    let mut route = c.route(&id);
    assert_eq!(
        c.route_step(&mut route, Fed::Begin, &[], w, now(ms)),
        Step::Wait
    );
    route
}

fn quiet(c: &mut Conversation, r: &mut Route, w: &mut Output, ms: i64) -> Step {
    c.route_step(
        r,
        Fed::Quiet {
            roster: &json!([]),
            contact_there: true,
        },
        &[],
        w,
        now(ms),
    )
}

fn first(strategy: Strategy) -> (Conversation, Output, Route) {
    let (mut c, mut w) = setup(strategy);
    change(&mut c, &mut w, Some("source-a"), 0);
    words(&mut c, &mut w, "source-a", "Send the report.", 10);
    request(&mut c, &mut w, "source-a", "handoff-a", 20);
    let r = waiting(&mut c, &mut w, "handoff-a", 30);
    (c, w, r)
}

#[test]
fn a_new_onset_fences_the_quiet_check_even_without_a_new_final() {
    for strategy in [Strategy::DirectContact, Strategy::Operator] {
        let (mut c, mut w, mut r) = first(strategy);
        change(&mut c, &mut w, None, 600);
        assert!(!c.route_current(r.ident()));
        assert_eq!(quiet(&mut c, &mut r, &mut w, 1_200), Step::Over);
        assert!(c.begun().is_empty());
        assert!(matches!(w.hooks.last(),Some(Hook::DelegationFinished(id)) if id=="handoff-a"));
        change(&mut c, &mut w, Some("source-b"), 1_300);
        words(&mut c, &mut w, "source-b", "", 1_350);
        request(&mut c, &mut w, "source-b", "empty", 1_400);
        assert!(c.next_wanted().is_none());
    }
}

#[test]
fn a_hold_cannot_be_undone_for_an_existing_route_by_resume() {
    let (mut c, mut w, mut r) = first(Strategy::DirectContact);
    c.handoff_hold();
    c.handoff_resume();
    assert_eq!(quiet(&mut c, &mut r, &mut w, 1_200), Step::Over);
    assert!(c.begun().is_empty());
}

#[test]
fn a_replayed_commit_after_rollback_cannot_bind_old_words_or_retire_a_fresh_request() {
    for strategy in [Strategy::DirectContact, Strategy::Operator] {
        let (mut c, mut w) = setup(strategy);
        change(&mut c, &mut w, Some("before"), 0);
        c.handoff_hold();
        change(&mut c, &mut w, Some("during"), 10);
        c.handoff_resume();
        for id in ["before", "during"] {
            change(&mut c, &mut w, Some(id), 20);
            words(&mut c, &mut w, id, "Old command.", 20);
            request(&mut c, &mut w, id, id, 20);
        }
        assert!(c.next_wanted().is_none() && c.fragments().is_empty());
        assert_eq!(c.routing(), 0);
        assert!(w.phone.is_empty());

        change(&mut c, &mut w, Some("fresh"), 30);
        words(&mut c, &mut w, "fresh", "Check the notes.", 35);
        request(&mut c, &mut w, "fresh", "new", 40);
        let mut r = waiting(&mut c, &mut w, "new", 45);
        for id in ["before", "during", "fresh"] {
            change(&mut c, &mut w, Some(id), 50);
            assert!(c.route_current("new"));
        }
        assert_eq!(c.fragments().len(), 1);
        assert_eq!(c.fragments()[0].text, "Check the notes.");
        assert!(matches!(
            quiet(&mut c, &mut r, &mut w, 1_100),
            Step::Ask(_) | Step::Write(_)
        ));
    }
}

#[test]
fn corrections_cannot_reach_an_unrelated_call_id_or_merge_transcripts() {
    let (mut c, mut w, mut a) = first(Strategy::Operator);
    change(&mut c, &mut w, None, 100);
    change(&mut c, &mut w, Some("source-b"), 150);
    words(&mut c, &mut w, "source-a", "stale", 180);
    words(
        &mut c,
        &mut w,
        "source-b",
        "Save a local draft instead.",
        200,
    );
    request(&mut c, &mut w, "source-a", "late-a", 210);
    request(&mut c, &mut w, "source-b", "handoff-b", 220);
    assert_eq!(quiet(&mut c, &mut a, &mut w, 1_300), Step::Over);
    let mut b = waiting(&mut c, &mut w, "handoff-b", 1_305);
    let Step::Ask(input) = quiet(&mut c, &mut b, &mut w, 1_310) else {
        panic!("new request missing")
    };
    assert_eq!(input["current_user_requests"].as_array().unwrap().len(), 1);
    assert_eq!(
        input["current_user_requests"][0]["text"],
        "Save a local draft instead."
    );
    assert_eq!(input["conversation"].as_array().unwrap().len(), 2);
    assert_eq!(input["conversation"][0]["text"], "Send the report.");
    assert!(c.route_current(b.ident()));
    assert!(c.next_wanted().is_none());
    assert_eq!(w.phone.len(), 2);
    assert!(w.phone.iter().all(|x| x.get("source_item").is_none()));
}

#[test]
fn the_routers_answer_and_provenance_file_both_recheck_the_input() {
    for window in 0..3 {
        for hold in [false, true] {
            let (mut c, mut w, mut r) = first(Strategy::Operator);
            assert!(matches!(quiet(&mut c, &mut r, &mut w, 1_100), Step::Ask(_)));
            let answer = json!({"output":[{"type":"function_call","call_id":"act-a",
                "name":"delegate_to_agent","arguments":r#"{"agent":"demo","request":"Send the report."}"#}]});
            if window >= 1 {
                assert!(matches!(
                    c.route_step(&mut r, Fed::Answer(&answer), &[], &mut w, now(1200)),
                    Step::Write(_)
                ));
            }
            if window == 2 {
                assert!(matches!(
                    c.route_step(&mut r, Fed::Written("file"), &[], &mut w, now(1300)),
                    Step::Do { .. }
                ));
            }
            if hold {
                c.handoff_hold();
                c.handoff_resume();
            } else {
                change(&mut c, &mut w, None, 1350);
            }
            assert!(!c.route_current(r.ident()));
            let result = match window {
                0 => Fed::Answer(&answer),
                1 => Fed::Written("file"),
                _ => Fed::Failed,
            };
            assert_eq!(
                c.route_step(&mut r, result, &[], &mut w, now(1400)),
                Step::Over
            );
            assert_eq!(w.phone.len(), 1);
        }
    }
}

#[test]
fn a_local_interrupt_revokes_a_pending_transcript_without_disowning_prior_work() {
    let (mut c, mut w, mut r) = first(Strategy::DirectContact);
    assert!(matches!(
        quiet(&mut c, &mut r, &mut w, 1_200),
        Step::Write(_)
    ));
    assert!(matches!(
        c.route_step(&mut r, Fed::Written("file"), &[], &mut w, now(1300)),
        Step::Do { .. }
    ));
    c.phone(r#"{"type":"oracle_v2.interrupt"}"#, &mut w, now(1400));
    assert!(!c.route_current(r.ident()));
    let receipt = json!({"status":"accepted","operation_id":"already-dispatched"});
    assert_eq!(
        c.route_step(&mut r, Fed::Receipt(&receipt), &[], &mut w, now(1500)),
        Step::Over
    );
    assert!(c.owned().contains("already-dispatched"));
}

#[test]
fn only_a_uuid_can_tag_an_interrupt_and_no_tag_can_block_it() {
    use clarp_kernel::oracle::phone;
    let tag = "639D0045-78D3-454b-bFE7-c42571057f52";
    for id in ["", "not an id", "639D0045-78D3-454b-bFE7-c42571057f5z", tag] {
        let raw = json!({"type":"oracle_v2.interrupt","interrupt_id":id,"input":"not a command"});
        let parsed = phone::event(&raw.to_string()).unwrap();
        assert_eq!(parsed["type"], "oracle_v2.interrupt");
        assert_eq!(
            parsed.get("interrupt_id").and_then(Value::as_str),
            (id == tag).then_some(id)
        );
        assert!(parsed.get("input").is_none());
    }
    assert!(
        phone::event(&json!({"type":"oracle_v2.interrupt_ack","interrupt_id":tag}).to_string())
            .is_none()
    );
}

#[test]
fn every_realtime_checkpoint_leaves_pending_words_as_history_on_other_providers() {
    for strategy in [Strategy::Operator, Strategy::DirectContact] {
        let (mut live, mut wire, mut route) = first(strategy);
        let replacement = live.to_keep().unwrap();
        assert_eq!(live.routed_revision(), 0);
        // A checkpoint cannot withdraw this socket's own pending request.
        let mut closing = live.clone();
        closing.ends(now(200));
        let closed = closing.to_keep().unwrap();
        assert!(matches!(
            quiet(&mut live, &mut route, &mut wire, 1200),
            Step::Ask(_) | Step::Write(_)
        ));
        for saved in [replacement, closed] {
            assert_eq!(saved["routed_revision"], 1);
            for gemini in [false, true] {
                let mut call = resume(strategy, "new", &saved);
                if gemini {
                    call.use_gemini();
                }
                let mut out = Output::default();
                words(&mut call, &mut out, "b", "Check the calendar.", 5);
                request(&mut call, &mut out, "b", "new-route", 10);
                let mut next = waiting(&mut call, &mut out, "new-route", 15);
                let proposal = quiet(&mut call, &mut next, &mut out, 1100);
                let payload = match (strategy, proposal) {
                    (Strategy::Operator, Step::Ask(question)) => {
                        assert_eq!(
                            question["current_user_requests"].as_array().unwrap().len(),
                            1
                        );
                        assert_eq!(
                            question["current_user_requests"][0]["text"],
                            "Check the calendar."
                        );
                        question
                    }
                    (Strategy::DirectContact, Step::Write(file)) => {
                        let request = file["router_summary"].as_str().unwrap();
                        assert!(request.ends_with("Check the calendar."));
                        assert!(!request.contains("Send the report."));
                        file
                    }
                    _ => panic!("missing fresh route"),
                };
                assert_eq!(payload["conversation"][0]["text"], "Send the report.");
            }
        }
    }
}

fn launched(tool: &str) -> (Conversation, Output, Route) {
    let (mut c, mut out, mut route) = first(Strategy::Operator);
    assert!(matches!(
        quiet(&mut c, &mut route, &mut out, 1100),
        Step::Ask(_)
    ));
    let request = if tool == "cancel_agent" {
        ""
    } else {
        "private argument"
    };
    let args = json!({"agent":"demo","request":request});
    let answer = json!({"output":[{"type":"function_call","call_id":"router-action",
        "name":tool,"arguments":args.to_string()}]});
    let mut step = c.route_step(&mut route, Fed::Answer(&answer), &[], &mut out, now(1200));
    if !request.is_empty() {
        assert!(matches!(step, Step::Write(_)));
        step = c.route_step(
            &mut route,
            Fed::Written("private path"),
            &[],
            &mut out,
            now(1300),
        );
    }
    assert!(matches!(step, Step::Do { .. }));
    (c, out, route)
}

#[test]
fn operator_reports_verified_admission_or_stop_before_finishing_the_matching_route() {
    for status in ["accepted", "queued", "cancelled"] {
        for off in [false, true] {
            let stop = status == "cancelled";
            let tool = if stop {
                "cancel_agent"
            } else {
                "delegate_to_agent"
            };
            let (mut c, mut w, mut route) = launched(tool);
            if off {
                c.phone(
                    r#"{"type":"oracle_v2.preferences","narration":"off"}"#,
                    &mut w,
                    now(1350),
                );
                assert_eq!(c.narration(), "off");
                w.voice.clear();
            }
            let receipt = if stop {
                json!({"cancelled":true,"note":"private note"})
            } else {
                json!({"status":status,"operation_id":"op-123","note":"private note"})
            };
            assert_eq!(
                c.route_step(&mut route, Fed::Receipt(&receipt), &[], &mut w, now(1400)),
                Step::Over
            );
            assert_eq!(w.finished_at, Some(1));
            assert!(
                matches!(w.hooks.last(), Some(Hook::DelegationFinished(id)) if id == "handoff-a")
            );
            assert_eq!(w.voice.len(), 1);
            assert_eq!(w.voice[0]["type"], "session.thinking.append");
            let text = w.voice[0]["content"].as_str().unwrap();
            assert!(text.contains(status));
            assert_eq!(text.contains("aloud"), off);
            assert!(!text.contains("private"));
            if !stop {
                assert!(text.contains("op-123"));
                assert!(text.contains("Work admission only"));
                assert!(text.contains("no verified result"));
            }
        }
    }
}

#[test]
fn failed_and_superseded_operator_routes_never_narrate_admission() {
    for stale in [false, true] {
        let (mut c, mut w, mut route) = launched("investigate_with_oracle");
        let receipt = json!({"status":"queued","operation_id":"kept"});
        let fed = if stale {
            change(&mut c, &mut w, None, 1350);
            Fed::Receipt(&receipt)
        } else {
            Fed::Failed
        };
        assert_eq!(
            c.route_step(&mut route, fed, &[], &mut w, now(1400)),
            Step::Over
        );
        assert_eq!(c.owned().contains("kept"), stale);
        assert_eq!(w.finished_at, Some(0));
        assert!(w.voice.is_empty());
    }
}

#[test]
fn interrupted_operator_answer_cannot_consume_a_result_narrate_or_admit_the_next_action() {
    let completed = serde_json::from_value::<clarp_kernel::oracle::delegations::Delegation>(json!({
        "delegation_id":"unread","owner_principal":"listener","trace_id":"trace","client_msg_id":"msg",
        "agent_id":"agent","session":"demo","backend_session_id":"backend","request_text":"Check it",
        "status":"completed","result_message_id":"reply","result_text":"The report is ready.",
        "error":"","created_at":1,"updated_at":2,"delivered_at":null
    })).unwrap();
    let rows = [completed];
    for after_launch in [false, true] {
        for cut in ["onset", "interrupt", "hold", "none"] {
            let (mut c, mut out, mut route) = first(Strategy::Operator);
            c.owns("unread");
            assert!(matches!(
                quiet(&mut c, &mut route, &mut out, 1100),
                Step::Ask(_)
            ));
            let mut answer = json!({"output":[
                {"type":"function_call","name":"read_result","arguments":r#"{"operation_id":"unread"}"#},
                {"type":"message","content":[{"type":"output_text","text":"Router commentary"}]},
                {"type":"function_call","name":"cancel_agent","arguments":r#"{"agent":"demo"}"#}
            ]});
            if after_launch {
                answer["output"].as_array_mut().unwrap().insert(
                    0,
                    json!({
                        "type":"function_call","name":"delegate_to_agent","call_id":"first",
                        "arguments":r#"{"agent":"demo","request":"Check progress"}"#
                    }),
                );
                assert!(matches!(
                    c.route_step(&mut route, Fed::Answer(&answer), &rows, &mut out, now(1130)),
                    Step::Write(_)
                ));
                assert!(matches!(
                    c.route_step(&mut route, Fed::Written("file"), &rows, &mut out, now(1150)),
                    Step::Do { .. }
                ));
                assert_eq!(c.begun().len(), 1);
            }
            match cut {
                "onset" => change(&mut c, &mut out, None, 1200),
                "interrupt" => {
                    c.phone(r#"{"type":"oracle_v2.interrupt"}"#, &mut out, now(1200));
                }
                "hold" => {
                    c.handoff_hold();
                    c.handoff_resume();
                }
                _ => {}
            }
            let receipt = json!({"status":"accepted","operation_id":"launched"});
            let fed = if after_launch {
                Fed::Receipt(&receipt)
            } else {
                Fed::Answer(&answer)
            };
            let next = c.route_step(&mut route, fed, &rows, &mut out, now(1300));
            assert_eq!(c.owned().contains("launched"), after_launch);
            let kept = c.to_keep().unwrap();
            if cut == "none" {
                assert!(matches!(next, Step::Do { .. }));
                assert_eq!(kept["relay_cursors"]["unread"], 1);
                assert_eq!(kept["results_sent"], json!(["unread"]));
                assert!(
                    out.voice
                        .iter()
                        .any(|v| v["content"] == "Router commentary")
                );
                assert_eq!(c.begun().len(), 1);
            } else {
                assert_eq!(next, Step::Over);
                assert_eq!(kept["relay_cursors"], json!({}));
                assert_eq!(kept["results_sent"], json!([]));
                assert!(c.active_relay().is_none());
                assert!(out.voice.is_empty());
                assert!(c.begun().is_empty());
                assert_eq!(out.finished_at, Some(0));
            }
        }
    }
}
