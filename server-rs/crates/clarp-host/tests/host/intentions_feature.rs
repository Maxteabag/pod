//! Intentions as a `PodHostFeature`: registered, it serves `/intentions*`, answers
//! `clarp-admin intention` and is listed in `/server-info`'s `modules`; disabled at boot, it is
//! never registered: its paths answer 404, its command is unknown, `modules` leaves it out, and
//! its observer never runs even with auto-capture asked for.

use super::*;

const CLAUDE_NOTED: &str = r#"#!/usr/bin/env python3
import json
import os
import sys

if "--version" in sys.argv:
    print("2.1.320 (Claude Code)")
    raise SystemExit(0)

sys.stdin.readline()
session_id = "feature-fixture-" + os.environ.get("CLARP_SESSION", "default")

def send(kind, **fields):
    print(json.dumps({"type": kind, "session_id": session_id, **fields}), flush=True)

send("system", subtype="init")
send("assistant", message={"id": "msg_1", "role": "assistant", "content": [
    {"type": "text", "text": "Noted."}
]})
send("result", subtype="success", is_error=False, result="Noted.")
"#;

#[test]
fn registered_intentions_serves_its_routes_command_and_manifest_key() {
    let place = Place::new("intentions-feature-on");
    let host = place.start_with("", &["--modules-preset", "full"]);

    let info = host.get("/server-info");
    assert!(
        info["modules"]
            .as_array()
            .unwrap()
            .contains(&json!("intentions")),
        "{info}"
    );

    let (status, saved) = host.ask(
        "PUT",
        "/intentions/int-feature-1",
        Some(&json!({ "title": "Ship the feature registry", "status": "triaged" })),
    );
    assert_eq!(status, 200, "{saved}");
    assert_eq!(saved["id"], "int-feature-1", "{saved}");
    assert_eq!(saved["status"], "triaged", "{saved}");

    let (status, one) = host.ask("GET", "/intentions/int-feature-1", None);
    assert_eq!(status, 200, "{one}");
    assert_eq!(one["title"], "Ship the feature registry", "{one}");

    let listed = host.get("/intentions");
    let items = listed["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{listed}");
    assert_eq!(listed["summary"]["triaged"], 1, "{listed}");

    // `done` stays evidence-gated, answered with the same body as before the extraction.
    let (status, refused) = host.ask(
        "PUT",
        "/intentions/int-feature-1",
        Some(&json!({ "status": "done" })),
    );
    assert_eq!(status, 400, "{refused}");
    assert_eq!(refused["error"], "evidence_required", "{refused}");

    let (exit, stdout, stderr) = tool(
        &host,
        &place.root,
        None,
        &["clarp-admin", "intention", "list"],
    );
    assert_eq!(exit, 0, "{stdout}{stderr}");
    let printed: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(printed["items"][0]["id"], "int-feature-1", "{stdout}");

    let (status, removed) = host.ask("DELETE", "/intentions/int-feature-1", None);
    assert_eq!(status, 200, "{removed}");
    assert_eq!(removed, json!({ "ok": true, "id": "int-feature-1" }));
    let (status, _) = host.ask("GET", "/intentions/int-feature-1", None);
    assert_eq!(status, 404);
}

#[test]
fn disabled_intentions_is_never_registered_mounts_nothing_and_starts_no_observer() {
    let place = Place::new("intentions-feature-off");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE_NOTED);
    let host = place.start_in(
        "",
        &[],
        &[
            ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
            ("CLARP_MODULES_DISABLE", "intentions"),
            // Asked for, but the feature is off: no observer may run.
            ("CLARP_INTENTIONS_AUTO_CAPTURE", "1"),
        ],
    );

    let info = host.get("/server-info");
    let expected: Vec<&str> = clarp_host::modules::Module::ALL
        .iter()
        .map(|module| module.key())
        .filter(|key| *key != "intentions")
        .collect();
    assert_eq!(info["modules"], json!(expected), "{info}");

    for (method, path, body) in [
        ("GET", "/intentions", None),
        ("GET", "/intentions/int-x", None),
        ("PUT", "/intentions/int-x", Some(json!({ "title": "x" }))),
        ("DELETE", "/intentions/int-x", None),
        ("POST", "/intentions/merge", Some(json!({}))),
        ("POST", "/intentions/promote", Some(json!({}))),
        ("POST", "/intentions/import", Some(json!([]))),
    ] {
        let (status, answer) = host.ask(method, path, body.as_ref());
        assert_eq!(status, 404, "{method} {path}: {answer}");
    }

    let (exit, stdout, stderr) = tool(
        &host,
        &place.root,
        None,
        &["clarp-admin", "intention", "list"],
    );
    assert_ne!(exit, 0, "{stdout}{stderr}");

    // An actionable message of a person, sent to an agent: with the observer running it would be
    // captured into items.json within moments (`intentions_prompt.rs`).
    let alpha = host.post("/agents", json!({ "name": "Alpha", "backend": "claude" }));
    let alpha = alpha["session"].as_str().unwrap().to_string();
    host.send(
        &alpha,
        "Fix the terminal crash when opening from More menu",
        "off-1",
    );
    wait_for("Alpha's turn to finish", || {
        host.turns(&alpha).len() >= 2 && host.state(&alpha) == "done"
    });
    std::thread::sleep(Duration::from_millis(1_500));
    assert!(
        !place.root.join("data/intentions").exists(),
        "a disabled Intentions feature must never touch its store"
    );
}

#[test]
fn intentions_qa_filters_summaries_but_keeps_both_badges() {
    let place = Place::new("intentions-qa");
    let host = place.start_with("", &["--modules-preset", "full"]);
    assert_eq!(
        host.get("/server-info")["contract"]["features"]["intentions_qa"],
        270
    );
    let (status, task) = host.ask("PUT", "/intentions/t", Some(&json!({"title":"Build it"})));
    assert_eq!(status, 200, "{task}");
    assert_eq!(task["kind"], "task");
    let (status, q) = host.ask(
        "PUT",
        "/intentions/q",
        Some(&json!({
            "kind":"question","title":"Is it live?", "status":"possibly_dropped"
        })),
    );
    assert_eq!(status, 200, "{q}");
    assert_eq!(
        host.get("/intentions?kind=question")["summary"]["attention"],
        1
    );
    let (status, q) = host.ask(
        "PUT",
        "/intentions/q",
        Some(&json!({
            "status":"verified_done","answer":"Yes","answered_at":123,"answer_message_id":"reply"
        })),
    );
    assert_eq!(status, 200, "{q}");
    assert_eq!(q["answered_at"], 123);
    assert_eq!(q["answer_message_id"], "reply");
    for (suffix, total, done) in [
        ("", 2, 1),
        ("?kind=all", 2, 1),
        ("?kind=task", 1, 0),
        ("?kind=question", 1, 1),
    ] {
        let result = host.get(&format!("/intentions{suffix}"));
        assert_eq!(result["by_kind"], json!({"question":1,"task":1}));
        assert_eq!(result["summary"]["total"], total);
        assert_eq!(result["summary"]["done"], done);
        assert_eq!(result["items"].as_array().unwrap().len(), total);
        if suffix == "?kind=question" {
            assert_eq!(result["items"][0]["answer"], "Yes");
            assert_eq!(result["uncaptured_activity"], json!([]));
            assert_eq!(result["summary"]["uncaptured_count"], 0);
        }
    }
    assert_eq!(host.ask("GET", "/intentions?kind=typo", None).0, 400);
    let (exit, out, err) = tool(
        &host,
        &place.root,
        None,
        &["clarp-admin", "intention", "list", "--kind", "question"],
    );
    assert_eq!(exit, 0, "{out}{err}");
    let listed: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(listed["items"][0]["id"], "q");
    assert_eq!(listed["summary"]["total"], 1);
    let (exit, out, err) = tool(
        &host,
        &place.root,
        None,
        &[
            "clarp-admin",
            "intention",
            "triage",
            "cli-q",
            "--kind",
            "question",
            "--title",
            "Who?",
        ],
    );
    assert_eq!(exit, 0, "{out}{err}");
    let (exit, out, err) = tool(
        &host,
        &place.root,
        None,
        &[
            "clarp-admin",
            "intention",
            "complete",
            "cli-q",
            "--answer",
            "Janitor",
        ],
    );
    assert_eq!(exit, 0, "{out}{err}");
    let answered = host.get("/intentions/cli-q");
    assert_eq!(answered["kind"], "question");
    assert_eq!(answered["answer"], "Janitor");
    assert!(answered["answered_at"].as_i64().unwrap() > 0);
}
