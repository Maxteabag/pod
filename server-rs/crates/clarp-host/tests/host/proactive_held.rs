//! Quiet hours limit what a Second Thought says, not what it thinks: what it finds then is held,
//! and judged once more when it may be said. No number of taps a day holds anything back.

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
        &json!({"second_thought_enabled": true, "audit_log": true,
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
        "over all their chats together: 0.",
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

/// A chat gets a tap for every turn that earned one, however many the day has had and whatever cap
/// an older app sends; Lingering taps after them. Each check is told what the user heard today.
#[test]
fn no_number_of_taps_in_a_day_holds_back_a_second_thought_or_lingering() {
    let place = Place::new("proactive-many");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE);
    let world = [("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap())];
    let host = place.start_in("", &[], &world);
    let made = host.post("/agents", json!({"name": "Reader", "backend": "claude"}));
    let session = made["session"].as_str().unwrap().to_owned();
    // Written out whole, as an older app sends back what it read, with a cap of one.
    set(
        &host,
        &json!({"second_thought_enabled": true, "lingering_enabled": false, "audit_log": true,
                "quiet_hours_start": 0, "quiet_hours_end": 0, "daily_budget": 1, "taps_today": 0}),
    );
    for turn in 1..=6_i64 {
        host.send(&session, "What is here?", &format!("many-{turn}"));
        wait_for("the turn's tap", || {
            host.get("/proactive-settings")["taps_today"] == turn
        });
    }
    assert_eq!(spoken(&host, &session), [FOUND; 6]);
    assert_eq!(kept(&host, "spoke").len(), 6);
    assert!(held(&place).is_empty());
    let last = checks(&place).pop().unwrap();
    let prompt = last["prompt"].as_str().unwrap();
    assert!(
        prompt.contains("over all their chats together: 5."),
        "{prompt}"
    );
    assert!(prompt.contains(&format!("#{session}: {FOUND}")), "{prompt}");

    // Lingering looks when the Host starts.
    set(
        &host,
        &json!({"second_thought_enabled": false, "lingering_enabled": true, "daily_budget": 0}),
    );
    host.kill();
    let host = place.start_in("", &[], &world);
    wait_for("Lingering's tap", || {
        taps(&host, &session, "lingering").len() == 1
    });
    wait_for("its count", || {
        host.get("/proactive-settings")["taps_today"] == 7
    });
}

/// What an older Host held because the day's taps were spent is judged and said once this one
/// runs, though that Host stored a cap and the day has had as many.
#[test]
fn a_finding_held_for_a_spent_budget_before_the_update_is_said_after_it() {
    let place = Place::new("proactive-spent");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE);
    let world = [("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap())];
    let host = place.start_in("", &[], &world);
    let made = host.post("/agents", json!({"name": "Reader", "backend": "claude"}));
    let session = made["session"].as_str().unwrap().to_owned();
    let start = hour();
    set(
        &host,
        &json!({"second_thought_enabled": true, "audit_log": true,
                "quiet_hours_start": start, "quiet_hours_end": (start + 2) % 24}),
    );
    host.send(&session, "What is here?", "spent-1");
    wait_for("the finding that waits", || held(&place).len() == 1);
    host.kill();
    let mut waits = held(&place);
    waits[0]["because"] = json!("daily budget spent");
    let data = place.root.join("data");
    std::fs::write(
        data.join("proactive-held.json"),
        serde_json::to_vec(&waits).unwrap(),
    )
    .unwrap();

    // In quiet hours it waits on.
    let host = place.start_in("", &[], &world);
    std::thread::sleep(A_LOOK);
    assert!(spoken(&host, &session).is_empty());
    assert_eq!(held(&place), waits);
    set(
        &host,
        &json!({"quiet_hours_start": 0, "quiet_hours_end": 0}),
    );
    wait_a_minute("the finding in the chat", || {
        spoken(&host, &session) == [ANEW]
    });
    wait_for("the end of its wait", || held(&place).is_empty());
    let judged = released(&place);
    assert_eq!(judged.len(), 1, "{judged:?}");
    assert!(judged[0].contains("held_because=\"daily budget spent\""));
}

/// What no longer matters once it may be said, or was turned off while it waited, is let go of and
/// is no tap.
#[test]
fn a_held_finding_that_is_moot_or_turned_off_is_let_go_and_never_said() {
    let place = Place::new("proactive-moot");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE);
    let world = [("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap())];
    let host = place.start_in("", &[], &world);
    let made = host.post("/agents", json!({"name": "Reader", "backend": "claude"}));
    let session = made["session"].as_str().unwrap().to_owned();
    let start = hour();
    let quiet = json!({"second_thought_enabled": true, "audit_log": true,
                       "quiet_hours_start": start, "quiet_hours_end": (start + 2) % 24});
    set(&host, &quiet);
    host.send(&session, "What is here?", "moot-1");
    wait_for("the finding that waits", || held(&place).len() == 1);
    std::fs::write(place.root.join("moot"), "").unwrap();
    set(
        &host,
        &json!({"quiet_hours_start": 0, "quiet_hours_end": 0}),
    );
    wait_a_minute("the judgement", || {
        kept(&host, "silent: no longer matters").len() == 1
    });
    assert!(held(&place).is_empty());

    set(&host, &quiet);
    host.send(&session, "And this?", "moot-2");
    wait_for("the next finding that waits", || held(&place).len() == 1);
    set(&host, &json!({"second_thought_enabled": false}));
    wait_a_minute("the finding to be dropped", || {
        kept(&host, "dropped: turned off").len() == 1
    });
    assert!(held(&place).is_empty());
    assert_eq!(released(&place).len(), 1);
    assert!(spoken(&host, &session).is_empty());
    assert_eq!(host.get("/proactive-settings")["taps_today"], 0);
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
