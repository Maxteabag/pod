//! End-to-end integration tests for the Shift-Left Frontier Attention Arbiter.

use super::*;

const OWNER: &str = "arbiter-owner-token";

fn register_phone(host: &Host) {
    let (phone, _) = pair(host, "Phone", "full");
    let grant = format!(
        "pg1.{}.{}.{}",
        "a".repeat(64),
        "b".repeat(16),
        "c".repeat(64)
    );
    let registered = host.ask_as(
        &phone,
        "POST",
        "/devices",
        Some(&json!({ "token": "d4".repeat(32), "push_grant": grant })),
    );
    assert_eq!(registered, (200, json!({ "ok": true })));
}

fn relay_payloads(relay: &StandInRelay) -> Vec<Value> {
    relay
        .taken()
        .into_iter()
        .filter_map(|(_, _, body)| {
            let payload = &body["notifications"][0]["payload"];
            (!payload.is_null()).then(|| payload.clone())
        })
        .collect()
}

#[test]
fn attention_arbiter_carries_out_every_outcome_and_catches_needs_only_urgent_outage() {
    let relay = StandInRelay::start();
    let place = Place::new("attention-arbiter-outcomes");
    let codex = place.root.join("fake-codex");
    let script = r#"#!/bin/sh
input=$(cat)
case "$input" in
  *"OUTAGE_CRITICAL"*)
    decision="RING_URGENT"
    reason="Production outage on needs-only agent"
    ;;
  *"ACTION_NEEDED"*)
    decision="PUSH_NOW"
    reason="Genuine human action needed"
    ;;
  *"ROUTINE_DIGEST"*)
    decision="AMBIENT_DIGEST"
    reason="An outcome this Host does not have"
    ;;
  *)
    decision="SILENT"
    reason="No interruption needed"
    ;;
esac
printf '{"type":"item.completed","item":{"type":"agent_message","text":"{\\"decision\\":\\"%s\\",\\"banner_title\\":null,\\"banner_body\\":null,\\"reasoning\\":\\"%s\\"}"}}\n' "$decision" "$reason"
"#;
    program(&codex, script);
    let relay_url = format!("http://{}", relay.address);
    let host = place.start_in(
        OWNER,
        &["--push-relay", &relay_url],
        &[("CLARP_CODEX_PROGRAM", codex.to_str().unwrap())],
    );
    register_phone(&host);

    // Create an agent and configure it as needs-only (reply=false).
    let session = host.new_agent("Infra Monitor");
    host.post(
        "/notification-settings",
        json!({ "agent": session, "events": { "reply": false } }),
    );

    // 1. RING_URGENT on a needs-only agent reply MUST push as time-sensitive with sound.
    host.send(&session, "OUTAGE_CRITICAL prod host crashed", "m-urgent");
    wait_for("RING_URGENT push for needs-only agent", || {
        relay_payloads(&relay).iter().any(|payload| {
            payload["aps"]["interruption-level"] == "time-sensitive"
                && payload["attention_decision"] == "RING_URGENT"
        })
    });
    let urgent = relay_payloads(&relay)
        .into_iter()
        .find(|payload| payload["attention_decision"] == "RING_URGENT")
        .unwrap();
    assert_eq!(urgent["aps"]["sound"], "default");
    assert_eq!(urgent["aps"]["relevance-score"], 1.0);
    assert_eq!(urgent["needs_response"], true);

    // 2. SILENT on a normal reply produces no push.
    host.post(
        "/notification-settings",
        json!({ "agent": session, "events": { "reply": true } }),
    );
    let count_before_suppressed = relay_payloads(&relay)
        .iter()
        .filter(|payload| payload["kind"] == "user-notification")
        .count();

    host.send(&session, "QUIET_PING transient recovered", "m-silent");
    wait_for("silent turn completed", || {
        let log = host.get(&format!("/log?session={session}"));
        log["turns"].as_array().is_some_and(|turns| {
            turns.iter().any(|t| {
                t["role"] == "assistant" && t["text"].as_str().unwrap_or("").contains("QUIET_PING")
            })
        })
    });

    let delivered = |words: &str| {
        relay_payloads(&relay).iter().any(|payload| {
            payload["aps"]["alert"]["body"]
                .as_str()
                .unwrap_or("")
                .contains(words)
        })
    };

    // 3. Finished work the model files in a digest is not lost: there is none, so the owner's
    // switch, which is on, decides.
    host.send(&session, "ROUTINE_DIGEST 18/18 tests passed", "m-digest");
    wait_for("finished work delivered", || delivered("ROUTINE_DIGEST"));

    // 4. PUSH_NOW for a reply whose reason stands far beyond what the banner shows.
    let long = format!(
        "LONG_REPORT {}ACTION_NEEDED please confirm deploy",
        "all is well, ".repeat(100)
    );
    host.send(&session, &long, "m-push-now");
    wait_for("PUSH_NOW delivered", || delivered("LONG_REPORT"));
    assert!(
        !delivered("ACTION_NEEDED"),
        "the banner still shows the beginning alone"
    );

    let user_pushes: Vec<_> = relay_payloads(&relay)
        .into_iter()
        .filter(|payload| payload["kind"] == "user-notification")
        .collect();
    assert_eq!(
        user_pushes.len(),
        count_before_suppressed + 2,
        "SILENT must emit zero pushes, got: {user_pushes:?}"
    );
}

#[test]
fn lockdown_suppresses_before_arbiter_runs_and_fail_safe_preserves_approval_gates() {
    let relay = StandInRelay::start();
    let place = Place::new("attention-arbiter-safety");
    let marker = place.root.join("arbiter-called");
    let codex = place.root.join("failing-codex");
    let script = format!(
        "#!/bin/sh\necho called >> \"{}\"\nexit 1\n",
        marker.display()
    );
    program(&codex, &script);
    let relay_url = format!("http://{}", relay.address);
    let host = place.start_in(
        OWNER,
        &["--push-relay", &relay_url],
        &[("CLARP_CODEX_PROGRAM", codex.to_str().unwrap())],
    );
    register_phone(&host);
    let session = host.new_agent("Ops");

    // Part A: When arbiter fails (exit 1), explicit approval gate MUST still push safely.
    let (status, created) = host.ask(
        "POST",
        "/decisions",
        Some(&json!({
            "session": session,
            "title": "Send external email",
            "question": "Approve sending email to vendor and $45 spend?",
            "response_type": "approval",
        })),
    );
    assert_eq!(status, 201, "{created}");
    wait_for("explicit approval push preserved on arbiter error", || {
        relay_payloads(&relay).iter().any(|payload| {
            payload["event"] == "needs_you"
                && payload["decision_id"]
                    .as_str()
                    .is_some_and(|id| !id.is_empty())
        })
    });

    // Part B: Activate Lockdown Mode — zero pushes AND arbiter is never invoked.
    let _ = std::fs::remove_file(&marker);
    let pushes_before_lockdown = relay.taken().len();
    let (status, started) = host.ask(
        "POST",
        "/lockdown/start",
        Some(&json!({ "duration_seconds": 1800, "label": "Deep focus" })),
    );
    assert_eq!(status, 200, "{started}");

    let (status, _) = host.ask(
        "POST",
        "/decisions",
        Some(&json!({
            "session": session,
            "title": "Blocked during lockdown",
            "question": "Should not push during lockdown",
            "response_type": "approval",
        })),
    );
    assert_eq!(status, 201);
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(
        relay.taken().len(),
        pushes_before_lockdown,
        "Lockdown must suppress 100% of pushes unconditionally"
    );
    assert!(
        !marker.exists(),
        "Lockdown must suppress before the Attention Arbiter ever runs"
    );
}
