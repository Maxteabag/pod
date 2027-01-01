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
            .any(|job| job["id"] == "account-hotseat")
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
    assert!(
        host.get("/hotseat/desk")["switching"]["message"]
            .as_str()
            .unwrap()
            .contains("could not read")
    );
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
printf '%s\n' '{"accounts":[]}'
"#,
    );
    let root = place.root.join("synthetic-codex");
    for p in ["first", "other"] {
        let dir = root.join("profiles").join(p);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("auth.json"), b"synthetic").unwrap();
    }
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
            &[("CODEX_HOME", root.to_str().unwrap())],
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
    let calls = place.root.join("calls");
    assert!(!calls.exists());
    assert_eq!(
        host.post("/hotseat/switching", json!({"enabled":true}))["enabled"],
        true
    );
    wait_for("the enabled switcher to read Codex", || calls.exists());
    let asked = std::fs::read_to_string(calls).unwrap();
    assert!(
        !asked.is_empty() && asked.lines().all(|line| line == "codex codex"),
        "{asked}"
    );
}
