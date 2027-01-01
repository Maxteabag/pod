use super::*;

#[test]
fn hotseat_demand_includes_the_default_model_of_an_unconfigured_agent() {
    let place = Place::new("hotseat-demand-model");
    let hotseat = place.root.join("hotseat");
    program(
        &hotseat,
        r#"#!/bin/sh
case "$1" in
list)
  printf '%s\n' '{"accounts":[{"alias":"current","is_active":true,"usage":{"used_5h":0.3,"used_7d":0.1,"blocked_models":["Fable"]}},{"alias":"backup","usage":{"used_5h":0.4,"used_7d":0.1}}]}'
  ;;
codex) printf '%s\n' '{"accounts":[]}' ;;
switch)
  [ "$2" = backup ] || exit 2
  touch "$(dirname "$0")/switched"
  rm -f "$(dirname "$0")/out"
  printf '%s\n' '{"switched":true}'
  ;;
*) exit 2 ;;
esac
"#,
    );
    let (claude, out, _) = claude_that_is_out(&place);
    let owner_file = place.root.join("owners.toml");
    std::fs::write(&owner_file, "[agents]\nclaude_model = \"fable\"\n").unwrap();
    let host = place.start_in(
        "",
        &[
            "--accounts",
            "select",
            "--seats-tool",
            hotseat.to_str().unwrap(),
            "--speech-keys",
            owner_file.to_str().unwrap(),
            "--janitors-checked-every-ms",
            "100",
        ],
        &[
            ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
            ("CLARP_CODEX_PROGRAM", "/bin/false"),
            ("ANTHROPIC_MODEL", "fable"),
        ],
    );
    let worker = host.post(
        "/agents",
        json!({"name":"Default worker","backend":"claude"}),
    )["session"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        host.post("/agent-llm", json!({"session":worker,"model":""}))["model"],
        ""
    );
    std::fs::write(out, "").unwrap();
    host.send(&worker, "first turn on the default model", "demand-344");
    wait_for("the turn to park", || {
        host.get("/agents/snapshot")["agents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["session"] == worker && row["live_activity"]["state"] == "limited")
    });

    let scanner = host.post("/agents", json!({"name":"Scanner","backend":"codex"}))["session"]
        .as_str()
        .unwrap()
        .to_string();
    let job = host.post(
        "/janitors",
        json!({"session":scanner,"template_id":"account-hotseat"}),
    );
    let enabled = host.post(
        &format!("/janitors/{scanner}/enabled"),
        json!({"enabled":true,"expected_revision":job["janitor"]["revision"]}),
    );
    assert_eq!(enabled["janitor"]["enabled"], true);
    wait_for(
        "Hotseat to switch for Fable despite healthy general quota",
        || place.root.join("switched").exists(),
    );
    wait_for("the parked default-model turn to complete", || {
        host.state(&worker) == "done"
    });
}

#[test]
fn a_pending_switch_does_not_block_turns_behind_a_snapshot() {
    let place = Place::new("hotseat-lock-order");
    let tool = seat_tool(&place);
    seats_said(&place);
    std::fs::write(place.root.join("tui.slow"), "2").unwrap();
    let host = place.start_with(
        "",
        &[
            "--accounts",
            "select",
            "--seats-tool",
            tool.to_str().unwrap(),
        ],
    );
    let lock = std::fs::File::create(place.root.join("data/account-codex.lock")).unwrap();
    std::thread::scope(|scope| {
        let reading = scope.spawn(|| host.get("/hotseat/desk?refresh=1"));
        wait_for("snapshot", || {
            seats_asked(&place).iter().any(|s| s.starts_with("tui "))
        });
        let switching = scope.spawn(|| {
            host.ask(
                "POST",
                "/hotseat/switch",
                Some(&json!({"provider":"codex","alias":"other"})),
            )
        });
        wait_for("switch queued", || {
            host.get("/hotseat/desk")["switches"][0]["state"] == "running"
        });
        assert!(!reading.is_finished());
        lock.try_lock_shared()
            .expect("the reading should not stall a turn");
        lock.unlock().unwrap();
        reading.join().unwrap();
        switching.join().unwrap();
    });
}

#[test]
fn a_switch_waiting_for_a_running_turn_does_not_stop_readings() {
    let place = Place::new("review-guard-held");
    let tool = seat_tool(&place);
    seats_said(&place);
    let host = place.start_with(
        "",
        &[
            "--accounts",
            "select",
            "--seats-tool",
            tool.to_str().unwrap(),
        ],
    );
    // Stands for a Codex turn at work: it holds the login lock shared until it ends.
    std::thread::scope(|scope| {
        let turn = std::fs::File::create(place.root.join("data/account-codex.lock")).unwrap();
        turn.lock_shared().unwrap();
        let switching = scope.spawn(|| {
            host.ask(
                "POST",
                "/hotseat/switch",
                Some(&json!({"provider":"codex","alias":"other"})),
            )
        });
        wait_for("switch queued", || {
            host.get("/hotseat/desk")["switches"][0]["state"] == "running"
        });
        std::thread::sleep(Duration::from_millis(500));
        let reading = scope.spawn(|| host.get("/hotseat/desk?refresh=1"));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while !reading.is_finished() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let asked = seats_asked(&place);
        let pending = host.get("/hotseat/desk");
        // The active login may have changed while the switch waited.
        std::fs::write(
            place.root.join("codex.said"),
            r#"{"accounts":[{"alias":"other","active":true,"is_active":true}]}"#,
        )
        .unwrap();
        turn.unlock().unwrap();
        reading.join().unwrap();
        let (_, answer) = switching.join().unwrap();
        assert!(
            asked.iter().any(|s| s.starts_with("tui ")),
            "no reading in 8 s: {asked:?}"
        );
        assert_eq!(pending["switches"][0]["waiting_for"], "login");
        assert_eq!(answer["reason"], "already_active", "{answer}");
    });
}
