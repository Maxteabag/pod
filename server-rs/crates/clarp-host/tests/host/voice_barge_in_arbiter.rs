//! HTTP integration tests for `POST /voice/barge-in-arbiter` (feature `voice_barge_in_arbiter`,
//! Rust Host contract 288): all 4 actions, OpenAI strict-mode JSON schema validation, empty-
//! utterance fast path, frontier model inheritance, full-device auth, and `bound_privacy`.

use super::*;

/// A stand-in `codex` CLI for `Backend::reads`: verifies read-only flags, validates the
/// `--output-schema` file against OpenAI strict-mode rules, logs each invocation (model +
/// utterance) to `CLARP_ARBITER_LOG`, and returns deterministic JSON verdicts covering all
/// four barge-in actions.
const ARBITER_CODEX: &str = r#"#!/usr/bin/env python3
import sys
if sys.argv[1:] == ["login", "status"]:
    raise SystemExit(0)
import json
import os
from pathlib import Path
import sys

args = sys.argv[1:]
assert args[:1] == ["exec"], f"expected codex exec, got {args}"
assert "--ignore-user-config" in args, args
assert "--ephemeral" in args, args
assert "--sandbox" in args and args[args.index("--sandbox") + 1] == "read-only", args
assert "mcp_servers={}" in args, args

schema_path = Path(args[args.index("--output-schema") + 1])
schema = json.loads(schema_path.read_text())
assert schema["type"] == "object", schema
assert schema["additionalProperties"] is False, schema
props = schema["properties"]
assert set(schema["required"]) == set(props.keys()), schema
assert props["aside_ack"]["type"] == ["string", "null"], schema

model = ""
if "--model" in args:
    model = args[args.index("--model") + 1]

stdin_text = sys.stdin.read()
marker = stdin_text.find("{")
payload = json.loads(stdin_text[marker:]) if marker >= 0 else {}
utterance = payload.get("user_utterance", "")

log_path = "__LOG_PATH__"
if log_path:
    with open(log_path, "a", encoding="utf-8") as fh:
        fh.write(json.dumps({"model": model, "utterance": utterance}) + "\n")

low = utterance.lower()
if "aside" in low or "floating call pill" in low:
    verdict = {
        "action": "acknowledge_aside_and_continue",
        "aside_ack": "Got it, noted floating call pill.",
        "reason": "User added a quick side-note and asked to continue.",
    }
elif "skjønner" in low or "keep going" in low:
    verdict = {
        "action": "resume_seamlessly",
        "aside_ack": None,
        "reason": "User gave a backchannel encouraging continuation.",
    }
elif "thanks for watching" in low:
    verdict = {
        "action": "ignore_noise_and_resume",
        "aside_ack": None,
        "reason": "Background TV bleed unrelated to the active call.",
    }
else:
    verdict = {
        "action": "discard_and_pivot",
        "aside_ack": None,
        "reason": "User asked a new direct question requiring an immediate pivot.",
    }

print(json.dumps({"type": "thread.started", "thread_id": "00000000-0000-7000-8000-000000000288"}), flush=True)
print(json.dumps({"type": "turn.started"}), flush=True)
print(json.dumps({"type": "item.completed", "item": {
    "id": "item_0",
    "type": "agent_message",
    "text": json.dumps(verdict),
}}), flush=True)
print(json.dumps({"type": "turn.completed", "usage": {"input_tokens": 10, "output_tokens": 12}}), flush=True)
"#;

#[test]
fn voice_barge_in_arbiter_covers_all_four_actions_fast_path_and_model_inheritance() {
    let place = Place::new("voice-barge-in-arbiter");
    let codex = place.root.join("codex");
    let log_file = place.root.join("arbiter-calls.jsonl");
    program(
        &codex,
        &ARBITER_CODEX.replace("__LOG_PATH__", log_file.to_str().unwrap()),
    );
    let host = place.start_in(
        "admin-bargein-token",
        &[],
        &[("CLARP_CODEX_PROGRAM", codex.to_str().unwrap())],
    );

    // Contract >= 288 and feature flag advertisement.
    let info = host.get("/server-info");
    assert!(
        info["contract"]["host"].as_u64().unwrap_or(0) >= 288,
        "{info}"
    );
    assert_eq!(
        info["contract"]["features"]["voice_barge_in_arbiter"], 288,
        "{info}"
    );

    // 1. Empty & whitespace-only utterances take the sub-millisecond fast path without calling any model.
    for empty in ["", "   \n\t  "] {
        let (status, answer) = host.ask(
            "POST",
            "/voice/barge-in-arbiter",
            Some(&json!({
                "interrupted_clip_text": "There were two advisories overnight.",
                "spoken_ratio": 0.5,
                "user_utterance": empty,
                "in_active_call": true,
                "locale": "nb-NO"
            })),
        );
        assert_eq!(status, 200, "{answer}");
        assert_eq!(answer["action"], "ignore_noise_and_resume", "{answer}");
        assert!(answer["aside_ack"].is_null(), "{answer}");
        assert_eq!(answer["model"], "fast-path", "{answer}");
        assert!(
            answer["elapsed_ms"].as_u64().unwrap() < 200,
            "fast path must stay sub-200ms even on loaded CI: {answer}"
        );
    }
    assert!(
        !log_file.exists(),
        "empty-utterance fast path must never spawn a model process"
    );

    // 2. Session frontier model inheritance across all 4 arbiter actions.
    let made = host.post(
        "/agents",
        json!({
            "name": "BargeAgent",
            "backend": "codex",
            "model": "gpt-5.4",
            "effort": "high"
        }),
    );
    let session = made["session"].as_str().unwrap().to_string();

    let cases = [
        (
            "Hold on, why aren't you discarding the old clip?",
            "discard_and_pivot",
            None,
        ),
        ("Ja, skjønner.", "resume_seamlessly", None),
        (
            "Also add a floating call pill — anyway keep explaining the lab.",
            "acknowledge_aside_and_continue",
            Some("Got it, noted floating call pill."),
        ),
        ("Thanks for watching", "ignore_noise_and_resume", None),
    ];

    for (utterance, expected_action, expected_aside) in cases {
        let (status, answer) = host.ask(
            "POST",
            "/voice/barge-in-arbiter",
            Some(&json!({
                "session": session,
                "interrupted_clip_text": "Step one is snapshots on the build server so we can roll back quickly.",
                "spoken_ratio": 0.45,
                "queued_clips": ["And step two is running the soak test."],
                "user_utterance": utterance,
                "in_active_call": true,
                "locale": "nb-NO"
            })),
        );
        assert_eq!(status, 200, "utterance={utterance}: {answer}");
        assert_eq!(answer["action"], expected_action, "{answer}");
        match expected_aside {
            Some(text) => assert_eq!(answer["aside_ack"], text, "{answer}"),
            None => assert!(answer["aside_ack"].is_null(), "{answer}"),
        }
        assert!(
            !answer["reason"].as_str().unwrap_or("").is_empty(),
            "{answer}"
        );
        assert_eq!(answer["model"], "gpt-5.4", "{answer}");
        assert!(answer["elapsed_ms"].is_u64(), "{answer}");
    }

    // 3. Host-level janitor defaults inheritance when no session is specified.
    let (patch_status, patched) = host.ask(
        "PATCH",
        "/janitors/defaults",
        Some(&json!({
            "backend": "codex",
            "model": "gpt-5.4-frontier",
            "effort": "medium"
        })),
    );
    assert_eq!(patch_status, 200, "{patched}");
    let (status, from_defaults) = host.ask(
        "POST",
        "/voice/barge-in-arbiter",
        Some(&json!({
            "interrupted_clip_text": "Uploading build 418 now.",
            "user_utterance": "Wait, cancel the upload."
        })),
    );
    assert_eq!(status, 200, "{from_defaults}");
    assert_eq!(
        from_defaults["action"], "discard_and_pivot",
        "{from_defaults}"
    );
    assert_eq!(
        from_defaults["model"], "gpt-5.4-frontier",
        "{from_defaults}"
    );

    let calls: Vec<Value> = std::fs::read_to_string(&log_file)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(calls.len(), 5, "{calls:?}");
    assert_eq!(calls[0]["model"], "gpt-5.4");
    assert_eq!(calls[4]["model"], "gpt-5.4-frontier");
}

#[test]
fn voice_barge_in_arbiter_enforces_full_device_scope_and_bound_privacy() {
    let place = Place::new("voice-barge-in-arbiter-privacy");
    let codex = place.root.join("codex");
    program(&codex, &ARBITER_CODEX.replace("__LOG_PATH__", ""));
    let host = place.start_in(
        "admin-bargein-privacy-token",
        &[],
        &[("CLARP_CODEX_PROGRAM", codex.to_str().unwrap())],
    );

    let (full_token, _) = pair(&host, "PhoneFull", "full");
    let (limited_token, _) = pair(&host, "WatchLimited", "limited");

    let body = json!({
        "interrupted_clip_text": "Walking through the rollout plan.",
        "user_utterance": ""
    });

    // Full-scope paired device is allowed.
    let (status, answer) = host.ask_as(&full_token, "POST", "/voice/barge-in-arbiter", Some(&body));
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["action"], "ignore_noise_and_resume", "{answer}");

    // Limited-scope paired device is refused with 403 full device access required.
    let (status, refused) = host.ask_as(
        &limited_token,
        "POST",
        "/voice/barge-in-arbiter",
        Some(&body),
    );
    assert_eq!(status, 403, "{refused}");
    assert_eq!(refused["error"], "full device access required", "{refused}");

    // Bound privacy: an unpermitted free agent cannot invoke the arbiter against a bound agent's session.
    let ada_home = bound_privacy::own_home(&place, "ada-home");
    let ada = bound_privacy::bound_agent(&host, "Ada", &ada_home);
    let ben = host.post("/agents", json!({ "name": "Ben", "backend": "scripted" }))["session"]
        .as_str()
        .unwrap()
        .to_string();
    let ben_id = bound_privacy::agent_id(&host, &ben);
    let ben_turn = bound_privacy::first_turn_token(&place, &ben_id);

    let payload = serde_json::to_vec(&json!({
        "session": ada,
        "interrupted_clip_text": "Confidential summary.",
        "user_utterance": "Wait, stop."
    }))
    .unwrap();
    let answered = fetch(
        &host,
        &host.token,
        "POST",
        "/voice/barge-in-arbiter",
        &[
            ("Content-Type", "application/json"),
            ("X-Clarp-Turn", &ben_turn),
        ],
        &payload,
    );
    let said: Value = serde_json::from_slice(&answered.body).unwrap_or(Value::Null);
    assert_eq!(answered.status, 403, "{said}");
    assert_eq!(said["error"], "bound_conversation", "{said}");

    // The owner may ask, and no model is shown the words: the agent itself is given them.
    let asked: Value = serde_json::from_slice(&payload).unwrap();
    let answer = host.post("/voice/barge-in-arbiter", asked);
    assert_eq!(answer["action"], "discard_and_pivot", "{answer}");
    assert_eq!(answer["model"], "fast-path", "{answer}");
}

#[test]
fn barge_in_can_read_past_a_preview_only_in_the_active_chat() {
    let place = Place::new("arbiter-history");
    let codex = place.root.join("codex");
    program(
        &codex,
        r#"#!/usr/bin/env python3
import sys
if sys.argv[1:] == ["login", "status"]:
    raise SystemExit(0)
import sys,json
data=json.loads(sys.stdin.read().split("INPUT:\n",1)[1])
assert "unrelated-secret" not in str(data)
assert "two routes" in str(data["recent"])
if "history" not in data:
    assert "hidden-ending" not in str(data["recent"])
    read="elsewhere" if data["user_utterance"]=="wrong chat" else "route"
else:
    assert "hidden-ending" in str(data["history"])
    read=None
answer=dict(action="discard_and_pivot",aside_ack=None,reason="correction",read_more=read)
print(json.dumps(dict(type="item.completed",item=dict(type="agent_message",text=json.dumps(answer)))))
"#,
    );
    let host = place.start_in(
        "context-test",
        &[],
        &[("CLARP_CODEX_PROGRAM", codex.to_str().unwrap())],
    );
    assert_eq!(
        host.ask(
            "PATCH",
            "/janitors/defaults",
            Some(&json!({"fast":{"backend":"codex"}}))
        )
        .0,
        200
    );
    for (name, words) in [
        (
            "route",
            format!("two routes {} hidden-ending", "x".repeat(1500)),
        ),
        ("elsewhere", "unrelated-secret".into()),
    ] {
        host.post(
            "/agents",
            json!({"name":name,"session":name,"backend":"scripted"}),
        );
        host.send(name, &words, &format!("send-{name}"));
        wait_for("scripted reply", || host.state(name) == "done");
    }
    let ask = |words: &str| {
        host.ask(
            "POST",
            "/voice/barge-in-arbiter",
            Some(&json!({"session":"route","user_utterance":words})),
        )
    };
    let (status, answer) = ask("No, the other one.");
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["action"], "discard_and_pivot");
    assert_ne!(ask("wrong chat").0, 200);
}
