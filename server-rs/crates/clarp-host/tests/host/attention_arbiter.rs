//! End-to-end integration tests for the Shift-Left Frontier Attention Arbiter.

use super::*;

const OWNER: &str = "arbiter-owner-token";

fn register_phone(host: &Host) {
    register_phone_as(host, "Phone", "a", "d4");
}

fn register_phone_as(host: &Host, name: &str, install: &str, token: &str) {
    let (phone, _) = pair(host, name, "full");
    let grant = format!(
        "pg1.{}.{}.{}",
        install.repeat(64),
        "b".repeat(16),
        "c".repeat(64)
    );
    let registered = host.ask_as(
        &phone,
        "POST",
        "/devices",
        Some(&json!({ "token": token.repeat(32), "push_grant": grant })),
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
# The message it is asked about, not the earlier ones the phone was told of.
message=$(grep '"message":')
case "$message" in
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

/// A model that keeps notes of what it was asked, and answers `SILENT` while `quiet` exists.
fn noting_codex(place: &Place) -> (PathBuf, PathBuf, PathBuf) {
    let codex = place.root.join("noting-codex");
    let notes = place.root.join("asked");
    let quiet = place.root.join("quiet");
    std::fs::create_dir(&notes).unwrap();
    std::fs::write(&quiet, "").unwrap();
    program(
        &codex,
        &format!(
            r#"#!/bin/sh
note=$(mktemp "{notes}/XXXXXX")
cat > "$note.part"
rm "$note"
mv "$note.part" "$note.txt"
decision=PUSH_NOW
[ -e "{quiet}" ] && decision=SILENT
printf '{{"type":"item.completed","item":{{"type":"agent_message","text":"{{\\"decision\\":\\"%s\\",\\"reasoning\\":\\"noted\\"}}"}}}}\n' "$decision"
"#,
            notes = notes.display(),
            quiet = quiet.display(),
        ),
    );
    (codex, notes, quiet)
}

/// What the model was asked so far that holds these words.
fn asked_with(notes: &std::path::Path, words: &str) -> Vec<String> {
    std::fs::read_dir(notes)
        .unwrap()
        .filter_map(|note| {
            let path = note.unwrap().path();
            (path.extension()? == "txt").then(|| std::fs::read_to_string(path).unwrap())
        })
        .filter(|asked| asked.contains(words))
        .collect()
}

fn desk(host: &Host, sequence: u64, active: bool) {
    let told = host.post(
        "/desktop-presence",
        json!({
            "instance_id": "8f6f0d6a-3a9a-4f37-9d6b-0c2f8f3b7a11", "sequence": sequence,
            "active": active, "sent_at_ms": now_ms(),
        }),
    );
    assert_eq!(told["accepted"], true);
}

fn pushes_with(relay: &StandInRelay, words: &str) -> usize {
    relay_payloads(relay)
        .iter()
        .filter(|payload| payload["aps"]["alert"].to_string().contains(words))
        .count()
}

fn question(host: &Host, session: &str, words: &str) -> String {
    let (status, asked) = host.ask(
        "POST",
        "/decisions",
        Some(&json!({
            "session": session, "title": "Colour", "question": words,
            "response_type": "single_choice",
            "options": [{ "id": "a", "label": "Blue" }, { "id": "b", "label": "Green" }],
        })),
    );
    assert_eq!(status, 201, "{asked}");
    asked["artifact"]["decision"]["decision_id"]
        .as_str()
        .unwrap()
        .to_string()
}

#[test]
fn a_question_kept_off_the_phone_is_judged_again_until_it_is_answered() {
    let relay = StandInRelay::start();
    let place = Place::new("attention-arbiter-recheck");
    let (codex, notes, quiet) = noting_codex(&place);
    let relay_url = format!("http://{}", relay.address);
    let start = |recheck_ms: &str| {
        place.start_in(
            OWNER,
            &["--push-relay", &relay_url],
            &[
                ("CLARP_CODEX_PROGRAM", codex.to_str().unwrap()),
                ("CLARP_ATTENTION_RECHECK_MS", recheck_ms),
            ],
        )
    };
    let host = start("700");
    register_phone(&host);
    let session = host.new_agent("Painter");

    // The owner sits at the desk, and the model leaves the question to the desk.
    desk(&host, 1, true);
    question(&host, &session, "WHICH_WALL");
    wait_for("the question to be judged again after the wait", || {
        asked_with(&notes, "WHICH_WALL").len() == 2
    });
    // The desk is still there: nothing the model judged by has changed.
    std::thread::sleep(Duration::from_millis(2_000));
    let asked = asked_with(&notes, "WHICH_WALL");
    assert_eq!(asked.len(), 2);
    for silences in ["\"earlier_silences\": 0", "\"earlier_silences\": 1"] {
        assert!(asked.iter().any(|a| a.contains(silences)), "{asked:?}");
    }
    assert!(
        asked
            .iter()
            .all(|a| a.contains("\"asked_again_if_silent\": true"))
    );
    assert_eq!(pushes_with(&relay, "WHICH_WALL"), 0);

    // The owner leaves the desk, and now the model lets it through.
    std::fs::remove_file(&quiet).unwrap();
    desk(&host, 2, false);
    wait_for("the question on the phone", || {
        pushes_with(&relay, "WHICH_WALL") == 1
    });
    let last = asked_with(&notes, "\"earlier_silences\": 2");
    assert_eq!(last.len(), 1, "{last:?}");
    assert!(last[0].contains("\"desk_active\": false"));
    // Told once: a question that is on the phone is not judged again.
    std::thread::sleep(Duration::from_millis(1_500));
    assert_eq!(asked_with(&notes, "WHICH_WALL").len(), 3);
    assert_eq!(pushes_with(&relay, "WHICH_WALL"), 1);
    host.kill();

    // A held question outlives a restart.
    std::fs::write(&quiet, "").unwrap();
    let host = start("5000");
    question(&host, &session, "WHICH_ROOF");
    wait_for("the question to be judged", || {
        asked_with(&notes, "WHICH_ROOF").len() == 1
    });
    std::thread::sleep(Duration::from_millis(1_000));
    host.kill();
    std::fs::remove_file(&quiet).unwrap();
    let host = start("700");
    wait_for("the held question after the restart", || {
        pushes_with(&relay, "WHICH_ROOF") == 1
    });

    // One that is taken back while it is held is never judged again.
    std::fs::write(&quiet, "").unwrap();
    let decision = question(&host, &session, "WHICH_DOOR");
    wait_for("the last question to be judged", || {
        asked_with(&notes, "WHICH_DOOR").len() == 1
    });
    let withdraw = format!("/decisions/{decision}/withdraw");
    let (status, answered) = host.ask("POST", &withdraw, Some(&json!({ "session": session })));
    assert_eq!(status, 200, "{answered}");
    std::fs::remove_file(&quiet).unwrap();
    std::thread::sleep(Duration::from_millis(1_500));
    assert_eq!(asked_with(&notes, "WHICH_DOOR").len(), 1);
    assert_eq!(pushes_with(&relay, "WHICH_DOOR"), 0);
}

#[test]
fn an_answer_to_the_desktop_reaches_the_arbiter_once_the_desk_is_left() {
    let relay = StandInRelay::start();
    let place = Place::new("attention-arbiter-desktop");
    let (codex, notes, quiet) = noting_codex(&place);
    std::fs::remove_file(&quiet).unwrap();
    let relay_url = format!("http://{}", relay.address);
    let host = place.start_in(
        OWNER,
        &["--push-relay", &relay_url],
        &[("CLARP_CODEX_PROGRAM", codex.to_str().unwrap())],
    );
    register_phone(&host);
    let session = host.new_agent("Builder");
    let from_desktop = |words: &str| {
        host.post(
            "/send",
            json!({ "session": session, "text": words, "client_msg_id": words, "client": "desktop" }),
        );
        wait_for("the reply", || {
            host.conversation(&session)
                .contains(&said("assistant", words))
                && host.state(&session) == "done"
        });
    };

    desk(&host, 1, true);
    from_desktop("STILL_HERE");
    std::thread::sleep(Duration::from_millis(500));
    assert!(asked_with(&notes, "STILL_HERE").is_empty());

    desk(&host, 2, false);
    from_desktop("GONE_HOME");
    wait_for("the answer on the phone", || {
        pushes_with(&relay, "GONE_HOME") == 1
    });
    let asked = asked_with(&notes, "GONE_HOME");
    assert_eq!(asked.len(), 1);
    assert!(asked[0].contains("\"asked_from_desktop\": true"));
    assert_eq!(pushes_with(&relay, "STILL_HERE"), 0);
}

#[test]
fn a_failure_the_owner_switched_off_still_reaches_the_arbiter() {
    let relay = StandInRelay::start();
    let place = Place::new("attention-arbiter-failure");
    let (codex, notes, quiet) = noting_codex(&place);
    std::fs::remove_file(&quiet).unwrap();
    let relay_url = format!("http://{}", relay.address);
    let host = place.start_in(
        OWNER,
        &["--push-relay", &relay_url],
        &[("CLARP_CODEX_PROGRAM", codex.to_str().unwrap())],
    );
    register_phone(&host);
    host.post(
        "/notification-settings",
        json!({ "events": { "failed": false } }),
    );
    let folder = place.root.join("gone");
    std::fs::create_dir_all(&folder).unwrap();
    let made = host.post(
        "/agents",
        json!({ "name": "Nightly", "backend": "scripted", "cwd": folder }),
    );
    let session = made["session"].as_str().unwrap().to_string();
    std::fs::remove_dir_all(&folder).unwrap();
    host.send(&session, "run the backup", "f1");
    wait_for("the failure the model let through", || {
        relay_payloads(&relay)
            .iter()
            .any(|payload| payload["event"] == "failed")
    });
    let asked = asked_with(&notes, "\"event_kind\": \"failed\"");
    assert_eq!(asked.len(), 1);
    assert!(asked[0].contains("\"static_alert_on\": false"));
}

/// The candidate as the model was given it.
fn candidate(asked: &str) -> Value {
    let from = asked.find("{\n  \"candidate\"").unwrap();
    let mut read = serde_json::Deserializer::from_str(&asked[from..]).into_iter::<Value>();
    read.next().unwrap().unwrap()["candidate"].clone()
}

#[test]
fn the_arbiter_reads_the_question_and_the_last_pushes_and_judges_once_for_every_phone() {
    let relay = StandInRelay::start();
    let place = Place::new("attention-arbiter-context");
    let (codex, notes, quiet) = noting_codex(&place);
    std::fs::remove_file(&quiet).unwrap();
    let relay_url = format!("http://{}", relay.address);
    let host = place.start_in(
        OWNER,
        &["--push-relay", &relay_url],
        &[("CLARP_CODEX_PROGRAM", codex.to_str().unwrap())],
    );
    register_phone(&host);
    register_phone_as(&host, "Tablet", "e", "f5");
    let session = host.new_agent("Harbor");

    host.send(&session, "FIRST_BERTH", "c1");
    wait_for("the first answer on both phones", || {
        pushes_with(&relay, "FIRST_BERTH") == 2
    });
    let asked = asked_with(&notes, "FIRST_BERTH");
    assert_eq!(asked.len(), 1, "{asked:?}");
    let first = candidate(&asked[0]);
    assert_eq!(first["owner_request"]["text"], "FIRST_BERTH", "{first}");
    assert_eq!(first["recent_pushes"], json!([]), "{first}");

    // A question is put to each phone by itself. The model is asked of it once, and the push the
    // first phone had is no reason to keep it off the second.
    question(&host, &session, "WHICH_BERTH");
    wait_for("the question on both phones", || {
        pushes_with(&relay, "WHICH_BERTH") == 2
    });
    let asked = asked_with(&notes, "WHICH_BERTH");
    assert_eq!(asked.len(), 1, "{asked:?}");
    let second = candidate(&asked[0]);
    assert_eq!(second["event_kind"], "needs_you");
    assert_eq!(second["owner_request"]["text"], "FIRST_BERTH", "{second}");
    let pushed = second["recent_pushes"].as_array().unwrap();
    assert_eq!(pushed.len(), 1, "{second}");
    assert_eq!(pushed[0]["event_kind"], "reply");
    assert!(
        pushed[0]["text"].as_str().unwrap().contains("FIRST_BERTH"),
        "{second}"
    );
}

/// A ring waited behind the arbiter's verdict on every push before it: with a few turns ended at
/// about the same time, the phone rang late or not at all.
#[test]
fn an_agent_that_calls_rings_the_phone_while_the_arbiter_still_judges_another_push() {
    let relay = StandInRelay::start();
    let service = stand_in_push_service();
    let place = Place::new("arbiter-behind-ring");
    let codex = place.root.join("fake-codex");
    let script = r#"#!/bin/sh
message=$(grep '"message":')
case "$message" in
  *"SLOW_VERDICT"*)
    : > "$0.asked"
    sleep 12
    ;;
esac
printf '{"type":"item.completed","item":{"type":"agent_message","text":"{\\"decision\\":\\"SILENT\\",\\"banner_title\\":null,\\"banner_body\\":null,\\"reasoning\\":\\"none\\"}"}}\n'
"#;
    program(&codex, script);
    let (key_file, _) = push_key(&place);
    let owners = place.root.join("owners-settings.toml");
    std::fs::write(
        &owners,
        format!(
            "[tts]\nprovider = \"none\"\n\n[apns]\nkey_path = \"{}\"\nkey_id = \"KEYOFTEST1\"\nteam_id = \"TEAMOFTEST\"\n",
            key_file.display()
        ),
    )
    .unwrap();
    let relay_url = format!("http://{}", relay.address);
    let host = place.start_in(
        OWNER,
        &[
            "--push-relay",
            &relay_url,
            "--speech-keys",
            owners.to_str().unwrap(),
            "--push-keys",
            owners.to_str().unwrap(),
        ],
        &[
            ("CLARP_CODEX_PROGRAM", codex.to_str().unwrap()),
            ("CLARP_APNS_ENDPOINT", service.address.as_str()),
        ],
    );
    let (phone, _) = pair(&host, "Phone", "full");
    let grant = format!(
        "pg1.{}.{}.{}",
        "a".repeat(64),
        "b".repeat(16),
        "c".repeat(64)
    );
    let row = json!({ "token": "d4".repeat(32), "push_grant": grant });
    assert_eq!(host.ask_as(&phone, "POST", "/devices", Some(&row)).0, 200);
    let left = json!({ "token": "ab".repeat(32) });
    let kept = host.ask_as(&phone, "POST", "/calls/ring/voip-token", Some(&left));
    assert_eq!(kept.0, 200, "{}", kept.1);
    let done = host.new_agent("Finished");
    let caller = host.new_agent("Calling");

    host.send(&done, "SLOW_VERDICT the build is through", "m-slow");
    let asked = place.root.join("fake-codex.asked");
    wait_for("the arbiter to be asked", || asked.exists());
    let began = Instant::now();
    let ring = json!({ "agent": caller, "reason": "Water leak", "opening_line": "Shall I look?" });
    let (status, rung) = host.ask("POST", "/calls/ring", Some(&ring));
    assert_eq!(status, 200, "{rung}");
    assert_eq!(rung["delivery"]["voip"]["sent"], 1, "{rung}");
    assert!(
        began.elapsed() < Duration::from_secs(8),
        "the ring waited for the verdict on another push: {:?}",
        began.elapsed()
    );
}
