//! Contact session history, fresh/compacted session rotation, restore, and delete (contract 232,
//! feature `contact_session_history`).

use super::*;

#[test]
fn server_info_advertises_contact_session_history_contract() {
    let place = Place::new("session-history-contract");
    let host = place.start();
    let info = host.get("/server-info");
    assert!(
        info["contract"]["host"].as_u64().unwrap_or(0) >= 232,
        "{info}"
    );
    assert_eq!(
        info["contract"]["features"]["contact_session_history"], 232,
        "{info}"
    );
}

#[test]
fn fresh_new_session_archives_losslessly_clears_log_and_preserves_contact() {
    let place = Place::new("session-history-fresh");
    let host = place.start();
    let events = host.listen();

    let made = host.post(
        "/agents",
        json!({
            "name": "Nora",
            "session": "nora",
            "backend": "scripted",
            "model": "test-model-v1",
        }),
    );
    let session = made["session"].as_str().unwrap().to_string();
    let agent_id = made["agent"]["agent_id"].as_str().unwrap().to_string();

    // Brand-new agent has 0 messages and empty archive list.
    let initial = host.get(&format!("/agents/{session}/sessions"));
    assert_eq!(initial["session"], session);
    assert_eq!(initial["agent_id"], agent_id);
    assert_eq!(initial["active"]["backend"], "scripted");
    assert_eq!(initial["active"]["model"], "test-model-v1");
    assert_eq!(initial["active"]["message_count"], 0);
    assert_eq!(initial["sessions"].as_array().unwrap().len(), 0);
    let conv_1 = initial["active"]["conversation_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(!conv_1.is_empty());

    // Run two turns on the initial session.
    host.send(&session, "Plan the Q3 architecture", "sh-fresh-1");
    wait_for("first turn settles", || {
        host.turns(&session).len() >= 2 && host.state(&session) == "done"
    });
    host.send(&session, "Include failover strategy", "sh-fresh-2");
    wait_for("second turn settles", || {
        host.turns(&session).len() >= 4 && host.state(&session) == "done"
    });

    let active_list = host.get(&format!("/agents/{session}/sessions"));
    assert_eq!(active_list["active"]["message_count"], 4);
    assert!(
        active_list["active"]["preview"]
            .as_str()
            .unwrap()
            .contains("Include failover strategy")
    );

    // Invalid mode returns 400.
    let (bad_status, _) = host.ask(
        "POST",
        &format!("/agents/{session}/sessions/new"),
        Some(&json!({ "mode": "bogus" })),
    );
    assert_eq!(bad_status, 400);

    // Start a fresh session.
    let fresh = host.post(
        &format!("/agents/{session}/sessions/new"),
        json!({ "mode": "fresh" }),
    );
    assert_eq!(fresh["ok"], true, "{fresh}");
    assert_eq!(fresh["mode"], "fresh");
    assert!(fresh["compacted_summary"].is_null());
    let conv_2 = fresh["conversation_id"].as_str().unwrap().to_string();
    assert!(!conv_2.is_empty());
    assert_ne!(conv_2, conv_1, "conversation_id must rotate");

    let archived = &fresh["archived_session"];
    let history_id = archived["history_id"].as_str().unwrap().to_string();
    assert!(history_id.starts_with("hist-"), "{history_id}");
    assert_eq!(archived["transition"], "fresh");
    assert_eq!(archived["has_compacted_summary"], false);
    assert!(archived["compacted_summary"].is_null());
    assert_eq!(archived["message_count"], 4);
    assert_eq!(archived["backend"], "scripted");
    assert_eq!(archived["model"], "test-model-v1");
    assert!(
        archived["title"]
            .as_str()
            .unwrap()
            .contains("Plan the Q3 architecture")
    );

    // Live /log is cleared.
    assert!(
        host.turns(&session).is_empty(),
        "live log should be empty after fresh session"
    );

    // Contact identity/model/settings stay intact.
    let row = host.get(&format!("/agents/{session}"));
    assert_eq!(row["agent_id"], agent_id);
    assert_eq!(row["persona"], "Nora");
    assert_eq!(row["backend"], "scripted");
    assert_eq!(row["model"], "test-model-v1");

    // SSE stream received transcript-updated and agent-status for the new conversation.
    wait_for("session rotation SSE events", || {
        let seen = events.lock().unwrap();
        let has_transcript = seen.iter().any(|ev| {
            ev["type"] == "transcript-updated"
                && ev["session"] == session
                && ev["conversation_id"] == conv_2
        });
        let has_status = seen.iter().any(|ev| {
            ev["type"] == "agent-status"
                && ev["session"] == session
                && ev["conversation_id"] == conv_2
        });
        has_transcript && has_status
    });

    // Archived transcript detail returns all 4 messages losslessly.
    let detail = host.get(&format!("/agents/{session}/sessions/{history_id}"));
    assert_eq!(detail["session"], session);
    assert_eq!(detail["agent_id"], agent_id);
    assert_eq!(detail["entry"]["history_id"], history_id);
    let msgs = detail["messages"].as_array().unwrap();
    assert_eq!(msgs.len(), 4, "{detail}");
    assert_eq!(msgs[0]["role"], "user");
    assert_eq!(msgs[0]["text"], "Plan the Q3 architecture");
    assert_eq!(msgs[1]["role"], "assistant");
    assert_eq!(msgs[2]["role"], "user");
    assert_eq!(msgs[2]["text"], "Include failover strategy");
    assert_eq!(msgs[3]["role"], "assistant");

    // Next turn on the fresh session runs cleanly (turn 1 does not collide with old spool).
    host.send(&session, "Brand new topic", "sh-fresh-3");
    wait_for("fresh session turn settles", || {
        host.turns(&session).len() >= 2 && host.state(&session) == "done"
    });
    let log = host.get(&format!("/log?session={session}&limit=50"));
    assert_eq!(log["conversation_id"], conv_2);
    assert_eq!(log["turns"].as_array().unwrap().len(), 2);

    // Invalid or unknown history IDs return 404.
    assert_eq!(
        host.ask(
            "GET",
            &format!("/agents/{session}/sessions/hist-doesnotexist"),
            None
        )
        .0,
        404
    );
    assert_eq!(
        host.ask(
            "GET",
            &format!("/agents/{session}/sessions/not-valid-id"),
            None
        )
        .0,
        404
    );
}

const CLAUDE_COMPACT_PROBE: &str = r#"#!/usr/bin/env python3
import json
import os
import pathlib
import sys

if "--version" in sys.argv:
    print("2.1.320 (Claude Code)")
    raise SystemExit(0)
if "haiku" in sys.argv:
    raise SystemExit(1)

root = pathlib.Path(__file__).resolve().parent
if "--no-session-persistence" in sys.argv:
    prompt = sys.stdin.read()
    if "AURORA-42" in prompt and not (root / "fail-summary").exists():
        print(json.dumps({"summary":"Remember deployment AURORA-42"}))
    raise SystemExit(0)
incoming = json.loads(sys.stdin.readline())
blocks = [
    block["text"]
    for block in incoming["message"]["content"]
    if block.get("type") == "text"
]
with (root / "prompts.jsonl").open("a") as lines:
    lines.write(json.dumps({"argv": sys.argv[1:], "blocks": blocks}) + "\n")

session_id = "compact-probe-" + os.environ.get("CLARP_SESSION", "default")
if "--session-id" in sys.argv:
    idx = sys.argv.index("--session-id")
    if idx + 1 < len(sys.argv):
        session_id = sys.argv[idx + 1]

def send(kind, **fields):
    print(json.dumps({"type": kind, "session_id": session_id, **fields}), flush=True)

send("system", subtype="init")
send("assistant", message={"id": "msg_1", "role": "assistant", "content": [
    {"type": "text", "text": "Acknowledged."}
]})
send("result", subtype="success", is_error=False, result="Acknowledged.")
"#;

#[test]
fn compacted_new_session_writes_handoff_row_and_carries_context_into_next_turn() {
    let place = Place::new("session-history-compacted");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE_COMPACT_PROBE);
    let host = place.start_in(
        "",
        &[],
        &[("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap())],
    );
    let prompts = place.root.join("prompts.jsonl");

    let made = host.post(
        "/agents",
        json!({
            "name": "Milo",
            "session": "milo",
            "backend": "claude",
        }),
    );
    let session = made["session"].as_str().unwrap().to_string();

    host.send(
        &session,
        "Remember the secret codename AURORA-42 for deployment",
        "sh-compact-1",
    );
    wait_for("initial turn settles", || {
        std::fs::read_to_string(&prompts).is_ok_and(|lines| lines.lines().count() >= 1)
            && host.turns(&session).len() >= 2
            && host.state(&session) == "done"
    });

    let fail = place.root.join("fail-summary");
    std::fs::write(&fail, "").unwrap();
    let before = host.turns(&session);
    let (status, _) = host.ask(
        "POST",
        &format!("/agents/{session}/sessions/new"),
        Some(&json!({"mode":"compacted"})),
    );
    assert_eq!(status, 502);
    assert_eq!(host.turns(&session), before);
    std::fs::remove_file(fail).unwrap();
    let compacted = host.post(
        &format!("/agents/{session}/sessions/new"),
        json!({ "mode": "compacted" }),
    );
    assert_eq!(compacted["ok"], true, "{compacted}");
    assert_eq!(compacted["mode"], "compacted");
    let summary = compacted["compacted_summary"]
        .as_str()
        .expect("compacted summary must be present")
        .to_string();
    assert!(
        summary.contains("AURORA-42"),
        "compacted summary should capture key context: {summary}"
    );
    let archived = &compacted["archived_session"];
    assert_eq!(archived["transition"], "compacted");
    assert_eq!(archived["has_compacted_summary"], true);
    assert_eq!(archived["compacted_summary"], summary);

    // New live /log immediately shows the visible handoff notice row.
    let turns = host.turns(&session);
    assert_eq!(turns.len(), 1, "expected 1 handoff notice row: {turns:?}");
    assert_eq!(turns[0]["role"], "system");
    assert_eq!(turns[0]["origin"], "system");
    let notice_text = turns[0]["text"].as_str().unwrap();
    assert!(
        notice_text.contains("Started new session from compacted context"),
        "{notice_text}"
    );
    assert!(notice_text.contains("AURORA-42"), "{notice_text}");

    // The very next turn's prompt sent to the backend carries the compacted context
    // in a fresh session (never resuming the archived session).
    host.send(&session, "What codename are we deploying?", "sh-compact-2");
    wait_for("next turn after compaction settles", || {
        std::fs::read_to_string(&prompts).is_ok_and(|lines| lines.lines().count() >= 2)
            && host.turns(&session).len() >= 3
            && host.state(&session) == "done"
    });

    let raw = std::fs::read_to_string(&prompts).unwrap();
    let entries: Vec<Value> = raw
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let second = entries.last().unwrap();
    let argv: Vec<&str> = second["argv"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        !argv.contains(&"--resume"),
        "fresh compacted session must not pass --resume: {argv:?}"
    );
    let prompt_sent = second["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        prompt_sent.contains("AURORA-42"),
        "next turn prompt must carry compacted context: {prompt_sent}"
    );
    assert!(
        prompt_sent.contains("What codename are we deploying?"),
        "next turn prompt must include user message: {prompt_sent}"
    );
}

#[test]
fn restore_archives_current_session_restores_messages_and_delete_removes_entry() {
    let place = Place::new("session-history-restore-delete");
    let host = place.start();
    let session = host.new_agent("Soren");

    // Session A
    host.send(&session, "Alpha session first prompt", "sh-res-1");
    wait_for("session A settles", || {
        host.turns(&session).len() >= 2 && host.state(&session) == "done"
    });

    let rotated = host.post(
        &format!("/agents/{session}/sessions/new"),
        json!({ "mode": "fresh" }),
    );
    let hist_a = rotated["archived_session"]["history_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Session B
    host.send(&session, "Beta session second prompt", "sh-res-2");
    wait_for("session B settles", || {
        host.turns(&session).len() >= 2 && host.state(&session) == "done"
    });

    // Restore Session A: archives Session B as "switched" and restores Session A rows.
    let restored = host.post(
        &format!("/agents/{session}/sessions/{hist_a}/restore"),
        json!({}),
    );
    assert_eq!(restored["ok"], true, "{restored}");
    assert_eq!(restored["restored"]["history_id"], hist_a);
    let hist_b = restored["archived_current"]["history_id"]
        .as_str()
        .expect("current non-empty session must be archived on restore")
        .to_string();
    assert_eq!(restored["archived_current"]["transition"], "switched");
    assert_ne!(hist_b, hist_a);

    // Live /log now contains Session A's messages.
    let live_turns = host.turns(&session);
    assert_eq!(live_turns.len(), 2, "{live_turns:?}");
    assert_eq!(live_turns[0]["role"], "user");
    assert_eq!(live_turns[0]["text"], "Alpha session first prompt");

    // Archived list no longer contains hist_a, and now contains hist_b.
    let listed = host.get(&format!("/agents/{session}/sessions"));
    let sessions = listed["sessions"].as_array().unwrap();
    assert_eq!(sessions.len(), 1, "{listed}");
    assert_eq!(sessions[0]["history_id"], hist_b);
    assert!(
        sessions[0]["title"]
            .as_str()
            .unwrap()
            .contains("Beta session second prompt")
    );

    // Archived history persists across Host restart.
    host.kill();
    let host = place.start();
    let after_restart = host.get(&format!("/agents/{session}/sessions"));
    let sessions_after = after_restart["sessions"].as_array().unwrap();
    assert_eq!(sessions_after.len(), 1);
    assert_eq!(sessions_after[0]["history_id"], hist_b);

    // Delete archived entry hist_b cleanly.
    let (del_status, del_body) = host.ask(
        "DELETE",
        &format!("/agents/{session}/sessions/{hist_b}"),
        None,
    );
    assert_eq!(del_status, 200, "{del_body}");
    assert_eq!(del_body["ok"], true);
    assert_eq!(del_body["history_id"], hist_b);

    let after_delete = host.get(&format!("/agents/{session}/sessions"));
    assert!(after_delete["sessions"].as_array().unwrap().is_empty());
    assert_eq!(
        host.ask("GET", &format!("/agents/{session}/sessions/{hist_b}"), None)
            .0,
        404
    );
    assert_eq!(
        host.ask(
            "DELETE",
            &format!("/agents/{session}/sessions/{hist_b}"),
            None
        )
        .0,
        404
    );
}

#[test]
fn new_session_refuses_conflict_while_turn_is_running() {
    let place = Place::new("session-history-busy");
    let host = place.start();
    let session = host.new_agent("Freja");

    host.send(&session, "sleep 10", "sh-busy-1");
    wait_for("agent enters running state", || {
        let state = host.state(&session);
        state == "thinking" || state == "tool" || state == "responding"
    });

    let (status, body) = host.ask(
        "POST",
        &format!("/agents/{session}/sessions/new"),
        Some(&json!({ "mode": "fresh" })),
    );
    assert_eq!(status, 409, "{body}");
    assert_eq!(body["ok"], false);
    assert_eq!(body["error"], "agent is busy");

    // Cleanly stop the sleeping turn so the test shuts down fast.
    host.post("/stop", json!({ "session": session }));
}

#[test]
fn conversation_branch_pins_the_cut_and_starts_idle_even_after_restart() {
    let place = Place::new("conversation-branch");
    let claude = place.root.join("claude");
    let unique = CLAUDE_COMPACT_PROBE.replace(
        r#""msg_1""#,
        r#""msg_" + str(len((root / "prompts.jsonl").read_text().splitlines()))"#,
    );
    program(&claude, &unique);
    let start = || {
        place.start_in(
            "owner",
            &[],
            &[("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap())],
        )
    };
    let host = start();
    let prompts = place.root.join("prompts.jsonl");
    let capabilities = host.get("/server-info");
    for feature in [
        "conversation_branches",
        "guarded_session_switch",
        "session_history_origins",
    ] {
        assert_eq!(capabilities["contract"]["features"][feature], 251);
    }
    let made = host.post("/agents", json!({"name":"Atlas","backend":"claude"}));
    let parent = made["session"].as_str().unwrap();
    let path = format!("/agents/{parent}/branch");
    host.send(parent, "Included at the cut", "first");
    wait_for("first turn", || {
        host.turns(parent).len() >= 2 && host.state(parent) == "done"
    });
    let first = host.turns(parent);
    host.send(parent, "After the cut", "second");
    wait_for("second turn", || {
        host.turns(parent).len() > first.len() && host.state(parent) == "done"
    });
    let source = host.turns(parent);
    let current = host.get(&format!("/agents/{parent}/sessions"));
    let from = json!({
        "agent_id":current["agent_id"],"conversation_id":current["active"]["conversation_id"],
        "message_id":first[1]["id"],"message_revision":first[1]["revision"]
    });
    let mut request = from.clone();
    request["request_id"] = json!("branch-request-000001");
    assert_ne!(source[1]["id"], source[3]["id"]);
    let mut changed = request.clone();
    changed["message_revision"] = first[0]["revision"].clone();
    assert_eq!(host.ask("POST", &path, Some(&changed)).0, 409);
    changed.as_object_mut().unwrap().remove("message_revision");
    assert_eq!(host.ask("POST", &path, Some(&changed)).0, 400);
    assert_eq!(
        host.ask_as(
            &clarp_host::tool_token("owner"),
            "POST",
            &path,
            Some(&request)
        )
        .0,
        403
    );
    for field in ["agent_id", "conversation_id", "message_id"] {
        let mut stale = request.clone();
        stale[field] = json!("no-such-id");
        assert_eq!(host.ask("POST", &path, Some(&stale)).0, 409, "{field}");
    }
    let responses = std::thread::scope(|scope| {
        let first = scope.spawn(|| host.post(&path, request.clone()));
        let second = host.post(&path, request.clone());
        (first.join().unwrap(), second)
    });
    assert_eq!(responses.0, responses.1);
    let made = responses.0;
    let child = made["session"].as_str().unwrap();
    assert_ne!(child, parent);
    assert_eq!(made["branch_from"], from);
    assert_ne!(made["agent_id"], from["agent_id"]);
    assert_ne!(made["conversation_id"], from["conversation_id"]);
    let first_snapshot = host.get("/agents/snapshot");
    let first_row = first_snapshot["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["agent_id"] == made["agent_id"])
        .unwrap();
    assert_eq!(first_row["conversation_id"], made["conversation_id"]);
    assert_eq!(first_row["branch_from"], from);
    let one = host.get(&format!("/agents/{child}"));
    assert_eq!(one["branch_from"], from);
    assert!(one["branch_from"].get("request_id").is_none());
    assert!(first_row["branch_from"].get("request_id").is_none());
    assert!(first_row.get("branch_request_id").is_none());
    assert!(one.get("branch_request_id").is_none());
    assert_eq!(host.turns(parent), source);
    let mut conflict = request.clone();
    conflict["message_id"] = first[0]["id"].clone();
    conflict["message_revision"] = first[0]["revision"].clone();
    assert_eq!(host.ask("POST", &path, Some(&conflict)).0, 409);
    host.kill();
    let host = start();
    assert_eq!(host.post(&path, request.clone()), made);
    let snapshot = host.get("/agents/snapshot");
    let agents = snapshot["agents"].as_array().unwrap();
    let forks: Vec<_> = agents
        .iter()
        .filter(|a| !a["branch_from"].is_null())
        .collect();
    assert_eq!(forks.len(), 1);
    let fork = forks[0];
    assert_eq!(fork["branch_from"], from);
    assert_eq!(fork["session"], child);
    assert!(fork["parent_agent_id"].is_null());
    assert_eq!(fork["role"], "agent");
    assert_eq!(fork["busy"], false);
    let rows = host.turns(child);
    assert_eq!(rows.len(), 2, "{rows:?}");
    for (row, old) in rows.iter().zip(&first) {
        assert_eq!(row["text"], old["text"]);
        assert_ne!(row["id"], old["id"]);
    }
    assert_eq!(
        std::fs::read_to_string(&prompts).unwrap().lines().count(),
        2
    );
    host.send(child, "Now try a different plan", "third");
    wait_for("the branch's own answer", || host.state(child) == "done");
    let lines = std::fs::read_to_string(&prompts).unwrap();
    let last: Value = serde_json::from_str(lines.lines().last().unwrap()).unwrap();
    let quoted = last["blocks"].to_string();
    assert!(quoted.contains("Included at the cut") && quoted.contains("Now try a different plan"));
    assert!(!quoted.contains("After the cut"));
    assert!(
        !last["argv"]
            .as_array()
            .unwrap()
            .contains(&json!("--resume"))
    );
    assert_eq!(host.turns(parent).len(), source.len());
    let current = host.get(&format!("/agents/{child}/sessions"));
    let stale =
        json!({"expected_agent_id":current["agent_id"], "expected_conversation_id":"older"});
    let rotate = format!("/agents/{child}/sessions/new");
    assert_eq!(host.ask("POST", &rotate, Some(&stale)).0, 409);
    let switched = host.post(
        &rotate,
        json!({"mode":"fresh", "expected_agent_id":current["agent_id"],
        "expected_conversation_id":current["active"]["conversation_id"]}),
    );
    assert!(
        host.get("/agents/snapshot")["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["session"] == child)
            .unwrap()["branch_from"]
            .is_null()
    );
    let saved = switched["archived_session"]["history_id"].as_str().unwrap();
    // Retrying the original creation while its chat is saved must not
    // duplicate the agent or silently switch it back.
    host.kill();
    let host = start();
    let count = host.get("/agents/snapshot")["agents"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(host.ask("POST", &path, Some(&request)).0, 409);
    assert_eq!(
        host.get("/agents/snapshot")["agents"]
            .as_array()
            .unwrap()
            .len(),
        count
    );
    assert_eq!(
        host.get(&format!("/agents/{child}/sessions"))["active"]["conversation_id"],
        switched["conversation_id"]
    );
    let restore = format!("/agents/{child}/sessions/{saved}/restore");
    assert_eq!(host.ask("POST", &restore, Some(&stale)).0, 409);
    host.post(
        &restore,
        json!({"expected_agent_id":current["agent_id"],
        "expected_conversation_id":switched["conversation_id"]}),
    );
    let restored = host.get("/agents/snapshot");
    assert_eq!(
        restored["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["session"] == child)
            .unwrap()["branch_from"],
        from
    );
    host.post(
        &format!("/agents/{parent}/sessions/new"),
        json!({"mode":"fresh"}),
    );
    assert_eq!(host.ask("POST", &path, Some(&request)).0, 409);
}

#[test]
fn conversation_branch_after_restore_cannot_copy_an_agent_exchange() {
    let place = Place::new("branch-restored-coordination");
    let host = place.start_with_token("owner");
    host.post(
        "/coordination-settings",
        json!({"coordination_visibility":"show"}),
    );
    let source = host.new_agent("Atlas");
    let sender = host.new_agent("Reviewer");
    host.post(
        "/send",
        json!({
            "session":source,"text":"Internal handover","client_msg_id":"private-review",
            "origin":"agent","sender":sender
        }),
    );
    wait_for("the internal response", || {
        host.turns(&source).len() >= 2 && host.state(&source) == "done"
    });
    let history = format!("/agents/{source}/sessions");
    assert_eq!(host.get(&history)["active"]["preview"], "");
    host.send(&source, "Use the visible question", "reader-cut");
    wait_for("the reader's turn", || {
        host.turns(&source).len() >= 4 && host.state(&source) == "done"
    });
    let fork = format!("/agents/{source}/branch");
    for _ in 0..2 {
        let saved = host.post(&format!("{history}/new"), json!({"mode":"fresh"}));
        let id = saved["archived_session"]["history_id"].as_str().unwrap();
        let archive = host.get(&format!("{history}/{id}"));
        assert_eq!(archive["entry"]["title"], "Use the visible question");
        assert_eq!(archive["messages"][0]["origin"], "agent");
        assert_eq!(archive["messages"][1]["origin"], "agent");
        assert_eq!(archive["messages"][0]["text"], "Internal handover");
        host.post(&format!("{history}/{id}/restore"), json!({}));
    }
    let current = host.get(&history);
    let rows = host.turns(&source);
    let request = |row: &Value, key: &str| {
        json!({
            "agent_id":current["agent_id"], "conversation_id":current["active"]["conversation_id"],
            "message_id":row["id"], "message_revision":row["revision"], "request_id":key
        })
    };
    for row in &rows[..2] {
        assert_eq!(row["origin"], "agent");
        let hidden = request(row, "exclude-restore-anchor");
        assert_eq!(host.ask("POST", &fork, Some(&hidden)).0, 409);
    }
    let cut = rows
        .iter()
        .find(|row| row["text"] == "Use the visible question")
        .unwrap();
    let created = host.post(&fork, request(cut, "valid-restore-anchor"));
    let copied = host.turns(created["session"].as_str().unwrap());
    assert_eq!(copied.len(), 1, "{copied:?}");
    assert_eq!(copied[0]["text"], "Use the visible question");
}

#[test]
fn conversation_branch_refuses_a_reused_provider_message_id() {
    let place = Place::new("branch-ambiguous");
    let claude = place.root.join("claude");
    // This probe deliberately returns msg_1 on both turns.
    program(&claude, CLAUDE_COMPACT_PROBE);
    let host = place.start_in(
        "owner",
        &[],
        &[("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap())],
    );
    let made = host.post("/agents", json!({"name":"Echo","backend":"claude"}));
    let session = made["session"].as_str().unwrap();
    host.send(session, "Chosen question", "first");
    wait_for("first reply", || {
        host.turns(session).len() == 2 && host.state(session) == "done"
    });
    let first = host.turns(session);
    host.send(session, "Do not copy this", "second");
    wait_for("second reply", || {
        host.state(session) == "done"
            && host
                .turns(session)
                .iter()
                .any(|row| row["id"] == first[1]["id"] && row["revision"] != first[1]["revision"])
    });
    let second = host.turns(session);
    // A tail page keeps the first position and newest revision of one
    // row ID. Both user sends are visible, with one shared reply slot.
    assert_eq!(second.len(), 3, "{second:?}");
    assert_eq!(first[1]["id"], second[1]["id"]);
    assert_ne!(first[1]["revision"], second[1]["revision"]);
    assert_eq!(second[2]["text"], "Do not copy this");
    let source = host.get(&format!("/agents/{session}/sessions"));
    let path = format!("/agents/{session}/branch");
    for row in [&first[1], &second[1]] {
        let body = json!({
            "agent_id":source["agent_id"], "conversation_id":source["active"]["conversation_id"],
            "message_id":row["id"], "message_revision":row["revision"],
            "request_id":"ambiguous-branch-probe"
        });
        assert_eq!(host.ask("POST", &path, Some(&body)).0, 409);
    }
    let snapshot = host.get("/agents/snapshot");
    assert!(
        snapshot["agents"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["branch_from"].is_null())
    );
}

#[test]
fn conversation_branch_does_not_steer_a_running_source_or_claim_its_queue() {
    let place = Place::new("branch-running");
    let host = place.start();
    let session = host.new_agent("Runner");
    host.send(&session, "sleep 60", "first-branch-turn");
    wait_for("pending source turn", || {
        host.state(&session) == "thinking" && !host.turns(&session).is_empty()
    });
    host.post(
        "/send",
        json!({"session":session,"text":"waiting outside the cut",
        "queue_if_busy":true,"client_msg_id":"still-in-queue"}),
    );
    let snapshot = || {
        host.get("/agents/snapshot")["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["session"] == session)
            .unwrap()
            .clone()
    };
    let before = snapshot();
    let rows = host.turns(&session);
    assert_eq!(before["busy"], true);
    assert_eq!(before["queued_turn_count"], 1);
    let receipt = host.post(
        &format!("/agents/{session}/branch"),
        json!({
        "agent_id":before["agent_id"],"conversation_id":before["conversation_id"],
        "message_id":rows[0]["id"],"message_revision":rows[0]["revision"],"request_id":"branch-while-running"}),
    );
    let branch = receipt["session"].as_str().unwrap();
    let copied = host.turns(branch);
    assert_eq!(copied.len(), 1);
    assert_eq!(copied[0]["text"], "sleep 60");
    let after = snapshot();
    for field in [
        "busy",
        "queued_turn_count",
        "turn_started_at",
        "conversation_id",
        "head_revision",
    ] {
        assert_eq!(after[field], before[field], "{field}");
    }
    assert_eq!(host.turns(&session).len(), rows.len());
    host.post("/stop", json!({"session":session}));
}

#[test]
fn compaction_uses_only_the_bound_read_only_provider() {
    let place = Place::new("bound-summary");
    let codex = place.root.join("codex");
    let home = bound_privacy::own_home(&place, "summary-home");
    let probe=bound_privacy::CODEX.replace("told = sys.stdin.read().split()",r#"told = sys.stdin.read().split()
if "--output-schema" in sys.argv:
    assert home.name=="summary-home"
    assert "--ignore-user-config" not in sys.argv
    assert "read-only" in sys.argv and "a-deployment-name" in sys.argv
    assert any(a.startswith("model_provider=") and "stand-in" in a for a in sys.argv)
    assert "synthetic-bound-context" in told
    print(json.dumps(dict(type="item.completed",item=dict(type="agent_message",text=json.dumps(dict(summary="bound summary"))))))
    raise SystemExit(0)"#);
    program(&codex, &probe);
    let host = place.start_in(
        "bound-summary-owner",
        &[],
        &[("CLARP_CODEX_PROGRAM", codex.to_str().unwrap())],
    );
    let session = bound_privacy::bound_agent(&host, "Synthetic", &home);
    host.send(&session, "synthetic-bound-context", "bound-test");
    wait_for("bound reply", || host.state(&session) == "done");
    let path = format!("/agents/{session}/sessions/new");
    let result = host.post(&path, json!({"mode":"compacted"}));
    assert_eq!(result["compacted_summary"], "bound summary", "{result}");
}

#[test]
fn codex_branch_uses_the_selected_completed_turn_once_and_resumes_the_child() {
    let place = Place::new("codex-native-branch");
    let codex = place.root.join("codex");
    program(
        &codex,
        r#"#!/usr/bin/env python3
import fcntl, json, os, pathlib, sys
home = pathlib.Path(__file__).parent
parent = "0199c0de-1111-7222-8333-444455556666"
child = "0199c0de-1111-7222-8333-444455557777"
def say(**fields):
    print(json.dumps(fields), flush=True)
def record(s):
    with (home / 'actions').open('a') as f:
        print(s, file=f)
if 'exec' in sys.argv:
    prompt = sys.stdin.read()
    t = sys.argv[sys.argv.index('resume')+1] if 'resume' in sys.argv else parent
    record('run '+t)
    say(type='thread.started', thread_id=t)
    say(type='turn.started')
    text = 'One.' if 'Question A' in prompt else 'Two.'
    say(type='item.completed', item=dict(id='item_0',type='agent_message',text=text))
    say(type='turn.completed', usage=dict(input_tokens=5,cached_input_tokens=0,output_tokens=2))
    sys.exit()
if 'app-server' not in sys.argv: sys.exit()
def check_login():
    # A second reader can enter, but a switch cannot.
    with (home / 'data' / 'account-codex.lock').open('a') as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            fcntl.flock(lock, fcntl.LOCK_SH | fcntl.LOCK_NB)
        else:
            raise AssertionError('login can be switched under the branch')
check_login()
assert 'CLARP_HOST_TOKEN' not in os.environ
for line in sys.stdin:
    req = json.loads(line)
    if 'id' not in req: continue
    check_login()
    p = req['params']
    method = req['method']
    result = {}
    if method == 'thread/turns/list':
        turns = [dict(id='turn-'+k,status='completed',items=[
            dict(id='u'+k,type='userMessage',content=[dict(type='text',text='Question '+k)]),
            dict(id='a'+k,type='agentMessage',phase='final_answer',text=v)])
            for k,v in [('A','One.'),('B','Two.')]]
        # Summaries expose only the first user input. A steered answer must
        # still be checked against the final input of its complete turn.
        if p['threadId']==child: turns=turns[:1]
        else:
            turns[0]['items'].insert(0,dict(type='userMessage',content=[dict(type='text',text='Earlier input')]))
            if p.get('itemsView')=='summary':
                del turns[0]['items'][1]
        if p.get('cursor'):
            result = dict(data=turns[1:],nextCursor=None)
        else:
            result = dict(data=turns[:1],nextCursor='rest' if len(turns)>1 else None)
    elif method == 'thread/fork':
        record('fork '+p['threadId']+' '+str(p.get('lastTurnId')))
        assert not p.get('ephemeral') and not p.get('deferGoalContinuation')
        if (home/'wrong-parent').exists():
            say(id=req['id'],result=dict(thread=dict(id=child,forkedFromId='other',ephemeral=False)))
            continue
        if (home/'refuse').exists():
            say(id=req['id'],error=dict(code=-32602,message='Unsupported cut'))
            continue
        if p.get('lastTurnId')=='turn-B': sys.exit() # lost after native allocation
        result = dict(thread=dict(id=child,forkedFromId=parent,ephemeral=False),modelProvider='openai')
    elif method not in ('initialize','initialized'):
        raise Exception(method)
    say(id=req['id'],result=result)
"#,
    );
    let start = || {
        place.start_in(
            "owner",
            &["--accounts", "select", "--seats-tool", "/bin/false"],
            &[("CLARP_CODEX_PROGRAM", codex.to_str().unwrap())],
        )
    };
    let host = start();
    let made = host.post("/agents", json!({"name":"Atlas","backend":"codex"}));
    let parent = made["session"].as_str().unwrap();
    for (i, text) in ["Question A", "Question B"].iter().enumerate() {
        host.send(parent, text, &format!("question-{i}"));
        wait_for("answer", || {
            host.turns(parent).len() >= 2 * (i + 1) && host.state(parent) == "done"
        });
    }
    let rows = host.turns(parent);
    let current = host.get(&format!("/agents/{parent}/sessions"));
    let path = format!("/agents/{parent}/branch");
    let mut request = json!({
        "agent_id":current["agent_id"],"conversation_id":current["active"]["conversation_id"],
        "message_id":rows[1]["id"],"message_revision":rows[1]["revision"],
        "request_id":"native-branch-000001"
    });
    let answer = host.post(&path, request.clone());
    assert_eq!(answer["full_history"], true, "{answer}");
    // The branch has closed its app server. A switch is possible again.
    let login = std::fs::File::open(place.root.join("data/account-codex.lock")).unwrap();
    wait_for("the login to be free", || login.try_lock().is_ok());
    drop(login);
    let child = answer["session"].as_str().unwrap();
    let history = host.turns(child);
    assert_eq!(history.len(), 2, "{history:?}");
    assert_eq!(history[1]["text"], "One.");
    assert_eq!(host.turns(parent), rows);
    host.kill();
    let host = start();
    assert_eq!(host.post(&path, request.clone()), answer);
    host.send(child, "Continue", "first-child");
    wait_for("child answer", || {
        host.turns(child).len() >= 4 && host.state(child) == "done"
    });
    let actions = std::fs::read_to_string(place.root.join("actions")).unwrap();
    assert_eq!(actions.matches("fork ").count(), 1, "{actions}");
    assert!(actions.ends_with("fork 0199c0de-1111-7222-8333-444455556666 turn-A\nrun 0199c0de-1111-7222-8333-444455557777\n"),"{actions}");
    request["request_id"] = json!("native-branch-000002");
    request["message_id"] = rows[0]["id"].clone();
    request["message_revision"] = rows[0]["revision"].clone();
    assert_eq!(host.post(&path, request.clone())["full_history"], false);
    request["request_id"] = json!("native-branch-000003");
    request["full_history"] = json!(true);
    assert_eq!(host.ask("POST", &path, Some(&request)).0, 409);
    request["request_id"] = json!("native-branch-000004");
    request["message_id"] = rows[3]["id"].clone();
    request["message_revision"] = rows[3]["revision"].clone();
    request["full_history"] = json!(false);
    for _ in 0..2 {
        let (status, why) = host.ask("POST", &path, Some(&request));
        assert_eq!(status, 503, "{why}");
        assert_eq!(why["error"], "branch_unconfirmed");
    }
    let actions = std::fs::read_to_string(place.root.join("actions")).unwrap();
    assert_eq!(actions.matches("turn-B").count(), 1, "{actions}");

    // A definitive error permits fallback and leaves the strict request retryable.
    let refuse = place.root.join("refuse");
    std::fs::write(&refuse, "").unwrap();
    request["request_id"] = json!("native-branch-000005");
    let text = host.post(&path, request.clone());
    assert_eq!(text["full_history"], false);
    assert_eq!(host.post(&path, request.clone()), text);
    request["request_id"] = json!("native-branch-000006");
    request["full_history"] = json!(true);
    for _ in 0..2 {
        let (status, why) = host.ask("POST", &path, Some(&request));
        assert_eq!(status, 409, "{why}");
        assert_eq!(why["error"], "native_branch_unavailable");
    }
    let actions = std::fs::read_to_string(place.root.join("actions")).unwrap();
    assert_eq!(actions.matches("turn-B").count(), 4, "{actions}");

    // A success that names the wrong parent is just as uncertain as a lost reply.
    std::fs::write(place.root.join("wrong-parent"), "").unwrap();
    request["request_id"] = json!("native-branch-000007");
    request["full_history"] = json!(false);
    for _ in 0..2 {
        assert_eq!(host.ask("POST", &path, Some(&request)).0, 503);
    }
    let actions = std::fs::read_to_string(place.root.join("actions")).unwrap();
    assert_eq!(actions.matches("turn-B").count(), 5, "{actions}");
}
