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

/// The Janitor is switched off and on again while a check reads the accounts. That check ends there,
/// and the next one begins at once.
#[test]
fn a_check_whose_janitor_is_set_anew_meanwhile_keeps_no_other_from_beginning() {
    let place = Place::new("hotseat-set-anew");
    let hotseat = place.root.join("hotseat");
    // What it was asked for, in `asked`. It answers about Codex only once there is `goes-on`.
    program(
        &hotseat,
        r#"#!/bin/sh
here=$(dirname "$0")
printf '%s\n' "$1" >> "$here/asked"
case "$1" in
list) printf '%s\n' '{"accounts":[{"alias":"current","is_active":true,"usage":{"used_5h":0.3,"used_7d":0.1}}]}' ;;
codex)
  until [ -e "$here/goes-on" ]; do sleep 0.05; done
  printf '%s\n' '{"accounts":[]}'
  ;;
*) exit 2 ;;
esac
"#,
    );
    let host = place.start_in(
        "",
        &[
            "--accounts",
            "select",
            "--seats-tool",
            hotseat.to_str().unwrap(),
            "--janitors-checked-every-ms",
            "100",
        ],
        &[("CLARP_CODEX_PROGRAM", "/bin/false")],
    );
    let asked = |what: &str| {
        let asked = std::fs::read_to_string(place.root.join("asked")).unwrap_or_default();
        asked.lines().filter(|line| *line == what).count()
    };
    let scanner = host.post("/agents", json!({"name":"Scanner","backend":"codex"}))["session"]
        .as_str()
        .unwrap()
        .to_string();
    host.post(
        "/janitors",
        json!({"session":scanner,"template_id":"account-hotseat"}),
    );
    let enable = |on: bool| {
        let revision = host.get(&format!("/janitors/{scanner}"))["janitor"]["revision"].clone();
        let set = host.post(
            &format!("/janitors/{scanner}/enabled"),
            json!({"enabled":on,"expected_revision":revision}),
        );
        assert_eq!(set["janitor"]["enabled"], on, "{set}");
    };
    enable(true);
    wait_for("a check to read the accounts", || asked("codex") == 1);
    let before = asked("list");
    enable(false);
    enable(true);
    std::fs::write(place.root.join("goes-on"), "").unwrap();
    wait_for("the next check to begin", || asked("list") > before);
}

#[test]
fn bundled_hotseat_only_reads_multi_profile_services_on_request_and_needs_owner_opt_in() {
    let place = Place::new("bundled-hotseat");
    let tool = seat_tool(&place);
    seats_said(&place);
    let config = place.root.join("synthetic codex");
    let profile = |name: &str| {
        let path = config.join("profiles").join(name);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("auth.json"), b"synthetic").unwrap();
    };
    profile("one");
    let world = [("CODEX_HOME", config.to_str().unwrap())];
    let start = |mode| {
        place.start_in(
            "owner",
            &[
                "--accounts",
                mode,
                "--bundled-seats-tool",
                tool.to_str().unwrap(),
            ],
            &world,
        )
    };
    let calls = place.root.join("seat-tool.asked");
    let enabled = |host: &Host| {
        host.get("/server-info")["contract"]["features"]["hotseat_desk_actions"] == 86
    };
    let offered = |host: &Host| {
        host.get("/janitors")["templates"]
            .as_array()
            .unwrap()
            .iter()
            .find(|job| job["id"] == "account-hotseat")
            .expect("keep the descriptor for existing jobs")["creatable"]
            != false
    };
    let confirm = json!({"enabled":true});
    let host = start("none");
    assert!(host.get("/server-info")["contract"]["features"]["hotseat_desk"].is_null());
    host.get("/hotseat/desk?refresh=1");
    assert!(!calls.exists());
    profile("two");
    assert!(!enabled(&host) && !offered(&host));
    assert!(!calls.exists());
    let desk = host.get("/hotseat/desk?refresh=1");
    assert_eq!(desk["switching"]["saved"]["codex"], 2);
    assert_eq!(desk["switching"]["can_enable"], true);
    assert_eq!(desk["switching"]["janitor_resumes"], false);
    let (limited, _) = pair(&host, "Watch", "limited");
    for caller in [limited, clarp_host::tool_token("owner")] {
        assert_eq!(
            host.ask_as(&caller, "POST", "/hotseat/switching", Some(&confirm))
                .0,
            403
        );
        assert!(!enabled(&host));
    }
    assert_eq!(std::fs::read_to_string(&calls).unwrap().lines().count(), 3);
    assert_eq!(
        host.post("/hotseat/switching", confirm.clone())["enabled"],
        true
    );
    assert!(enabled(&host) && offered(&host));
    drop(host);
    let host = start("none");
    assert!(enabled(&host) && offered(&host));
    std::fs::remove_file(&tool).unwrap();
    assert!(!enabled(&host) && !offered(&host));
    assert_eq!(host.get("/hotseat/desk")["switching"]["reason"], "missing");
    drop(host);
    seat_tool(&place);
    let host = start("follow");
    assert!(!enabled(&host) && !offered(&host));
    assert_eq!(
        host.ask("POST", "/hotseat/switching", Some(&confirm)).0,
        409
    );
}

#[test]
fn bundled_hotseat_does_not_resume_a_previously_enabled_janitor_until_the_owner_chooses() {
    let place = Place::new("bundled-hotseat-janitor");
    let tool = place.root.join("synthetic-tool");
    program(
        &tool,
        r#"#!/bin/sh
echo "$1 ${HOTSEAT_SNAPSHOT_PROVIDERS:-all}" >> "$(dirname "$0")/calls"
if [ ! -e "$(dirname "$0")/first" ]; then touch "$(dirname "$0")/first"; exit 1; fi
printf '%s\n' '{"accounts":[]}'
"#,
    );
    let root = place.root.join("synthetic-codex");
    for p in ["first", "other"] {
        let dir = root.join("profiles").join(p);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("auth.json"), b"synthetic").unwrap();
    }
    let clock = place.root.join("clock");
    let launch = |flag, interval| {
        place.start_in(
            "owner",
            &[
                "--accounts",
                "select",
                flag,
                tool.to_str().unwrap(),
                "--janitors-checked-every-ms",
                interval,
            ],
            &[
                ("CODEX_HOME", root.to_str().unwrap()),
                ("CLARP_TEST_CLOCK_OFFSET_FILE", clock.to_str().unwrap()),
            ],
        )
    };
    let seed = launch("--seats-tool", "600000");
    let owner = seed.post("/agents", json!({"name":"Scanner","backend":"codex"}))["session"]
        .as_str()
        .unwrap()
        .to_owned();
    let job = seed.post(
        "/janitors",
        json!({"session":owner,"template_id":"account-hotseat"}),
    );
    let path = format!("/janitors/{owner}");
    seed.post(
        &format!("{path}/enabled"),
        json!({"enabled":true,"expected_revision":job["janitor"]["revision"]}),
    );
    drop(seed);
    let host = launch("--bundled-seats-tool", "50");
    std::thread::sleep(Duration::from_millis(350));
    let job = host.get(&path);
    assert_eq!(job["janitor"]["health"], "needs_attention");
    assert!(
        job["janitor"]["last_error"]
            .as_str()
            .unwrap()
            .contains("Accounts")
    );
    assert_eq!(
        host.get("/hotseat/desk")["switching"]["janitor_resumes"],
        true
    );
    let calls = place.root.join("calls");
    assert!(!calls.exists());
    assert_eq!(
        host.post("/hotseat/switching", json!({"enabled":true}))["enabled"],
        true
    );
    wait_for("the enabled switcher to read Codex", || calls.exists());
    wait_for("a failed reading", || {
        host.get("/hotseat/desk")["switching"]["reason"] == "failed"
    });
    wait_for("the first attempt to end", || {
        host.get(&path)["janitor"]["current_run_id"].is_null()
    });
    std::fs::write(&clock, "86400000").unwrap();
    wait_for("a scheduled retry without a manual refresh", || {
        host.get("/hotseat/desk")["switching"]["enabled"] == true
    });
    let asked = std::fs::read_to_string(calls).unwrap();
    assert!(asked.lines().count() >= 2);
    assert!(
        !asked.is_empty() && asked.lines().all(|line| line == "codex codex"),
        "{asked}"
    );
}

#[test]
fn hotseat_demand_failed_snapshot_does_not_disable_an_owner_tool() {
    let place = Place::new("owner-hotseat-error");
    let tool = place.root.join("owner-tool");
    program(
        &tool,
        r#"#!/bin/sh
case "$1" in
tui) exit 1 ;;
codex-account) touch "$(dirname "$0")/confirmed" ;;
*) echo '{"accounts":[]}' ;;
esac
"#,
    );
    let host = place.start_with(
        "",
        &[
            "--accounts",
            "select",
            "--seats-tool",
            tool.to_str().unwrap(),
        ],
    );
    assert!(host.get("/hotseat/desk?refresh=1")["error"].is_string());
    assert_eq!(
        host.get("/server-info")["contract"]["features"]["hotseat_desk_actions"],
        86
    );
    let answer = host.post(
        "/hotseat/switch",
        json!({"provider":"codex","alias":"saved"}),
    );
    assert_eq!(answer["switched"], true);
    assert!(place.root.join("confirmed").is_file());
}

#[test]
fn hotseat_demand_one_broken_provider_does_not_disable_the_other() {
    let place = Place::new("private-hotseat-error");
    let tool = seat_tool(&place);
    seats_said(&place);
    let root = place.root.join("synthetic");
    for name in ["one", "two"] {
        let dir = root.join("profiles").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        for file in ["credentials.json", "auth.json"] {
            std::fs::write(dir.join(file), b"fixture").unwrap();
        }
    }
    std::fs::write(
        place.root.join("list.said"),
        r#"{"accounts":[],"codex":null}"#,
    )
    .unwrap();
    let host = place.start_in(
        "owner",
        &["--bundled-seats-tool", tool.to_str().unwrap()],
        &[
            ("CODEX_HOME", root.to_str().unwrap()),
            ("CLAUDE_CONFIG_DIR", root.to_str().unwrap()),
        ],
    );
    assert_eq!(
        host.get("/hotseat/desk?refresh=1")["switching"]["failed_providers"],
        json!(["codex"])
    );
    assert_eq!(
        host.post("/hotseat/switching", json!({"enabled":true}))["enabled"],
        true
    );
    assert_eq!(
        host.ask(
            "POST",
            "/hotseat/switch",
            Some(&json!({"provider":"codex","alias":"backup"}))
        )
        .0,
        503
    );
    assert_eq!(
        host.get("/server-info")["contract"]["features"]["hotseat_desk_actions"],
        86
    );
}

#[test]
fn hotseat_demand_one_profile_with_an_owner_tool_is_not_a_read_failure() {
    let place = Place::new("one-owner-profile");
    let root = place.root.join("synthetic-codex");
    let profile = root.join("profiles/only");
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::write(profile.join("auth.json"), "fixture").unwrap();
    let tool = seat_tool(&place);
    let host = place.start_in(
        "owner",
        &["--accounts", "none", "--seats-tool", tool.to_str().unwrap()],
        &[("CODEX_HOME", root.to_str().unwrap())],
    );
    let state = &host.get("/hotseat/desk")["switching"];
    assert_eq!(state["reason"], "one");
    assert_eq!(state["can_enable"], false);
    assert!(seats_asked(&place).is_empty());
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

#[test]
fn one_automatic_check_waits_for_a_gap_between_turns_while_the_desk_keeps_reading() {
    let place = Place::new("hotseat-automatic-gap");
    let tool = seat_tool(&place);
    seats_said(&place);
    std::fs::write(
        place.root.join("codex.said"),
        r#"{"accounts":[{"alias":"current","is_active":true,"usage":{"worst_used":1.0}},{"alias":"backup","usage":{"worst_used":0.05}}]}"#,
    ).unwrap();
    std::fs::write(place.root.join("codex-account.said"), "changed").unwrap();
    // A read that takes longer than the app can wait must return the desk
    // in time and keep running. The login remains in use throughout.
    std::fs::write(place.root.join("tui.slow"), "49").unwrap();
    let host = place.start_with(
        "",
        &[
            "--accounts",
            "select",
            "--seats-tool",
            tool.to_str().unwrap(),
            "--janitors-checked-every-ms",
            "100",
        ],
    );
    let scanner = host.post("/agents", json!({"name":"Scanner","backend":"codex"}))["session"]
        .as_str()
        .unwrap()
        .to_string();
    let job = host.post(
        "/janitors",
        json!({"session":scanner,"template_id":"account-hotseat"}),
    );
    let start_turn = || {
        let file = std::fs::File::create(place.root.join("data/account-codex.lock")).unwrap();
        file.try_lock_shared()
            .expect("a pending switch cannot hold up a new turn");
        file
    };
    let mut turn = start_turn();
    let enabled = host.post(
        &format!("/janitors/{scanner}/enabled"),
        json!({"enabled":true,"expected_revision":job["janitor"]["revision"]}),
    );
    assert_eq!(enabled["janitor"]["enabled"], true);
    let calls = |prefix: &str| {
        seats_asked(&place)
            .iter()
            .filter(|s| s.starts_with(prefix))
            .count()
    };
    wait_for("the scheduled Codex read", || calls("codex ") == 1);
    let began = Instant::now();
    std::thread::scope(|scope| {
        let read = scope.spawn(|| {
            let mut stream = TcpStream::connect(&host.address).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(45)))
                .unwrap();
            write!(
                stream,
                "GET /hotseat/desk?refresh=1 HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            let mut answer = String::new();
            stream.read_to_string(&mut answer).unwrap();
            let (head, body) = answer.split_once("\r\n\r\n").unwrap();
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            let desk: Value = serde_json::from_str(body).unwrap();
            assert_eq!(desk["refreshing"], true);
            assert!(began.elapsed() >= Duration::from_secs(39));
        });
        wait_for("the snapshot during a pending switch", || {
            calls("tui ") == 1
        });
        while began.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_secs(2));
            // Overlap the end of each turn with the next one's shared lock.
            let next = start_turn();
            drop(std::mem::replace(&mut turn, next));
            assert_eq!(calls("codex-account "), 0);
            host.get("/hotseat/desk");
        }
        read.join().unwrap();
    });
    assert!(host.get("/hotseat/desk")["live_read_at"].is_number());
    drop(turn);
    wait_for("the original check to switch", || {
        calls("codex-account ") == 1
    });
    assert_eq!(calls("codex "), 2, "one quota read and one active check");
}

#[test]
fn a_busy_login_keeps_both_checks_on_schedule() {
    let place = Place::new("hotseat-busy");
    let tool = place.root.join("seat-tool");
    let clock = place.root.join("offset");
    program(
        &tool,
        r#"#!/bin/sh
here="$(dirname "$0")"
case "$1" in
list)
  if [ -f "$here/changed" ]; then
    echo '{"accounts":[{"alias":"backup","is_active":true}]}'
  else
    echo '{"accounts":[{"alias":"current","is_active":true,"usage":{"used_5h":0.9,"used_7d":0.1}},{"alias":"backup","usage":{"used_5h":0.1,"used_7d":0.1}}]}'
    if [ -f "$here/change-after-read" ]; then touch "$here/changed"; fi
  fi ;;
codex) echo '{"accounts":[{"alias":"current","is_active":true,"usage":{"worst_used":0.1}}]}' ;;
switch) touch "$here/switched"; echo '{"switched":true}' ;;
*) exit 2 ;;
esac
"#,
    );
    let host = place.start_in(
        "",
        &[
            "--accounts",
            "select",
            "--seats-tool",
            tool.to_str().unwrap(),
            "--janitors-checked-every-ms",
            "100",
        ],
        &[("CLARP_TEST_CLOCK_OFFSET_FILE", clock.to_str().unwrap())],
    );
    let scanner = host.post("/agents", json!({"name":"Scanner","backend":"codex"}))["session"]
        .as_str()
        .unwrap()
        .to_string();
    let job = host.post(
        "/janitors",
        json!({"session":scanner,"template_id":"account-hotseat",
            "options":{"interval_seconds":300,"max_interval_seconds":1200}}),
    );
    let path = format!("/janitors/{scanner}");
    let runs = || host.get(&format!("{path}/runs?limit=10"))["runs"].clone();
    let finished = |tool: &str| {
        runs()
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| {
                r["configuration"]["context"]["summary"] == tool && r["finished_at"].is_number()
            })
            .cloned()
            .collect::<Vec<_>>()
    };
    std::thread::scope(|scope| {
        // An active turn holds the login while a manual switch owns the provider queue.
        let turn = std::fs::File::create(place.root.join("data/account-claude.lock")).unwrap();
        turn.lock_shared().unwrap();
        let manual = scope.spawn(|| {
            host.ask(
                "POST",
                "/hotseat/switch",
                Some(&json!({"provider":"claude","alias":"current"})),
            )
        });
        wait_for("manual switch waiting for the login", || {
            host.get("/hotseat/desk")["switches"][0]["waiting_for"] == "login"
        });
        host.post(
            &format!("{path}/enabled"),
            json!({"enabled":true,"expected_revision":job["janitor"]["revision"]}),
        );
        wait_for("both providers' first checks", || {
            !finished("claude").is_empty() && !finished("codex").is_empty()
        });
        assert_eq!(finished("codex")[0]["status"], "completed");
        let first = &finished("claude")[0];
        assert_eq!(first["status"], "failed", "{first}");
        assert_eq!(first["demand_result"]["reason"], "login_busy");
        let lane = &host.get(&path)["janitor"]["cadence"][0];
        assert_eq!(lane["last_activity"], "failed");
        assert_eq!(lane["current_interval_seconds"], 300);
        std::fs::write(&clock, "301000").unwrap();
        wait_for("the next check while still busy", || {
            finished("claude").len() == 2
        });
        assert!(
            finished("claude")
                .iter()
                .all(|r| r["demand_result"]["reason"] == "login_busy")
        );
        drop(turn);
        assert_eq!(manual.join().unwrap().1["reason"], "already_active");
    });
    // A new active account found at the locked recheck supersedes the decision.
    std::fs::write(place.root.join("change-after-read"), "").unwrap();
    std::fs::write(clock, "602000").unwrap();
    wait_for("the superseded check", || finished("claude").len() == 3);
    let last = &finished("claude")[0];
    assert_eq!(last["status"], "completed", "{last}");
    assert_eq!(last["demand_result"]["status"], "noop");
    assert_ne!(last["demand_result"]["reason"], "login_busy");
    assert!(place.root.join("changed").exists());
    assert!(!place.root.join("switched").exists());
    assert!(
        host.get("/hotseat/status")["actions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|action| action["provider"] != "claude")
    );
}

#[cfg(target_os = "linux")]
#[test]
fn personal_turn_can_enable_bundled_switching_without_owner_credentials() {
    let place = Place::new("accounts-personal");
    let seat = seat_tool(&place);
    seats_said(&place);
    let config = place.root.join("synthetic-codex");
    for name in ["first", "second"] {
        let dir = config.join("profiles").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("auth.json"), b"synthetic").unwrap();
    }
    let at = super::agent_capabilities::scene_started(
        &place,
        &[
            "--accounts",
            "none",
            "--bundled-seats-tool",
            seat.to_str().unwrap(),
        ],
        &[("CODEX_HOME", config.to_str().unwrap())],
    );
    let body = json!({"enabled":true});
    assert_eq!(at.from("", "POST", "/hotseat/switching", &body).0, 403);
    assert_eq!(
        at.from("invalid", "POST", "/hotseat/switching", &body).0,
        403
    );
    let desk = at.said(&place, &["pod-admin", "accounts", "desk"]);
    assert_eq!(desk["switching"]["can_enable"], true);
    assert_eq!(
        at.said(&place, &["pod-admin", "accounts", "enable-switching"])["enabled"],
        true
    );
    assert_eq!(at.host.get("/hotseat/desk")["switching"]["enabled"], true);
    assert_eq!(
        at.said(&place, &["pod-admin", "accounts", "disable-switching"])["enabled"],
        false
    );
    let log = at.said(&place, &["pod-admin", "actions"]);
    assert_eq!(log["actions"][0]["action"], "accounts disable-switching");
    assert_eq!(log["actions"][1]["action"], "accounts enable-switching");
    assert_eq!(log["actions"][0]["session"], at.open);
    assert!(!log.to_string().contains("synthetic"));
    drop(at);
    let again = place.start_in(
        "owner",
        &[
            "--accounts",
            "none",
            "--bundled-seats-tool",
            seat.to_str().unwrap(),
        ],
        &[("CODEX_HOME", config.to_str().unwrap())],
    );
    let desk = again.get("/hotseat/desk");
    assert_eq!(desk["switching"]["enabled"], false);
    assert_eq!(desk["switching"]["saved"]["codex"], 2);
}
