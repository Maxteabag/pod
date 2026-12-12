//! Exercise validated Gemini packets, routing callbacks, and the resulting
//! provider responses together. Managed calls enter after gateway validation.
#![allow(clippy::unwrap_used)]

use clarp_kernel::oracle::conversation::{
    Begin, Conversation, Hook, Ids, Now, Strategy, Thread, Wire,
};
use clarp_kernel::oracle::gemini::{Effect, Gemini};
use clarp_kernel::oracle::routing::{self, Fed, Route, Step};
use serde_json::{Value, json};

#[path = "oracle_cancel_span/operator.rs"]
mod operator;

#[derive(Clone, Copy, PartialEq)]
enum Path {
    Personal,
    Operator,
    Managed,
}

const PATHS: [Path; 3] = [Path::Personal, Path::Operator, Path::Managed];

struct Link {
    voice: Gemini,
    finished: Vec<String>,
    responses: Vec<Value>,
    phone: Vec<Value>,
    appends: Vec<Value>,
}

impl Wire for Link {
    fn phone(&mut self, event: Value) {
        self.phone.push(event);
    }

    fn voice(&mut self, event: Value) {
        // Context during routing is collected for the function response.
        assert!(self.voice.send(&event, 0.).is_empty());
        self.appends.push(event);
    }

    fn hook(&mut self, hook: Hook) {
        match hook {
            Hook::LocalInterrupt => self.voice.interrupt(),
            Hook::DelegationRouting(id) => self.voice.routing(&id),
            Hook::DelegationFinished(id) => {
                for effect in self.voice.finished(&id) {
                    let Effect::Send(frame) = effect else {
                        panic!("unexpected effect {effect:?}");
                    };
                    let replies = frame["toolResponse"]["functionResponses"]
                        .as_array()
                        .unwrap();
                    assert_eq!(replies.len(), 1);
                    assert_eq!(replies[0]["id"], id);
                    assert_eq!(replies[0]["name"], "delegate_to_agent");
                    assert_eq!(replies[0]["response"]["scheduling"], "WHEN_IDLE");
                    self.responses.push(replies[0].clone());
                }
                self.finished.push(id);
            }
        }
    }
}

struct Call {
    path: Path,
    talk: Conversation,
    link: Link,
    ms: i64,
}

impl Call {
    fn open(path: Path, contact: &str) -> Self {
        let mut talk = Conversation::begin(
            Begin {
                provider_session: "call",
                principal: "phone",
                strategy: if path == Path::Operator {
                    Strategy::Operator
                } else {
                    Strategy::DirectContact
                },
                contact,
                direct_prefix: "test",
                ids: Ids::new("test-"),
                thread: Thread {
                    thread_id: "thread",
                    saved: &Value::Null,
                    work: &[],
                    contexts: &[],
                    told: &[],
                },
            },
            0,
        );
        talk.use_gemini();
        let mut voice = Gemini::new("model".into(), "voice".into(), 0.);
        voice.send(&json!({"type":"session.start"}), 0.);
        let mut call = Self {
            path,
            talk,
            ms: 0,
            link: Link {
                voice,
                finished: Vec::new(),
                responses: Vec::new(),
                phone: Vec::new(),
                appends: Vec::new(),
            },
        };
        call.packet(if path == Path::Managed {
            json!({"setupComplete":{}, "podOracleReady":1})
        } else {
            json!({"setupComplete":{}})
        });
        assert!(call.link.voice.began);
        call
    }

    fn now(&mut self) -> Now {
        self.ms += 1;
        Now {
            ms: self.ms,
            wall_ms: self.ms,
        }
    }

    fn packet(&mut self, packet: Value) {
        let now = self.now();
        let at = now.ms as f64 / 1000.;
        let mut n = 0;
        let id = || {
            n += 1;
            format!("{}-{n}", now.ms)
        };
        let voice = &mut self.link.voice;
        let effects = if self.path == Path::Managed {
            voice.message(&packet, at, id)
        } else {
            voice.personal_message(packet, at, true, id).unwrap()
        };
        for effect in effects {
            let Effect::Event(event) = effect else {
                panic!("unexpected effect {effect:?}");
            };
            self.talk.voice(&event, &mut self.link, now);
        }
        self.link.voice.withdraw_cancelled(&mut self.talk, now);
    }

    fn words(&mut self, text: &str) {
        self.packet(json!({"serverContent":{"inputTranscription":{"text":text}}}));
    }

    fn function(&mut self, id: &str) {
        self.packet(json!({"toolCall":{"functionCalls":[{
            "name":"delegate_to_agent","id":id,"args":{"request":"Untrusted summary"}
        }]}}));
    }

    fn cancel(&mut self, ids: &[&str]) {
        self.packet(json!({"toolCallCancellation":{"ids":ids}}));
    }

    fn feed(&mut self, route: &mut Route, fed: Fed<'_>) -> Step {
        let now = self.now();
        self.talk.route_step(route, fed, &[], &mut self.link, now)
    }

    fn start(&mut self, id: &str, expected: Step) -> Route {
        assert_eq!(self.talk.next_wanted().as_deref(), Some(id));
        let mut route = self.talk.route(id);
        assert_eq!(self.feed(&mut route, Fed::Begin), expected);
        route
    }

    fn quiet(&mut self, route: &mut Route) -> Step {
        self.ms = self.ms.max(self.talk.quiet_at());
        self.feed(
            route,
            Fed::Quiet {
                roster: &Value::Null,
                contact_there: true,
            },
        )
    }

    fn only_current(&mut self, id: &str, text: &str) {
        assert!(self.link.voice.request_current(id));
        let mut route = self.start(id, Step::Wait);
        match self.quiet(&mut route) {
            Step::Ask(question) if self.path == Path::Operator => {
                let body = routing::request(&question);
                let input: Value = serde_json::from_str(body["input"].as_str().unwrap()).unwrap();
                let current = input["current_user_requests"].as_array().unwrap();
                assert_eq!(current.len(), 1);
                assert_eq!(current[0]["text"], text);
            }
            Step::Write(file) if self.path != Path::Operator => {
                assert_eq!(file["handoff_binding"]["delegation_id"], id);
                let summary = file["router_summary"].as_str().unwrap();
                assert_eq!(
                    summary
                        .split_once("Current user message, verbatim:\n")
                        .unwrap()
                        .1,
                    text
                );
                let Step::Do { arguments, .. } = self.feed(&mut route, Fed::Written("file")) else {
                    panic!("fresh handoff was lost");
                };
                assert!(arguments["request"].as_str().unwrap().starts_with(summary));
            }
            other => panic!("unexpected routing step {other:?}"),
        }
    }
}

#[test]
fn cancelling_a_queued_function_retires_the_older_candidate_and_asks_once() {
    for path in PATHS {
        for shared in [false, true] {
            let mut call = Call::open(path, "demo");
            call.words("Do not ");
            call.function("x");
            let mut x = call.start("x", Step::Wait);
            if !shared {
                call.words("archive the report.");
            }
            call.function("y");
            call.cancel(&["y", "y"]);
            call.cancel(&["y", "unknown"]);
            for id in ["x", "y"] {
                assert!(!call.talk.route_current(id));
                assert!(!call.link.voice.request_current(id));
            }
            assert_eq!(call.quiet(&mut x), Step::Over);
            call.start("y", Step::Over);
            assert_eq!(call.talk.routing(), 0);
            assert!(call.talk.begun().is_empty());
            assert_eq!(call.link.finished, ["x", "y"]);
            assert_eq!(call.link.responses.len(), 1);
            assert_eq!(call.link.responses[0]["id"], "x");
            let result = call.link.responses[0]["response"]["result"]
                .as_str()
                .unwrap();
            assert!(result.contains("restate"));
            assert!(!result.contains("Sent to the Host"));
            call.words("Only read the notes.");
            call.function("fresh");
            call.only_current("fresh", "Only read the notes.");
        }
    }
}

#[test]
fn cancelling_the_active_function_preserves_a_newer_request_in_the_same_fragment() {
    for path in PATHS {
        let mut call = Call::open(path, "demo");
        call.words("Arkivér nå.");
        call.function("x");
        let mut x = call.start("x", Step::Wait);
        call.words("Vent litt.");
        call.function("y");
        call.cancel(&["x"]);
        assert_eq!(call.quiet(&mut x), Step::Over);
        assert!(call.link.responses.is_empty());
        assert_eq!(call.talk.fragments().len(), 1);
        assert_eq!(call.talk.routed_revision(), 1);
        call.only_current("y", "Vent litt.");
    }
}

#[test]
fn multiple_pending_functions_for_one_span_do_not_each_ask_for_a_repeat() {
    let mut call = Call::open(Path::Personal, "demo");
    call.words("Check the report.");
    for id in ["x", "y", "z"] {
        call.function(id);
    }
    call.cancel(&["y"]);
    for id in ["x", "y", "z"] {
        call.start(id, Step::Over);
    }
    assert_eq!(call.link.responses.len(), 2);
    assert_eq!(call.link.responses[0]["id"], "x");
    assert_eq!(call.link.responses[1]["id"], "z");
    let all = json!(call.link.responses).to_string();
    assert_eq!(all.matches("restate").count(), 1);
    assert!(!all.contains("Sent to the Host"));
}

#[test]
fn a_later_correction_survives_a_queued_withdrawal_without_a_spurious_question() {
    for path in PATHS {
        for correction in ["before", "with", "after"] {
            let mut call = Call::open(path, "demo");
            call.words("Draft ");
            call.function("x");
            let mut x = call.start("x", Step::Wait);
            call.words("a proposal.");
            call.function("y");
            if correction == "with" {
                call.packet(json!({
                    "toolCallCancellation":{"ids":["y"]},
                    "serverContent":{"inputTranscription":{"text":"Only proofread."}}
                }));
                call.function("z");
            } else {
                if correction == "after" {
                    call.cancel(&["y"]);
                }
                call.words("Only proofread.");
                call.function("z");
                if correction == "before" {
                    call.cancel(&["y"]);
                }
            }
            assert_eq!(call.quiet(&mut x), Step::Over);
            call.start("y", Step::Over);
            assert_eq!(call.link.responses.len(), 1);
            assert!(!call.link.responses[0].to_string().contains("restate"));
            assert_eq!(call.talk.routed_revision(), 2);
            call.only_current("z", "Only proofread.");
        }
    }
}

#[test]
fn a_replacement_handshake_can_withdraw_multiple_queued_ids_before_an_operator_answer() {
    let mut call = Call::open(Path::Operator, "demo");
    call.words("Check ");
    call.function("x");
    let mut x = call.start("x", Step::Wait);
    call.words("demo.");
    call.function("y");
    call.words("Stop demo.");
    call.function("z");
    assert!(matches!(call.quiet(&mut x), Step::Ask(_)));
    call.packet(json!({"sessionResumptionUpdate":{"resumable":true,"newHandle":"next"}}));
    assert!(call.link.voice.resume_setup().is_some());
    let cancel = json!({"toolCallCancellation":{"ids":["z","y"]}});
    assert!(!call.link.voice.accept_setup(&cancel).unwrap());
    let ack = json!({"setupComplete":{}});
    assert!(call.link.voice.accept_setup(&ack).unwrap());
    call.link.voice.resumed("connection_lost");
    call.packet(ack);
    assert_eq!(call.talk.routed_revision(), 3);
    let answer = json!({"output":[{"type":"function_call","name":"cancel_agent",
        "arguments":r#"{"agent":"demo"}"#}]});
    assert_eq!(call.feed(&mut x, Fed::Answer(&answer)), Step::Over);
    call.start("y", Step::Over);
    call.start("z", Step::Over);
    assert!(call.talk.begun().is_empty());
    assert_eq!(call.link.responses.len(), 1);
    assert_eq!(call.link.responses[0]["id"], "x");
}

#[test]
fn a_late_operator_answer_cannot_act_on_a_newer_correction() {
    let mut call = Call::open(Path::Operator, "demo");
    call.words("Stop demo.");
    call.function("x");
    let mut x = call.start("x", Step::Wait);
    assert!(matches!(call.quiet(&mut x), Step::Ask(_)));
    call.words("Only check the status.");
    call.function("y");
    call.cancel(&["x"]);
    let stale = json!({"output":[{"type":"function_call","name":"cancel_agent",
        "arguments":r#"{"agent":"demo"}"#}]});
    assert_eq!(call.feed(&mut x, Fed::Answer(&stale)), Step::Over);
    assert!(call.talk.begun().is_empty() && call.link.responses.is_empty());
    call.only_current("y", "Only check the status.");
}

#[test]
fn admission_binds_the_longer_sentence_but_a_late_receipt_still_belongs_to_the_call() {
    for cancelled in ["x", "y"] {
        for launched in [false, true] {
            let mut call = Call::open(Path::Personal, "demo");
            call.words("Check ");
            call.function("x");
            let mut x = call.start("x", Step::Wait);
            call.words("the report.");
            call.function("y");
            assert!(matches!(call.quiet(&mut x), Step::Write(_)));
            assert_eq!(call.talk.begun()[0].revision, 2);
            if launched {
                assert!(matches!(
                    call.feed(&mut x, Fed::Written("file")),
                    Step::Do { .. }
                ));
            }
            call.cancel(&[cancelled]);
            assert_eq!(call.talk.routed_revision(), 2);
            assert!(!call.talk.route_current("x") && !call.talk.route_current("y"));
            let receipt = json!({"status":"accepted","operation_id":"kept"});
            let next = if launched {
                Fed::Receipt(&receipt)
            } else {
                Fed::Written("file")
            };
            assert_eq!(call.feed(&mut x, next), Step::Over);
            call.start("y", Step::Over);
            assert_eq!(call.talk.owned().contains("kept"), launched);
            assert!(call.talk.begun().is_empty());
            assert!(call.link.appends.is_empty());
            assert_eq!(call.link.responses.len(), 1);
            assert_ne!(call.link.responses[0]["id"], cancelled);
        }
    }
}

#[test]
fn a_managed_direct_receipt_keeps_the_launch_without_answering_a_cancelled_function() {
    for cancelled in [false, true] {
        let mut call = Call::open(Path::Managed, "demo");
        call.words("Check the report.");
        call.function("direct");
        let mut route = call.start("direct", Step::Wait);
        assert!(matches!(call.quiet(&mut route), Step::Write(_)));
        assert!(matches!(
            call.feed(&mut route, Fed::Written("file")),
            Step::Do { name, .. } if name == "investigate_with_oracle"
        ));
        if cancelled {
            call.cancel(&["direct"]);
        }
        let receipt = clarp_kernel::oracle::tools::handed("accepted", "kept", "demo");
        assert_eq!(call.feed(&mut route, Fed::Receipt(&receipt)), Step::Over);
        assert_eq!(call.talk.to_keep().unwrap()["call_work"], json!(["kept"]));
        assert_eq!(call.link.finished, ["direct"]);
        assert_eq!(call.link.responses.len(), usize::from(!cancelled));
        if !cancelled {
            let body = call.link.responses[0]["response"]["result"]
                .as_str()
                .unwrap();
            assert!(body.contains("Work admission only"));
            assert!(body.contains("accepted") && body.contains("kept"));
        }
    }
}
