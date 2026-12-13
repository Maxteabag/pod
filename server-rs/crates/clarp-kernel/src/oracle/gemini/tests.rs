#![allow(clippy::unwrap_used)]

use super::*;
use crate::oracle::conversation::{Begin, Hook, Ids, Strategy, Thread, Wire};
use crate::oracle::routing::{Fed, Step};

fn at(ms: i64) -> Now {
    Now { ms, wall_ms: ms }
}

fn conversation() -> Conversation {
    let mut talk = Conversation::begin(
        Begin {
            provider_session: "call",
            principal: "phone",
            strategy: Strategy::DirectContact,
            contact: "demo",
            direct_prefix: "direct",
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
    talk.without_earcons();
    talk
}

fn proposal(ids: &[String], words: &str) -> Value {
    let functions: Vec<_> = ids
        .iter()
        .map(|id| json!({"id":id,"name":DELEGATE,"args":{"request":"untrusted summary"}}))
        .collect();
    json!({
        "toolCall":{"functionCalls":functions},
        "serverContent":{"inputTranscription":{"text":words}}
    })
}

struct Link {
    input: ManagedFunctions,
    voice: Gemini,
    replies: Vec<Value>,
}

impl Link {
    fn new() -> Self {
        let mut voice = Gemini::new("model".into(), "managed".into(), 0.);
        voice.send(&json!({"type":"session.start"}), 0.);
        let ack = json!({"setupComplete":{}, "podOracleReady":1});
        voice.message(&ack, 0., String::new);
        Self {
            input: ManagedFunctions::default(),
            voice,
            replies: Vec::new(),
        }
    }

    fn packet(&mut self, talk: &mut Conversation, mut frame: Value, ms: i64) {
        assert!(self.input.prepare(&mut frame, false).unwrap());
        let effects = self
            .voice
            .message(&frame, ms as f64 / 1_000., || ms.to_string());
        for effect in effects {
            let Effect::Event(event) = effect else {
                panic!("a proposal must wait for the finish hook");
            };
            talk.voice(&event, self, at(ms));
        }
        self.voice.withdraw_cancelled(talk, at(ms));
    }
}

impl Wire for Link {
    fn phone(&mut self, _: Value) {}

    fn voice(&mut self, event: Value) {
        for effect in self.voice.send(&event, 0.) {
            // The phone's independent stop instruction can still go out.
            assert_eq!(event["type"], "session.instructions.append");
            assert!(matches!(effect, Effect::Send(v)
                if v["clientContent"]["turnComplete"] == false
                    && !v.to_string().contains("withheld words")));
        }
    }

    fn hook(&mut self, hook: Hook) {
        match hook {
            Hook::LocalInterrupt => {
                self.voice.interrupt();
                self.voice.retire_input();
            }
            Hook::DelegationRouting(id) => self.voice.routing(&id),
            Hook::DelegationFinished(id) => {
                for effect in self.voice.finished(&id) {
                    let Effect::Send(reply) = effect else {
                        panic!("expected a function response");
                    };
                    self.replies.push(reply);
                }
            }
        }
    }
}

#[test]
fn interrupted_functions_leave_room_for_fresh_work() {
    // Exercise the gateway's full window in one packet and over many cuts.
    for width in [1, 16] {
        let mut link = Link::new();
        let mut talk = conversation();
        let quiet = Fed::Quiet {
            roster: &Value::Null,
            contact_there: true,
        };
        for start in (0_usize..16).step_by(width) {
            let ids: Vec<_> = (start..start + width).map(|n| format!("old-{n}")).collect();
            let ms = 2_000 * start as i64;
            link.packet(&mut talk, proposal(&ids, "Old request."), ms);
            let first = talk.next_wanted().unwrap();
            let mut active = talk.route(&first);
            assert_eq!(
                talk.route_step(&mut active, Fed::Begin, &[], &mut link, at(ms)),
                Step::Wait
            );
            link.voice(json!({"type":"session.commentary.append","content":"withheld words"}));
            talk.phone(r#"{"type":"oracle_v2.interrupt"}"#, &mut link, at(ms + 1));
            assert!(
                ids.iter()
                    .all(|id| !link.voice.request_current(id) && !talk.route_current(id))
            );

            // The Host can settle the IDs even before the quiet callback returns.
            let mut pending: BTreeSet<_> = ids.into_iter().collect();
            for _ in 0..width {
                let id = link.voice.next_abandoned().unwrap().to_owned();
                assert!(pending.remove(&id));
                link.hook(Hook::DelegationFinished(id.clone()));
                assert_eq!(
                    link.replies.pop().unwrap(),
                    json!({"toolResponse":{"functionResponses":[{
                        "id":id,"name":DELEGATE,"response":{"result":"","scheduling":"WHEN_IDLE"}
                    }]}})
                );
            }
            assert!(pending.is_empty() && link.voice.next_abandoned().is_none());
            let now = at(ms + 1_100);
            assert_eq!(
                talk.route_step(&mut active, quiet, &[], &mut link, now),
                Step::Over
            );
            while let Some(id) = talk.next_wanted() {
                let mut queued = talk.route(&id);
                assert_eq!(
                    talk.route_step(&mut queued, Fed::Begin, &[], &mut link, now),
                    Step::Over
                );
            }
            assert!(link.replies.is_empty() && talk.begun().is_empty());
        }

        link.packet(
            &mut talk,
            proposal(&["fresh".into()], "Fresh request."),
            33_000,
        );
        assert_eq!(talk.next_wanted().as_deref(), Some("fresh"));
        let mut route = talk.route("fresh");
        let receipt = crate::oracle::tools::handed("accepted", "fresh-operation", "demo");
        let mut feed = |fed| talk.route_step(&mut route, fed, &[], &mut link, at(34_100));
        assert_eq!(feed(Fed::Begin), Step::Wait);
        assert!(matches!(feed(quiet), Step::Write(_)));
        let Step::Do {
            name, arguments, ..
        } = feed(Fed::Written("file"))
        else {
            panic!("fresh request did not reach its contact");
        };
        assert_eq!(name, "investigate_with_oracle");
        let request = arguments["request"].as_str().unwrap();
        assert!(request.contains("Fresh request.") && !request.contains("Old request."));
        assert_eq!(feed(Fed::Receipt(&receipt)), Step::Over);
        assert_eq!(talk.begun().len(), 1);
        assert_eq!(talk.routing(), 0);
        assert!(talk.owned().contains("fresh-operation"));
        assert_eq!(link.replies.len(), 1);
        let response = &link.replies[0]["toolResponse"]["functionResponses"][0];
        assert_eq!(response["id"], "fresh");
        assert!(
            response["response"]["result"]
                .as_str()
                .unwrap()
                .contains("fresh-operation")
        );
    }
}

#[test]
fn a_cancellation_before_or_after_retirement_revokes_the_queued_reply() {
    let mut link = Link::new();
    let mut talk = conversation();
    let ids = [
        "answered".into(),
        "before".into(),
        "during".into(),
        "survivor".into(),
    ];
    link.packet(&mut talk, proposal(&ids, "Old request."), 1);
    let cancel = |id| json!({"toolCallCancellation":{"ids":[id,id]}});
    link.packet(&mut talk, cancel("before"), 2);
    link.voice.retire_input();
    link.voice.retire_input();
    // A cancellation may arrive while an earlier ID's write is in flight.
    assert_eq!(link.voice.next_abandoned(), Some("answered"));
    link.hook(Hook::DelegationFinished("answered".into()));
    assert_eq!(link.replies.len(), 1);
    link.replies.clear();
    let queued = link.voice.next_abandoned().unwrap().to_owned();
    assert_eq!(queued, "during");
    link.packet(&mut talk, cancel("during"), 3);
    link.hook(Hook::DelegationFinished(queued));
    link.hook(Hook::DelegationFinished("before".into()));
    assert!(link.replies.is_empty());
    assert_eq!(link.voice.next_abandoned(), Some("survivor"));
    link.hook(Hook::DelegationFinished("survivor".into()));
    assert_eq!(link.replies.len(), 1);
    assert_eq!(
        link.replies[0]["toolResponse"]["functionResponses"][0]["response"]["result"],
        ""
    );
    assert!(link.voice.next_abandoned().is_none());
}

#[test]
fn a_personal_interrupt_never_owes_a_gateway_response() {
    let mut voice = Gemini::new("model".into(), "personal".into(), 0.);
    voice.send(&json!({"type":"session.start"}), 0.);
    voice
        .personal_message(json!({"setupComplete":{}}), 0., true, String::new)
        .unwrap();
    let request = proposal(&["personal".into()], "Original.");
    voice
        .personal_message(request.clone(), 1., true, String::new)
        .unwrap();
    assert!(voice.request_current("personal"));
    voice.interrupt();
    voice.retire_input();
    assert!(voice.next_abandoned().is_none() && voice.finished("personal").is_empty());
    assert!(
        voice
            .personal_message(request, 2., true, String::new)
            .unwrap()
            .is_empty()
    );
}
