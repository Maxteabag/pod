#![allow(clippy::unwrap_used)]

use super::*;
use futures_util::FutureExt;

fn at(ms: i64) -> Now {
    Now { ms, wall_ms: ms }
}

fn open(saved: &Value, time: i64) -> Conversation {
    let thread = Thread {
        thread_id: "thread",
        saved,
        work: &["unread".into()],
        contexts: &[],
        told: &[],
    };
    Conversation::begin(
        Begin {
            provider_session: "socket",
            principal: "phone",
            strategy: Strategy::Operator,
            contact: "demo",
            direct_prefix: "direct",
            thread,
            ids: Ids::new("append-"),
        },
        time,
    )
}

fn completed() -> Delegation {
    serde_json::from_value(json!({
        "delegation_id":"unread","owner_principal":"phone","trace_id":"trace","client_msg_id":"msg",
        "agent_id":"agent","session":"demo","backend_session_id":"backend","request_text":"Check",
        "status":"completed","result_message_id":"reply","result_text":"The report is ready.",
        "error":"","created_at":1,"updated_at":2,"delivered_at":null
    }))
    .unwrap()
}

struct Operator {
    machine: Conversation,
    route: Route,
    said: Said,
    buffered: Option<Vec<Value>>,
}

impl Operator {
    fn step(&mut self, fed: Fed<'_>, ms: i64) -> Step {
        let mut gather = Gather::route(
            &mut self.machine,
            &self.route,
            &mut self.said,
            &mut self.buffered,
        );
        self.machine
            .route_step(&mut self.route, fed, &[completed()], &mut gather, at(ms))
    }

    fn awaiting_answer(voice: &str) -> Self {
        let mut machine = open(&json!({"call_active_ms":0,"call_work":["unread"]}), 0);
        let mut said = Said::default();
        match voice {
            "gemini" => machine.use_gemini(),
            "eleven" => machine.use_elevenlabs(),
            "realtime" => {
                machine.use_openai_realtime();
                machine.voice(
                    &json!({"type":"oracle_v2.realtime_input","item_id":"speech"}),
                    &mut said,
                    at(1),
                );
            }
            "ordinary" => {}
            _ => panic!("unknown test voice"),
        }
        machine.voice(
            &json!({
                "type":"session.input_transcript.delta","event_id":"mic","source_item":"speech",
                "delta":"Read the result and check demo's status."
            }),
            &mut said,
            at(2),
        );
        machine.voice(&json!({
            "type":"session.delegation.created","source_item":"speech","delegation":{"id":"outer"}
        }), &mut said, at(3));
        let id = machine.next_wanted().unwrap();
        let route = machine.route(&id);
        let buffered = (voice != "ordinary").then(Vec::new);
        let mut op = Self {
            machine,
            route,
            said,
            buffered,
        };
        assert_eq!(op.step(Fed::Begin, 3), Step::Wait);
        let quiet = Fed::Quiet {
            roster: &Value::Null,
            contact_there: true,
        };
        assert!(matches!(op.step(quiet, 1_003), Step::Ask(_)));
        op.said.0.clear();
        op
    }

    fn reading(voice: &str) -> Self {
        let mut op = Self::awaiting_answer(voice);
        let answer = json!({"output":[
            {"type":"function_call","name":"read_result","arguments":r#"{"operation_id":"unread"}"#},
            {"type":"function_call","name":"get_agent_status","arguments":r#"{"agent":"demo"}"#}
        ]});
        assert!(matches!(op.step(Fed::Answer(&answer), 1_004),
            Step::Do { name, admitted: (1,1), .. } if name == "get_agent_status"));
        let checkpoint = op.machine.to_keep().unwrap();
        assert_eq!(checkpoint["results_sent"], json!([]));
        assert_eq!(checkpoint["relay_cursors"], json!({}));
        op
    }
}

fn tick(machine: &mut Conversation, ms: i64) -> Vec<Output> {
    let mut said = Said::default();
    let mut gather = Gather {
        said: &mut said,
        function: None,
    };
    machine.tick(&mut gather, at(ms));
    assert!(
        machine
            .ticked(&[completed()], None, &mut gather, at(ms))
            .is_none()
    );
    said.0
}

#[test]
fn a_read_before_a_status_lookup_survives_only_a_current_function_write() {
    for voice in ["gemini", "realtime", "eleven"] {
        for cut in ["hold", "rollback", "cancel", "none"] {
            let mut op = Operator::reading(voice);
            assert!(op.said.0.is_empty());
            assert_eq!(op.buffered.as_ref().unwrap().len(), 1);
            assert_eq!(
                op.machine.next_readout(),
                Some(&ReadoutWrite::Function("outer".into()))
            );
            match cut {
                "hold" | "rollback" => {
                    op.machine.handoff_hold();
                    if cut == "rollback" {
                        op.machine.handoff_resume();
                    }
                }
                "cancel" if voice == "gemini" => {
                    op.machine.withdraw_gemini_request("outer", at(1_010))
                }
                "cancel" if voice == "realtime" => {
                    op.machine.voice(
                        &json!({"type":"oracle_v2.realtime_input","item_id":null}),
                        &mut op.said,
                        at(1_010),
                    );
                }
                "cancel" => {
                    op.machine
                        .phone(r#"{"type":"oracle_v2.interrupt"}"#, &mut op.said, at(1_010));
                }
                _ => {}
            }
            let receipt = json!({"agent":"demo","status":"idle"});
            assert_eq!(op.step(Fed::Receipt(&receipt), 1_020), Step::Over);
            let other = Output::Hook(Hook::DelegationFinished("unrelated".into()));
            assert!(take_readout(&op.machine, &mut op.buffered, &other).is_none());
            let finish = op.said.0.pop().unwrap();
            assert!(matches!(&finish, Output::Hook(Hook::DelegationFinished(id)) if id == "outer"));
            let delivery = take_readout(&op.machine, &mut op.buffered, &finish);
            assert!(op.buffered.as_ref().unwrap().is_empty());
            let saved = op.machine.to_keep().unwrap();
            assert_eq!(saved["results_sent"], json!([]));
            assert_eq!(saved["relay_cursors"], json!({}));
            if cut == "none" {
                let (write, parts) = delivery.unwrap();
                assert_eq!(parts.len(), 2);
                assert!(
                    parts[0]["content"]
                        .as_str()
                        .unwrap()
                        .contains("The report is ready.")
                );
                assert!(parts[1]["content"].as_str().unwrap().contains("idle"));
                op.machine.readout_written(&write, at(1_021));
                assert_eq!(
                    op.machine.to_keep().unwrap()["results_sent"],
                    json!(["unread"])
                );
                assert!(tick(&mut op.machine, 7_000).is_empty());
            } else {
                assert!(delivery.is_none());
                assert!(op.said.0.iter().all(|o| !matches!(o, Output::Voice(v)
                    if v["content"].as_str().is_some_and(|s| s.contains("The report is ready.")))));
                op.machine.handoff_resume();
                let outputs = tick(&mut op.machine, 7_000);
                assert!(matches!(outputs.last(), Some(Output::Voice(v))
                    if v["content"].as_str().unwrap().contains("The report is ready.")));
            }
        }
    }
}

#[test]
fn an_ordinary_append_can_be_written_before_the_next_action_finishes() {
    let mut op = Operator::reading("ordinary");
    let output = op.said.0.pop().unwrap();
    let (write, _) = take_readout(&op.machine, &mut op.buffered, &output).unwrap();
    assert!(matches!(write, ReadoutWrite::Append(_)));
    op.machine.readout_written(&write, at(1_010));
    op.machine.handoff_hold();
    op.machine.handoff_resume();
    assert_eq!(
        op.step(Fed::Receipt(&json!({"status":"idle"})), 1_020),
        Step::Over
    );
    let saved = op.machine.to_keep().unwrap();
    assert_eq!(saved["results_sent"], json!(["unread"]));
    assert_eq!(saved["relay_cursors"]["unread"], 1);
    assert!(tick(&mut op.machine, 7_000).is_empty());
}

#[tokio::test]
async fn a_full_phone_queue_mid_cue_cannot_consume_the_readout() {
    let mut machine = open(&json!({"call_active_ms":0,"call_work":["unread"]}), 0);
    let (line, carrier) = Line::new();
    let sender = line.teller();
    for _ in 1..sender.max_capacity() {
        sender.try_send(Told::Text(String::new())).unwrap();
    }
    let mut outputs = tick(&mut machine, 1_000).into_iter();
    let Some(Output::Phone(cue)) = outputs.next() else {
        panic!("missing cue")
    };
    assert_eq!(cue["name"], "result");
    assert!(line.tell(Told::Text(cue.to_string())).await);
    let Some(Output::Phone(sound)) = outputs.next() else {
        panic!("missing cue audio")
    };
    assert_eq!(sound["type"], "session.output_audio.delta");
    let (_stop, mut stopped) = mpsc::unbounded_channel();
    let mut cue_write = std::pin::pin!(connected(&line, &mut stopped, async {
        line.tell(Told::Text(sound.to_string()))
            .await
            .then_some(())
            .ok_or(())
    }));
    assert!(cue_write.as_mut().now_or_never().is_none());
    drop(carrier);
    assert_eq!(cue_write.await, Err(Disconnected::Phone));
    assert!(matches!(outputs.next_back(), Some(Output::Voice(_))));
    machine.ends(at(21_000));
    let saved = machine.to_keep().unwrap();
    assert_eq!(saved["results_sent"], json!([]));
    assert_eq!(saved["relay_cursors"], json!({}));
    let mut resumed = open(&saved, 21_001);
    assert!(matches!(
        tick(&mut resumed, 22_000).last(),
        Some(Output::Voice(_))
    ));
}

#[test]
fn a_hold_queued_during_the_cue_wins_before_a_write_even_with_resume_waiting() {
    let mut machine = open(&json!({"call_active_ms":0,"call_work":["unread"]}), 0);
    let mut outputs = tick(&mut machine, 1_000);
    let append = outputs.pop().unwrap();
    let (write, _) = take_readout(&machine, &mut None, &append).unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    tx.send((ToCall::Mirror(json!({"state":"offered"})), None))
        .unwrap();
    tx.send((ToCall::Hold, None)).unwrap();
    tx.send((ToCall::Mirror(json!({"state":"preparing"})), None))
        .unwrap();
    tx.send((ToCall::Resume, None)).unwrap();
    let mut ordered = Vec::new();
    assert!(!readout_permitted(&mut rx, |(what, _)| {
        if matches!(what, ToCall::Hold) {
            machine.handoff_hold();
        }
        ordered.push(what);
    }));
    assert!(matches!(
        ordered.as_slice(),
        [ToCall::Mirror(_), ToCall::Hold]
    ));
    assert!(machine.held());
    assert!(machine.next_readout().is_none());
    assert!(!retain_after_hold(&append));
    assert!(matches!(rx.try_recv(), Ok((ToCall::Mirror(v), _)) if v["state"] == "preparing"));
    assert!(matches!(rx.try_recv(), Ok((ToCall::Resume, _))));
    machine.handoff_resume();
    machine.readout_written(&write, at(1_002));
    assert!(matches!(
        tick(&mut machine, 1_003).last(),
        Some(Output::Voice(_))
    ));
}

#[test]
fn an_already_gathered_function_can_still_be_held_before_the_finish_write() {
    let mut op = Operator::reading("realtime");
    let status = json!({"agent":"demo","status":"idle"});
    assert_eq!(op.step(Fed::Receipt(&status), 1_020), Step::Over);
    let hook = op.said.0.pop().unwrap();
    let (write, _) = take_readout(&op.machine, &mut op.buffered, &hook).unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    tx.send((ToCall::Hold, None)).unwrap();
    assert!(!readout_permitted(&mut rx, |_| op.machine.handoff_hold()));
    assert!(retain_after_hold(&hook));
    op.machine.readout_written(&write, at(1_021));
    let saved = op.machine.to_keep().unwrap();
    assert_eq!(saved["results_sent"], json!([]));
    assert_eq!(saved["relay_cursors"], json!({}));
}

#[test]
fn a_clean_close_revokes_the_write_before_the_phone_queue_disappears() {
    let (line, carrier) = Line::new();
    let (stop, mut stopped) = mpsc::unbounded_channel();
    assert_eq!(readout::readout_caller(&line, &mut stopped), Ok(()));
    carrier.heard.mark_clean_close();
    assert!(!line.disconnected());
    assert_eq!(
        readout::readout_caller(&line, &mut stopped),
        Err(Disconnected::Phone)
    );
    stop.send(()).unwrap();
    assert_eq!(
        readout::readout_caller(&line, &mut stopped),
        Err(Disconnected::Replaced)
    );
}

#[test]
fn a_correction_blocked_behind_the_cue_can_still_cancel_the_read_but_not_its_finish_hook() {
    for input in ["phone", "provider", "hold", "usage"] {
        let mut op = Operator::reading("realtime");
        assert_eq!(
            op.step(Fed::Receipt(&json!({"status":"idle"})), 1_020),
            Step::Over
        );
        let hook = op.said.0.pop().unwrap();
        let write = op.machine.next_readout().unwrap().clone();
        let wait = DeferredReadout::new(&op.machine, write.clone(), hook, std::iter::empty());
        match input {
            "phone" => {
                op.machine
                    .phone(r#"{"type":"oracle_v2.interrupt"}"#, &mut op.said, at(1_021));
            }
            "provider" => op.machine.voice(
                &json!({"type":"oracle_v2.realtime_input","item_id":"replacement"}),
                &mut op.said,
                at(1_021),
            ),
            "hold" => {
                op.machine.handoff_hold();
                op.machine.handoff_resume();
            }
            "usage" => op.machine.voice(
                &json!({"type":"session.usage.updated","usage":{}}),
                &mut op.said,
                at(1_021),
            ),
            _ => unreachable!(),
        }
        wait.resume(&mut op.machine, &mut op.said, &mut op.buffered);
        let hook = op.said.0.pop().unwrap();
        assert!(matches!(&hook, Output::Hook(Hook::DelegationFinished(id)) if id=="outer"));
        let receipt = take_readout(&op.machine, &mut op.buffered, &hook);
        assert_eq!(receipt.is_some(), input == "usage", "{input}");
        assert!(op.buffered.as_ref().unwrap().is_empty());
        op.machine.readout_written(&write, at(1_022));
        let saved = op.machine.to_keep().unwrap();
        assert_eq!(saved["results_sent"] == json!(["unread"]), input == "usage");
    }
}

#[test]
fn first_realtime_onset_and_commit_in_one_drain_revoke_an_unwritten_automatic_result() {
    for commit_during_drain in [false, true] {
        let mut machine = open(&json!({"call_active_ms":0,"call_work":["unread"]}), 0);
        machine.use_openai_realtime();
        let output = tick(&mut machine, 4_600).pop().unwrap();
        let revision = machine.revision();
        let write = machine.next_readout().unwrap().clone();
        let deferred = DeferredReadout::new(&machine, write.clone(), output, std::iter::empty());
        let mut said = Said::default();
        machine.voice(
            &json!({"type":"oracle_v2.realtime_input","item_id":null}),
            &mut said,
            at(4_610),
        );
        if commit_during_drain {
            machine.voice(
                &json!({"type":"oracle_v2.realtime_input","item_id":"new"}),
                &mut said,
                at(4_620),
            );
        }
        assert_eq!(machine.revision(), revision);
        let mut buffered = Some(Vec::new());
        deferred.resume(&mut machine, &mut said, &mut buffered);
        assert!(!said.0.iter().any(|o| matches!(o, Output::Voice(_))));
        machine.readout_written(&write, at(4_630));
        machine.handoff_hold();
        machine.handoff_resume();
        let retry = tick(&mut machine, 10_000).pop().unwrap();
        let (current, _) = take_readout(&machine, &mut buffered, &retry).unwrap();
        assert_ne!(write, current);
        machine.readout_written(&current, at(10_010));
        let stored = machine.to_keep().unwrap();
        assert_eq!(stored["results_sent"], json!(["unread"]));
        assert!(tick(&mut machine, 20_000).is_empty());
    }
}

/// A normal close can be observed before the line's sender disappears.
/// Script the two callback orders that can initiate work after a disk wait.
#[tokio::test]
async fn clean_close_during_admission_blocks_ordinary_and_eleven_tool_launch() {
    use futures_util::SinkExt;
    let place = crate::unkept::at_the_port::place("voice-close-admission");
    let mut app = place.app().await;
    let call = Call {
        binary_audio: false,
        by_a_tool: ByATool::default(),
        owner: "phone".into(),
        token: "socket".into(),
        thread_id: "thread".into(),
        key: None,
        asked: Asked {
            transcription_language: None,
            strategy: Strategy::Operator,
            contact: "demo".into(),
            direct_agent_id: None,
            thread_id: None,
            fresh: false,
            handoff: false,
            handoff_id: String::new(),
            vocabulary: None,
        },
    };
    let thread = with_memory(&app, |memory| {
        memory.open(
            &Opening {
                owner: &call.owner,
                contact: &call.asked.contact,
                thread_id: None,
                connection: &call.token,
                fresh: true,
                new_id: &call.thread_id,
            },
            app.clock.now_ms(),
        )
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(thread, call.thread_id);
    for (voice, typed) in [("ordinary", false), ("eleven", false), ("ordinary", true)] {
        for delegate in [false, true] {
            let peer = if typed {
                Some(super::operation_receipts::voice(&mut app).await)
            } else {
                None
            };
            let mut op = Operator::awaiting_answer(voice);
            let stop = json!({"output":[{"type":"function_call","name":"cancel_agent",
                "arguments":r#"{"agent":"demo"}"#}]});
            let fed = if delegate {
                let send = json!({"output":[{"type":"function_call","name":"delegate_to_agent",
                    "call_id":"handoff","arguments":r#"{"agent":"demo","request":"Check."}"#}]});
                assert!(matches!(op.step(Fed::Answer(&send), 1_004), Step::Write(_)));
                // The write of the immutable excerpt only begins after admission.
                let _ = op.machine.begun();
                Fed::Written("excerpt")
            } else {
                Fed::Answer(&stop)
            };
            let (came, mut returned) = mpsc::unbounded_channel();
            let mut session = Session {
                app: &app,
                call: &call,
                machine: op.machine,
                began: Instant::now(),
                said: op.said,
                buffered: op.buffered,
                route: Some(op.route),
                pending: None,
                check_input: false,
                doing: None,
                recorded: Recorded::default(),
                came,
                unkept: false,
                saving: None,
                looking: beside::Beside::default(),
                retired: RetiredInput::default(),
                mind: None,
            };
            let (mut line, mut carrier) = Line::new();
            let (_stop, mut stopped) = mpsc::unbounded_channel();
            {
                let busy = app.oracle.threads.lock().await;
                let mut admission = std::pin::pin!(session.apply(fed, &[]));
                assert!(admission.as_mut().now_or_never().is_none());
                if typed {
                    carrier
                        .heard
                        .said(Heard::Text(json!({"type":"session.close"}).to_string()))
                        .unwrap();
                } else {
                    carrier.heard.mark_clean_close();
                }
                drop(busy);
                admission.await;
            }
            assert!(!line.disconnected());
            assert!(matches!(
                &session.pending, Some(Pending::Launch { step: Step::Do { name, .. }, .. })
                    if name == if delegate { "delegate_to_agent" } else { "cancel_agent" }
            ));
            if let Some((mut upstream, mut socket)) = peer {
                // No transport close. Keep the application socket open
                // while the ordinary voice delays its end acknowledgement.
                let (_desk, notices) = mpsc::unbounded_channel();
                let (_idle, comes) = mpsc::unbounded_channel();
                let conversation = async {
                    let closing = socket.next().await.unwrap().unwrap();
                    let event: Value = serde_json::from_str(closing.to_text().unwrap()).unwrap();
                    assert_eq!(event, json!({"type":"session.close"}));
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    socket
                        .send(Message::text(r#"{"type":"session.closed"}"#))
                        .await
                        .unwrap();
                };
                let run = drive(
                    &mut session,
                    &mut line,
                    &mut upstream,
                    stopped,
                    comes,
                    notices,
                );
                let (ended, ()) = tokio::time::timeout(Duration::from_secs(5), async {
                    tokio::join!(run, conversation)
                })
                .await
                .unwrap();
                assert!(matches!(ended, Ok(Ending::VoiceGone)));
                assert!(session.machine.closed());
                assert!(session.pending.is_none());
                assert!(!session.machine.route_current("outer"));
                assert!(!line.disconnected());
                assert!(std::iter::from_fn(|| carrier.told.try_recv().ok()).any(
                    |message| matches!(message, Told::Text(text) if text.contains("session.closed"))
                ));
            } else {
                assert_eq!(
                    readout::readout_caller(&line, &mut stopped),
                    Err(Disconnected::Phone)
                );
            }
            assert!(session.doing.is_none());
            assert!(returned.try_recv().is_err());
        }
    }
}
