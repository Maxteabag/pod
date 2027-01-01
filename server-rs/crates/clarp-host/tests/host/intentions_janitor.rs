//! The Intentions janitor as a real Pod agent: what its triggers give it and what its tools do.

use super::*;

const CLAUDE_JANITOR_HARNESS: &str = r#"#!/usr/bin/env python3
import sys, json
if sys.argv[1:] == ["auth", "status"]:
    print(json.dumps(dict(loggedIn=True)))
    raise SystemExit(0)
import json
import os
import pathlib
import sys
import urllib.request
import uuid

if "--version" in sys.argv:
    print("2.1.320 (Claude Code)")
    raise SystemExit(0)

root = pathlib.Path(__file__).resolve().parent
incoming = json.loads(sys.stdin.readline())
text = "\n".join(
    block["text"]
    for block in incoming["message"]["content"]
    if block.get("type") == "text"
)
session = os.environ.get("CLARP_SESSION", "")
turn_token = os.environ.get("CLARP_PROVIDER_TURN", "")
host_url = os.environ.get("CLARP_SERVER_URL", "")
tools_token = os.environ.get("CLARP_TOOL_TOKEN", "")

def send(kind, **fields):
    print(json.dumps({"type": kind, "session_id": "jan-" + session, **fields}), flush=True)

def run_admin(argv):
    req = urllib.request.Request(
        host_url.rstrip("/") + "/tools/run",
        data=json.dumps({
            "tool": "clarp-admin",
            "argv": argv,
            "env": {"CLARP_PROVIDER_TURN": turn_token},
        }).encode(),
        headers={
            "Content-Type": "application/json",
            "Authorization": f"Bearer {tools_token}",
        },
        method="POST",
    )
    with urllib.request.urlopen(req, timeout=15) as resp:
        return json.loads(resp.read().decode())

reply = "Noted."
if session == "clarp-intentions-janitor":
    log_path = root / "janitor_turns.jsonl"
    record = {
        "session": session,
        "has_turn_token": bool(turn_token),
        "text": text,
    }
    if "Trigger: hygiene" in text:
        listed = run_admin(["intention", "list", "--open-only"])
        assert listed["exit"] == 0, f"list --open-only failed: {listed}"
        hist = run_admin(["intention", "history", "oak", "--all"])
        record["history_exit"] = hist["exit"]
        if hist["exit"] == 0:
            record["history_count"] = json.loads(hist["stdout"])["count"]
        if "Turn message number 15" in hist["stdout"]:
            searched = run_admin(["intention", "history", "oak", "--search", "number 15"])
            assert searched["exit"] == 0 and json.loads(searched["stdout"])["count"] == 1, f"history --search failed: {searched}"
        if (root / "do_hygiene_mutations").exists():
            (root / "do_hygiene_mutations").unlink()
            for argv in [
                ["intention", "merge", "--sources", "sub-mp,sub-mp-2", "--target", "parent-mp", "--note", "Sub-requirements belong in Managed Pod"],
                ["intention", "verify", "todo", "--evidence", "Verified via git log: commit abc1234 landed"],
                ["intention", "answer", "q1", "--answer", "42 tests passed", "--evidence", "Confirmed via pod-status-fork"],
                ["intention", "close", "stale", "--reason", "No longer needed"],
            ]:
                res = run_admin(argv)
                assert res["exit"] == 0, f"failed {argv}: {res}"
        reply = "Hygiene sweep complete."
    elif "Trigger: chat_activity" in text:
        if "Check why the staging build failed" in text:
            res = run_admin([
                "intention", "create",
                "--id", "int-staging-1",
                "--owner", "oak",
                "--kind", "task",
                "--title", "Investigate staging build failure",
                "--summary", "Check why the staging build failed",
                "--status", "active",
            ])
            assert res["exit"] == 0, f"create failed: {res}"
        reply = "Captured."
    with log_path.open("a") as f:
        f.write(json.dumps(record) + "\n")

send("system", subtype="init")
send("assistant", message={"id": "msg_" + uuid.uuid4().hex[:8], "role": "assistant", "content": [
    {"type": "text", "text": reply}
]})
send("result", subtype="success", is_error=False, result=reply)
"#;

#[test]
fn intentions_janitor_runs_as_real_pod_agent_with_full_tools_and_no_vetoes() {
    let place = Place::new("janitor-hygiene");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE_JANITOR_HARNESS);
    let host = place.start_in(
        "modules-owner-token",
        &[],
        &[
            ("CLARP_MODULES_ENABLE", "intentions"),
            ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
        ],
    );
    patch_janitor(&host, "decision_catcher", json!({"enabled": false}));
    patch_janitor(&host, "capture", json!({"enabled": false}));
    patch_janitor(&host, "hygiene", json!({"enabled": false}));
    host.post(
        "/agents",
        json!({"name": "Oak", "session": "oak", "backend": "claude"}),
    );

    // Send 15 user turns (30 committed messages total: > 24 message old blind spot!).
    for i in 1..=15 {
        host.send(
            "oak",
            &format!("Turn message number {i}"),
            &format!("m-{i}"),
        );
        wait_for("oak turn settled", || {
            host.turns("oak")
                .iter()
                .filter(|row| row["role"] == "assistant")
                .count()
                >= i
                && host.state("oak") == "done"
        });
    }

    // Hygiene disabled -> 409.
    let run = || {
        host.ask(
            "POST",
            "/modules/intentions/janitors/hygiene/run",
            Some(&json!({})),
        )
        .0
    };
    assert_eq!(run(), 409);

    // Enable hygiene in manual mode and seed open intentions that old hard-coded
    // Rust vetoes used to block (different-word merge, non-verbatim verify/answer, close real task).
    patch_janitor(&host, "hygiene", json!({"enabled": true, "hook": "manual"}));
    for (id, body) in [
        (
            "parent-mp",
            json!({"title": "Managed Pod enterprise rollout", "summary": "Core rollout plan", "owner_session": "oak", "status": "active"}),
        ),
        (
            "sub-mp",
            json!({"title": "Add OAuth token refresh", "owner_session": "oak", "status": "captured"}),
        ),
        (
            "sub-mp-2",
            json!({"title": "Enforce org residency tiers", "owner_session": "oak", "status": "captured"}),
        ),
        (
            "todo",
            json!({"title": "Publish the budget", "owner_session": "oak", "status": "captured"}),
        ),
        (
            "q1",
            json!({"kind": "question", "title": "How many tests passed?", "owner_session": "oak", "status": "active"}),
        ),
        (
            "stale",
            json!({"title": "Old placeholder task", "owner_session": "oak", "status": "active"}),
        ),
    ] {
        assert_eq!(
            host.ask("PUT", &format!("/intentions/{id}"), Some(&body)).0,
            200
        );
    }

    std::fs::write(place.root.join("do_hygiene_mutations"), "").unwrap();
    assert_eq!(run(), 202);

    wait_for("hygiene agent applied all mutations", || {
        host.get("/intentions/sub-mp")["status"] == "closed"
            && host.get("/intentions/todo")["status"] == "verified_done"
            && host.get("/intentions/q1")["status"] == "verified_done"
            && host.get("/intentions/stale")["status"] == "closed"
    });

    // Verify all mutations succeeded without brittle Rust vetoes, and batch merge
    // preserved existing parent summary while appending both merged bullets.
    assert_eq!(host.get("/intentions/sub-mp")["superseded_by"], "parent-mp");
    assert_eq!(
        host.get("/intentions/sub-mp-2")["superseded_by"],
        "parent-mp"
    );
    let parent = host.get("/intentions/parent-mp");
    assert_eq!(parent["status"], "active");
    let parent_summary = parent["summary"].as_str().unwrap();
    assert!(parent_summary.contains("Core rollout plan"), "{parent}");
    assert!(
        parent_summary.contains("- Add OAuth token refresh"),
        "{parent}"
    );
    assert!(
        parent_summary.contains("- Enforce org residency tiers"),
        "{parent}"
    );
    assert_eq!(host.get("/intentions/q1")["answer"], "42 tests passed");
    assert_eq!(
        host.get("/intentions/todo")["evidence"][0]["label"],
        "Verified via git log: commit abc1234 landed"
    );

    // Verify the janitor ran as a real Pod agent with turn token, full toolkit prompt,
    // and full chat history (> 24 messages).
    let log_path = place.root.join("janitor_turns.jsonl");
    let first_line = std::fs::read_to_string(&log_path)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .to_string();
    let turn: Value = serde_json::from_str(&first_line).unwrap();
    assert_eq!(turn["session"], "clarp-intentions-janitor");
    assert_eq!(turn["has_turn_token"], true);
    assert_eq!(turn["history_exit"], 0);
    assert!(
        turn["history_count"].as_u64().unwrap() >= 30,
        "history must exceed old 24-message cap: {turn}"
    );
    let prompt_text = turn["text"].as_str().unwrap();
    assert!(prompt_text.contains("pod-status-fork"), "{prompt_text}");
    assert!(prompt_text.contains("pod-sub-agent"), "{prompt_text}");
    assert!(
        prompt_text.contains("pod-admin intention history"),
        "{prompt_text}"
    );
    assert!(
        prompt_text.contains("Strict false-close guard"),
        "{prompt_text}"
    );
    assert!(
        prompt_text.contains("Fast-path answered questions"),
        "{prompt_text}"
    );
    assert!(prompt_text.contains("authoritative"), "{prompt_text}");

    // Verify telemetry recorded in /modules/intentions run_log.
    let hygiene = || {
        host.get("/modules/intentions")["janitors"]
            .as_array()
            .unwrap()
            .iter()
            .find(|j| j["id"] == "hygiene")
            .unwrap()
            .clone()
    };
    wait_for("hygiene run receipt recorded", || {
        hygiene()["run_log"]
            .as_array()
            .is_some_and(|log| !log.is_empty() && log[0]["outcome"] == "completed")
    });

    // Running hygiene a second time must NOT skip forever with a static SHA-256 checkpoint!
    assert_eq!(run(), 202);
    wait_for(
        "second hygiene run executed (no SHA-256 skip-forever)",
        || {
            std::fs::read_to_string(&log_path)
                .map(|s| s.lines().count() >= 2)
                .unwrap_or(false)
        },
    );
}

#[test]
fn capture_and_idle_trigger_real_pod_agent_janitor() {
    let place = Place::new("janitor-capture");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE_JANITOR_HARNESS);
    let host = place.start_in(
        "modules-owner-token",
        &[],
        &[
            ("CLARP_MODULES_ENABLE", "intentions"),
            ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
        ],
    );
    patch_janitor(&host, "decision_catcher", json!({"enabled": false}));
    patch_janitor(&host, "hygiene", json!({"enabled": false}));
    patch_janitor(
        &host,
        "capture",
        json!({"enabled": true, "hook": "on_user_message", "debounce_seconds": 0}),
    );
    host.post(
        "/agents",
        json!({"name": "Oak", "session": "oak", "backend": "claude"}),
    );

    host.send("oak", "Check why the staging build failed", "stage-1");
    wait_for("intentions janitor agent captured the task", || {
        let (status, body) = host.ask("GET", "/intentions/int-staging-1", None);
        status == 200 && body["status"] == "active"
    });
    assert_eq!(
        host.get("/intentions/int-staging-1")["title"],
        "Investigate staging build failure"
    );

    // When the work on it goes quiet the timer wakes the hygiene sweep, once, with how long it has
    // been quiet. It judges nothing: the intention is as it was.
    patch_janitor(
        &host,
        "hygiene",
        json!({"enabled": true, "interval_seconds": 86400}),
    );
    patch_janitor(
        &host,
        "idle",
        json!({"enabled": true, "interval_seconds": 1, "idle_threshold_seconds": 0}),
    );
    let sweeps = || -> Vec<String> {
        let turns = std::fs::read_to_string(place.root.join("janitor_turns.jsonl"));
        let turns = turns.unwrap_or_default();
        let turns = turns
            .lines()
            .map(|turn| serde_json::from_str::<Value>(turn).unwrap());
        let texts = turns.map(|turn| turn["text"].as_str().unwrap().to_owned());
        texts
            .filter(|text| text.contains("Trigger: hygiene"))
            .collect()
    };
    wait_for("the idle check to wake the sweep", || !sweeps().is_empty());
    std::thread::sleep(Duration::from_millis(2500));
    let told = sweeps();
    assert_eq!(told.len(), 1, "{told:?}");
    for fact in [
        "Trigger: hygiene (idle)",
        "\"working_now\": false",
        "\"quiet_minutes\": 0",
    ] {
        assert!(told[0].contains(fact), "{fact}: {}", told[0]);
    }
    assert_eq!(host.get("/intentions/int-staging-1")["status"], "active");
    let module = host.get("/modules/intentions");
    let mut janitors = module["janitors"].as_array().unwrap().iter();
    let idle = janitors.find(|janitor| janitor["id"] == "idle").unwrap();
    assert_eq!(idle["run_log"][0]["reason"], "woke_hygiene", "{idle}");
}
