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
fn a_busy_login_does_not_stop_either_switcher_interval() {
    let place = Place::new("switcher-contention");
    let tool = place.root.join("seat-tool");
    program(
        &tool,
        r#"#!/bin/sh
case "$1" in
list)
  printf '%s\n' '{"accounts":[{"alias":"current","is_active":true,"usage":{"used_5h":0.9,"used_7d":0.1}},{"alias":"backup","usage":{"used_5h":0.1,"used_7d":0.1}}]}'
  ;;
codex) printf '%s\n' '{"accounts":[]}' ;;
switch)
  echo "$2" >> "$(dirname "$0")/switched"
  printf '%s\n' '{"switched":true}'
  ;;
*) exit 2 ;;
esac
"#,
    );
    let clock = place.root.join("offset");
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
        &[
            ("CLARP_TEST_CLOCK_OFFSET_FILE", clock.to_str().unwrap()),
            ("CLARP_CLAUDE_PROGRAM", "/bin/false"),
            ("CLARP_CODEX_PROGRAM", "/bin/false"),
        ],
    );
    // A running turn keeps a shared lock until its tool exits.
    let login = std::fs::File::create(place.root.join("data/account-claude.lock")).unwrap();
    login.lock_shared().unwrap();
    let switched = place.root.join("switched");
    let scanner = host.post("/agents", json!({"name":"Scanner","backend":"codex"}))["session"]
        .as_str()
        .unwrap()
        .to_string();
    host.post(
        "/janitors",
        json!({"session":scanner,"template_id":"account-hotseat"}),
    );
    let path = format!("/janitors/{scanner}");
    let enable = |on: bool| {
        let revision = host.get(&path)["janitor"]["revision"].clone();
        let result = host.post(
            &format!("{path}/enabled"),
            json!({"enabled":on,"expected_revision":revision}),
        );
        assert_eq!(result["janitor"]["enabled"], on);
    };
    let runs = || host.get(&format!("{path}/runs?limit=10"))["runs"].clone();
    enable(true);
    wait_for("the first quota check", || {
        !runs().as_array().unwrap().is_empty()
    });
    // Advance past both the claim's expiry and the next five-minute check.
    std::fs::write(clock, "301000").unwrap();
    wait_for("both providers to keep running with a busy login", || {
        let receipts = runs();
        let receipts = receipts.as_array().unwrap();
        let finished = |tool: &str| {
            receipts
                .iter()
                .filter(|run| {
                    run["configuration"]["context"]["summary"] == tool && run["status"] != "running"
                })
                .count()
        };
        finished("claude") >= 2 && finished("codex") >= 1
    });
    assert!(runs().as_array().unwrap().iter().any(|run| {
        run["status"] == "failed" && run["demand_result"]["reason"] == "login_busy"
    }));
    assert!(!switched.exists());
    enable(false);
    drop(login);
    enable(true);
    wait_for("a fresh switch after re-enabling", || {
        std::fs::read_to_string(&switched).unwrap_or_default() == "backup\n"
    });
}
