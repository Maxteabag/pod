//! Quiet hours and the daily budget are limits on what a Second Thought says, not on what it
//! thinks: what it finds while one stands is held, and judged once more when it may be said.

use super::proactive_thinking::{CLAUDE, checks, phone, tap_pushes, taps};
use super::*;

const FOUND: &str = "On second thought: ask for the statement first.";
const ANEW: &str = "Circling back to earlier: ask first.";
/// Longer than the Host waits between two looks at what is held.
const A_LOOK: Duration = Duration::from_secs(17);

fn set(host: &Host, settings: &Value) {
    let (status, changed) = host.ask("PUT", "/proactive-settings", Some(settings));
    assert_eq!(status, 200, "{changed}");
}

/// The entries of the trail that ended so, newest first.
fn kept(host: &Host, outcome: &str) -> Vec<Value> {
    let mut trail = host.get("/proactive-audit");
    let mut entries = std::mem::take(trail["entries"].as_array_mut().unwrap());
    entries.retain(|entry| entry["outcome"] == outcome);
    entries
}

/// The findings that wait on the Host's disk.
fn held(place: &Place) -> Vec<Value> {
    let file = std::fs::read(place.root.join("data/proactive-held.json"));
    file.map_or_else(
        |_| Vec::new(),
        |held| serde_json::from_slice(&held).unwrap(),
    )
}

/// What the model was asked of findings that were held.
fn released(place: &Place) -> Vec<String> {
    let prompts = checks(place).into_iter();
    let prompts = prompts.map(|check| check["prompt"].as_str().unwrap().to_owned());
    prompts
        .filter(|prompt| prompt.contains("held_because="))
        .collect()
}

fn spoken(host: &Host, session: &str) -> Vec<String> {
    let mut rows = host.turns(session);
    rows.retain(|row| row["proactive"] == "second_thought");
    rows.iter()
        .map(|row| row["text"].as_str().unwrap().to_owned())
        .collect()
}

/// The hour it is: the Hosts of the tests live in UTC.
fn hour() -> u64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    now.unwrap().as_secs() / 3600 % 24
}

/// In quiet hours a turn is checked and what was found is written down, and it reaches neither
/// the chat nor the phone, however often the Host looks and though it starts anew. When they end,
/// the model is asked what it is worth by then, and it is said once.
#[test]
fn what_is_found_in_quiet_hours_is_held_over_a_restart_and_said_once_when_they_end() {
    use std::os::unix::fs::PermissionsExt as _;
    let place = Place::new("proactive-quiet");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE);
    let relay = StandInRelay::start();
    let relayed = format!("http://{}", relay.address);
    let args = ["--push-relay", relayed.as_str()];
    let world = [
        ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
        ("CLARP_ATTENTION_ARBITER", "off"),
    ];
    let host = place.start_in("proactive-quiet-owner", &args, &world);
    let made = host.post("/agents", json!({"name": "Reader", "backend": "claude"}));
    let session = made["session"].as_str().unwrap().to_owned();
    phone(&host, &session);
    let start = hour();
    set(
        &host,
        &json!({"second_thought_enabled": true, "audit_log": true, "daily_budget": 4,
                "quiet_hours_start": start, "quiet_hours_end": (start + 2) % 24}),
    );

    host.send(&session, "What is here?", "quiet-1");
    wait_for("the finding of the quiet hours in the trail", || {
        kept(&host, "held: quiet hours").len() == 1
    });
    // It was told that it is quiet, and that nothing it finds is lost.
    let asked = checks(&place);
    assert_eq!(asked.len(), 1);
    let prompt = asked[0]["prompt"].as_str().unwrap();
    assert!(prompt.contains("the user's quiet hours, until"), "{prompt}");
    assert!(prompt.contains("What you find now is kept"), "{prompt}");
    let entry = kept(&host, "held: quiet hours").remove(0);
    assert_eq!(entry["message_preview"], FOUND, "{entry}");
    assert_eq!(entry["private_note"], "a new fact", "{entry}");
    let waits = held(&place);
    assert_eq!(waits.len(), 1, "{waits:?}");
    assert_eq!(
        (&waits[0]["message"], &waits[0]["because"]),
        (&json!(FOUND), &json!("quiet hours"))
    );
    let file = std::fs::metadata(place.root.join("data/proactive-held.json")).unwrap();
    assert_eq!(file.permissions().mode() & 0o777, 0o600);

    let nothing_was_said = |host: &Host| {
        assert!(taps(host, &session, "second_thought").is_empty());
        assert!(tap_pushes(&relay).is_empty(), "{:?}", tap_pushes(&relay));
        assert_eq!(host.get("/proactive-settings")["taps_today"], 0);
        assert!(released(&place).is_empty(), "{:?}", released(&place));
    };
    std::thread::sleep(A_LOOK);
    nothing_was_said(&host);
    host.kill();
    let host = place.start_in("proactive-quiet-owner", &args, &world);
    std::thread::sleep(A_LOOK);
    nothing_was_said(&host);
    assert_eq!(held(&place), waits);

    // The quiet hours end.
    set(
        &host,
        &json!({"quiet_hours_start": 0, "quiet_hours_end": 0}),
    );
    wait_a_minute("the finding in the chat", || {
        !taps(&host, &session, "second_thought").is_empty()
    });
    wait_for("its push", || !tap_pushes(&relay).is_empty());
    wait_for("the end of its wait", || held(&place).is_empty());
    std::thread::sleep(A_LOOK);
    assert_eq!(spoken(&host, &session), [ANEW]);
    assert_eq!(tap_pushes(&relay).len(), 1, "{:?}", tap_pushes(&relay));
    assert_eq!(host.get("/proactive-settings")["taps_today"], 1);

    // The model judged it by what it found, what held it, and the chat as it is.
    let judged = released(&place);
    assert_eq!(judged.len(), 1, "{judged:?}");
    for said in [
        "held_because=\"quiet hours\"",
        FOUND,
        "Your note: a new fact",
        "User: What is here?",
        "Today they got 0; 4 left.",
        "(Nothing was said in the chat since.)",
    ] {
        assert!(judged[0].contains(said), "{said}: {}", judged[0]);
    }
    let spoke = kept(&host, "spoke");
    assert_eq!(spoke.len(), 1, "{spoke:?}");
    assert_eq!(spoke[0]["message_preview"], ANEW);
    assert_eq!(spoke[0]["private_note"], "a new fact\nstill open");
    assert_eq!(spoke[0]["turn_id"], entry["turn_id"]);
}

/// Once the day's taps are spent a turn is still checked, and what was found waits for a tap.
/// The day never gets more than its budget; what no longer matters by then, or was turned off,
/// is let go of and costs none.
#[test]
fn what_is_found_with_the_budget_spent_waits_for_a_tap_and_the_day_never_gets_one_too_many() {
    let place = Place::new("proactive-spent");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE);
    let world = [("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap())];
    let host = place.start_in("", &[], &world);
    let made = host.post("/agents", json!({"name": "Reader", "backend": "claude"}));
    let session = made["session"].as_str().unwrap().to_owned();
    let taps_today = || host.get("/proactive-settings")["taps_today"].clone();
    let spent = || kept(&host, "held: daily budget spent").len();
    set(
        &host,
        &json!({"second_thought_enabled": true, "audit_log": true, "daily_budget": 1,
                "quiet_hours_start": 0, "quiet_hours_end": 0}),
    );
    host.send(&session, "What is here?", "spent-1");
    wait_for("the day's one tap", || spoken(&host, &session) == [FOUND]);

    // Spent: it thinks, knows what the user heard today, and holds what it found.
    host.send(&session, "And now?", "spent-2");
    wait_for("the finding that waits for a tap", || spent() == 1);
    let prompt = checks(&place)[1]["prompt"].as_str().unwrap().to_owned();
    assert!(prompt.contains("Today they got 1; 0 left."), "{prompt}");
    assert!(prompt.contains(&format!("#{session}: {FOUND}")), "{prompt}");
    std::thread::sleep(A_LOOK);
    assert_eq!(spoken(&host, &session), [FOUND]);
    assert_eq!(taps_today(), 1);
    assert!(released(&place).is_empty());

    // The owner allows one more: it is said, and the day is spent again.
    set(&host, &json!({"daily_budget": 2}));
    wait_a_minute("the held finding in the chat", || {
        spoken(&host, &session) == [FOUND, ANEW]
    });
    assert_eq!(taps_today(), 2);
    wait_for("the end of its wait", || held(&place).is_empty());

    // Moot by the time it may be said: let go of, and no tap is spent on it.
    host.send(&session, "And this?", "spent-3");
    wait_for("the next finding that waits", || spent() == 2);
    std::fs::write(place.root.join("moot"), "").unwrap();
    set(&host, &json!({"daily_budget": 3}));
    wait_a_minute("the judgement", || {
        kept(&host, "silent: no longer matters").len() == 1
    });
    assert!(held(&place).is_empty());
    assert_eq!(taps_today(), 2);
    std::fs::remove_file(place.root.join("moot")).unwrap();

    // Turned off while it waits: dropped, and the trail says so.
    set(&host, &json!({"daily_budget": 2}));
    host.send(&session, "One more?", "spent-4");
    wait_for("the last finding that waits", || spent() == 3);
    set(
        &host,
        &json!({"second_thought_enabled": false, "daily_budget": 9}),
    );
    wait_a_minute("the finding to be dropped", || {
        kept(&host, "dropped: turned off").len() == 1
    });
    assert!(held(&place).is_empty());
    assert_eq!(released(&place).len(), 2);
    assert_eq!(spoken(&host, &session), [FOUND, ANEW]);
    assert_eq!(taps_today(), 2);
}

/// An answer that is no answer teaches nothing of what was read: the exchanges are read again
/// at the next look, not passed over.
#[test]
fn exchanges_whose_answer_could_not_be_read_are_read_again() {
    let place = Place::new("lingering-nonsense");
    let claude = place.root.join("claude");
    let own = r#"    if "<notebook>" in prompt:
"#;
    let nonsense = r#"    if "<notebook>" in prompt and (root / "nonsense").exists():
        print("Let me think about that.")
        raise SystemExit(0)
"#;
    assert_eq!(CLAUDE.matches(own).count(), 1);
    program(&claude, &CLAUDE.replace(own, &format!("{nonsense}{own}")));
    std::fs::write(place.root.join("nonsense"), "").unwrap();
    let world = [
        ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
        ("CLARP_ATTENTION_ARBITER", "off"),
    ];
    let host = place.start_in("lingering-nonsense", &[], &world);
    let made = host.post("/agents", json!({"name": "Reader", "backend": "claude"}));
    let session = made["session"].as_str().unwrap().to_owned();
    let (status, changed) = host.ask(
        "PUT",
        "/proactive-settings",
        Some(
            &json!({"lingering_enabled": true, "quiet_hours_start": 0, "quiet_hours_end": 0,
                     "audit_log": true}),
        ),
    );
    assert_eq!(status, 200, "{changed}");
    host.send(&session, "What is here?", "nonsense-1");
    wait_for("the turn", || host.state(&session) == "done");
    host.kill();

    let host = place.start_in("lingering-nonsense", &[], &world);
    wait_for("the answer that is none", || {
        let kept = host.get("/proactive-audit");
        kept.to_string().contains("unreadable answer")
    });
    host.kill();
    std::fs::remove_file(place.root.join("nonsense")).unwrap();
    // Its next look is due.
    let state = place.root.join("data").join("proactive-state.json");
    let mut ledger: Value =
        serde_json::from_str(&std::fs::read_to_string(&state).unwrap()).unwrap();
    let last = ledger["last_sweep_ms"].as_i64().unwrap();
    ledger["last_sweep_ms"] = json!(last - 2 * 24 * 60 * 60 * 1000);
    std::fs::write(&state, ledger.to_string()).unwrap();
    let _host = place.start_in("lingering-nonsense", &[], &world);
    wait_for("the second look", || checks(&place).len() == 2);
    let asked = checks(&place);
    let prompt = asked[1]["prompt"].as_str().unwrap();
    assert!(prompt.contains("User: What is here?"), "{prompt}");
}
