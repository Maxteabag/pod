//! Check the whole router reply before even its first action is admitted.

use super::*;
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
