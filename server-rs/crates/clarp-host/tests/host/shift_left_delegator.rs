use super::bound_privacy::{bound_agent, own_home};
use super::*;

#[test]
fn shift_left_delegator_routes_clarifies_ignores_and_never_runs_recall() {
    let place = Place::new("shift-left-delegator");
    let codex = place.root.join("codex");
    let asked = place.root.join("asked");
    let stall_recall = place.root.join("recall-stall");
    program(&codex, super::bound_privacy::CODEX);
    // If the Host ever invokes `recall`, this script sleeps 60s and fails the test.
    program(&stall_recall, "#!/bin/sh\nsleep 60\nexit 1\n");

    let model = place.root.join("claude-delegator");
    program(
        &model,
        &format!(
            r#"#!/usr/bin/env python3
import sys, json
if sys.argv[1:] == ["auth", "status"]:
    print(json.dumps(dict(loggedIn=True)))
    raise SystemExit(0)
import json, sys
question = sys.stdin.read()
_, payload = question.split("INPUT:\n", 1)
packet, _ = json.JSONDecoder().raw_decode(payload.lstrip())
with open({asked:?}, "a") as f:
    print(json.dumps({{"argv": sys.argv[1:], "packet": packet}}), file=f)
utterance = packet["utterance"]
agents = packet["agents"]
if "Shakespeare" in utterance:
    target = next((a["session"] for a in agents if a["name"] == "Shakespeare"), None)
    out = {{"action": "route", "target_session": target, "reason": "Matches Shakespeare", "clarify_question": None}}
elif "Hmm" == utterance.strip():
    out = {{"action": "ignore", "target_session": None, "reason": "Non-addressable noise", "clarify_question": None}}
else:
    out = {{"action": "clarify", "target_session": None, "reason": "Ambiguous request", "clarify_question": "Which agent should take this?"}}
print(json.dumps(out))
"#,
            asked = asked.to_str().unwrap()
        ),
    );

    let host = place.start_in(
        "delegator-owner",
        &[],
        &[
            ("CLARP_CODEX_PROGRAM", codex.to_str().unwrap()),
            ("CLARP_CLAUDE_PROGRAM", model.to_str().unwrap()),
            ("CLARP_DELEGATOR_RECALL", "1"),
            ("CLARP_RECALL_BIN", stall_recall.to_str().unwrap()),
        ],
    );

    let shakespeare = host.new_agent("Shakespeare");
    let ben = host.new_agent("Ben");
    let private_home = own_home(&place, "bound-delegator-home");
    let private = bound_agent(&host, "Private", &private_home);
    host.send(&private, "SecretBoundTranscriptLine", "priv1");
    wait_for("bound reply", || host.state(&private) == "done");

    host.send(&shakespeare, "Read Sun and Steel with me", "sh1");
    wait_for("shakespeare reply", || host.state(&shakespeare) == "done");

    // Disabled by default: returns disabled without calling model.
    let (status, off) = host.ask(
        "POST",
        "/orchestrator/route-delegation",
        Some(&json!({"session": ben, "text": "Give Shakespeare a voice", "hands_free": true})),
    );
    assert_eq!(status, 200, "{off}");
    assert_eq!(off["orchestrator"]["action"], "disabled");

    // The owner's model is the one asked, a small one too: the Host puts no other in its place.
    let (status, set) = host.ask(
        "POST",
        "/orchestrator/settings",
        Some(&json!({"enabled": true, "provider": "claude", "model": "claude-3-5-haiku"})),
    );
    assert_eq!(status, 200, "{set}");

    // 1. Route cleanly to Shakespeare (zero recall stall!).
    let (status, routed) = host.ask(
        "POST",
        "/orchestrator/route-delegation",
        Some(&json!({"session": ben, "text": "Give Shakespeare a voice that sounds like Shakespeare", "hands_free": true})),
    );
    assert_eq!(status, 200, "{routed}");
    assert_eq!(routed["orchestrator"]["action"], "route", "{routed}");
    assert_eq!(routed["session"], shakespeare);
    wait_for("routed turn settles", || host.state(&shakespeare) == "done");

    // 2. Ignore non-addressable noise.
    let (status, ignored) = host.ask(
        "POST",
        "/orchestrator/route-delegation",
        Some(&json!({"session": ben, "text": "Hmm", "hands_free": true})),
    );
    assert_eq!(status, 200, "{ignored}");
    assert_eq!(ignored["orchestrator"]["action"], "ignored", "{ignored}");
    assert_eq!(ignored["session"], "");

    // 3. Clarify genuinely ambiguous request.
    let (status, clarified) = host.ask(
        "POST",
        "/orchestrator/route-delegation",
        Some(&json!({"session": ben, "text": "Can you check the status?", "hands_free": true})),
    );
    assert_eq!(status, 200, "{clarified}");
    assert_eq!(
        clarified["orchestrator"]["action"], "clarify",
        "{clarified}"
    );
    assert_eq!(clarified["session"], "");

    // The owner's model was asked each time, bound transcripts were NEVER leaked,
    // and recent_decisions / ignored_decisions are served cleanly on /orchestrator/settings.
    let recorded: Vec<Value> = std::fs::read_to_string(&asked)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(recorded.len(), 3, "{recorded:?}");
    for call in &recorded {
        let argv = call["argv"].to_string();
        assert!(argv.contains("claude-3-5-haiku"), "{argv}");
        assert!(
            !call["packet"]
                .to_string()
                .contains("SecretBoundTranscriptLine"),
            "bound agent transcript leaked into delegator packet"
        );
    }

    let settings = host.get("/orchestrator/settings");
    assert_eq!(settings["recent_decisions"].as_array().unwrap().len(), 3);
    assert_eq!(settings["ignored_decisions"].as_array().unwrap().len(), 1);
}
