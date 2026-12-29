//! Lingering: what it reads, what it keeps, and the chat it taps.

use super::*;

#[test]
fn lingering_reads_the_new_exchanges_once_keeps_its_notebook_and_taps_the_chat_it_is_about() {
    let place = Place::new("lingering");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE);
    let relay = StandInRelay::start();
    let relayed = format!("http://{}", relay.address);
    let args = ["--push-relay", relayed.as_str()];
    let world = [
        ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
        ("CLARP_ATTENTION_ARBITER", "off"),
    ];
    let host = place.start_in("lingering-owner", &args, &world);
    let made = host.post("/agents", json!({"name": "Reader", "backend": "claude"}));
    let session = made["session"].as_str().unwrap().to_owned();
    phone(&host, &session);
    let (status, changed) = host.ask(
        "PUT",
        "/proactive-settings",
        Some(
            &json!({"lingering_enabled": true, "quiet_hours_start": 0, "quiet_hours_end": 0,
                     "audit_log": true}),
        ),
    );
    assert_eq!(status, 200, "{changed}");
    assert_eq!(changed["lingering_enabled"], true);
    assert_eq!(changed["second_thought_enabled"], false);
    host.send(&session, "What is here?", "lingering-1");
    wait_for("the turn", || host.state(&session) == "done");
    // It thinks when it starts, and then not again for hours.
    host.kill();
    let host = place.start_in("lingering-owner", &args, &world);
    wait_for("the tap in the chat", || {
        host.turns(&session)
            .iter()
            .any(|row| row["proactive"] == "lingering")
    });
    let turns = host.turns(&session);
    let tap = turns
        .iter()
        .find(|row| row["proactive"] == "lingering")
        .unwrap();
    assert_eq!(tap["text"], "Worth a look: the README.");
    assert_eq!(tap["origin"], "system");
    // The tap reaches the owner's phone and opens its chat.
    wait_for("the tap's push", || !tap_pushes(&relay).is_empty());
    let pushes = tap_pushes(&relay);
    assert_eq!(pushes.len(), 1, "{pushes:?}");
    let tap_id = tap["id"].as_str().unwrap();
    assert_tap_push(
        &pushes[0],
        &host,
        &session,
        tap_id,
        "Worth a look: the README.",
    );
    let asked = checks(&place);
    assert_eq!(
        asked.len(),
        1,
        "Second Thought is off: only Lingering asked"
    );
    // It has all an agent's turn has, as no agent: its tools reach this Host.
    let argv = words(&asked[0]["argv"]);
    assert_full_access(&argv);
    let told = &asked[0]["told"];
    assert_eq!(told["CLARP_SESSION"], "");
    assert_eq!(told["CLARP_PROVIDER_TURN"], "");
    assert_ne!(told["CLARP_HOST_ADDR"], "");
    let prompt = asked[0]["prompt"].as_str().unwrap();
    assert!(prompt.contains("`pod-sub-agent`"), "{prompt}");
    assert!(prompt.contains("send an email or message"), "{prompt}");
    let persona = row(&host, &session)["persona"].as_str().unwrap().to_owned();
    assert!(
        prompt.contains(&format!("#{session}: {persona}, in ")),
        "{prompt}"
    );
    assert!(
        prompt.contains(&format!("] #{session}\nUser: What is here?")),
        "{prompt}"
    );
    assert!(prompt.contains("Agent (excerpt): One file."), "{prompt}");
    let data = place.root.join("data");
    assert_eq!(
        std::fs::read_to_string(data.join("lingering-notebook.md")).unwrap(),
        "# Notes\n- the user looked at the files"
    );
    assert_eq!(host.get("/proactive-settings")["taps_today"], 1);
    // The push goes out before the log is written.
    let log = || host.get("/proactive-audit")["entries"].clone();
    wait_for("the log", || {
        log().as_array().is_some_and(|kept| !kept.is_empty())
    });
    let kept = &log();
    assert_eq!(kept.as_array().unwrap().len(), 1, "{kept}");
    assert_eq!(kept[0]["track"], "lingering");
    assert_eq!(kept[0]["session"], session.as_str());
    assert_eq!(kept[0]["outcome"], "spoke");
    assert_eq!(kept[0]["private_note"], "the README is new");
    assert_eq!(kept[0]["message_preview"], "Worth a look: the README.");
    assert!(kept[0].get("turn_id").is_none(), "{kept}");
    host.kill();
    let host = place.start_in("lingering-owner", &args, &world);
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(checks(&place).len(), 1);
    assert_eq!(taps(&host, &session, "lingering").len(), 1);
    host.kill();
    // On another day it thinks again though the user said nothing more: what it remembers may
    // meet the date. It is told what it told them, and not what it has read.
    let state = data.join("proactive-state.json");
    let mut ledger: Value =
        serde_json::from_str(&std::fs::read_to_string(&state).unwrap()).unwrap();
    let last = ledger["last_sweep_ms"].as_i64().unwrap();
    ledger["last_sweep_ms"] = json!(last - 2 * 24 * 60 * 60 * 1000);
    std::fs::write(&state, ledger.to_string()).unwrap();
    let _host = place.start_in("lingering-owner", &args, &world);
    wait_for("the thought of a new day", || checks(&place).len() == 2);
    let asked = checks(&place);
    let prompt = asked[1]["prompt"].as_str().unwrap();
    assert!(
        prompt.contains(&format!(
            "] #{session}\nYou told the user: Worth a look: the README."
        )),
        "{prompt}"
    );
    assert!(!prompt.contains("User: What is here?"), "{prompt}");
    assert!(
        prompt.contains("- the user looked at the files"),
        "{prompt}"
    );
}
