//! Host `[modules]` manifest (`module_manifest`, contract 233), conditional subsystem/store
//! boot, and Linux systemd glibc allocator defaults (`MALLOC_ARENA_MAX=2`,
//! `MALLOC_TRIM_THRESHOLD_=131072`, `MALLOC_MMAP_THRESHOLD_=131072`).

use super::*;

#[test]
fn fresh_host_advertises_its_default_modules_and_contract_233() {
    let place = Place::new("modules-default-full");
    let host = place.start_with_token("modules-owner-token");

    let info = host.get("/server-info");
    assert!(
        info["contract"]["host"].as_u64().is_some_and(|n| n >= 233),
        "{info}"
    );
    assert_eq!(
        info["contract"]["features"]["module_manifest"], 233,
        "{info}"
    );
    let features = info["capabilities"]["features"].as_array().unwrap();
    assert!(features.contains(&json!("module_manifest")), "{info}");
    assert!(features.contains(&json!("message_search")), "{info}");
    assert!(features.contains(&json!("search_positions")), "{info}");

    // A fresh Host leaves Intentions off until the owner or organization enables it.
    let expected: Vec<&str> = clarp_host::modules::Module::ALL
        .iter()
        .filter(|module| **module != clarp_host::modules::Module::Intentions)
        .map(|module| module.key())
        .collect();
    assert_eq!(info["modules"], json!(expected), "{info}");

    // Limited paired devices also receive the Host's `modules` manifest on `/server-info`.
    let (limited_token, _) = pair(&host, "LimitedPhone", "limited");
    let (status, limited_info) = host.ask_as(&limited_token, "GET", "/server-info", None);
    assert_eq!(status, 200, "{limited_info}");
    assert_eq!(limited_info["modules"], json!(expected), "{limited_info}");
    assert_eq!(
        limited_info["contract"]["features"]["module_manifest"], 233,
        "{limited_info}"
    );

    // The default seeds built-in janitors and opens search.db.
    let janitors = host.get("/janitors")["janitors"].as_array().unwrap().len();
    // Recordings installs its own worker alongside the demand roles.
    assert_eq!(janitors, clarp_kernel::janitors::roles().len() + 1);
    wait_for("search.db created on default Host", || {
        place
            .root
            .join("data")
            .join("search")
            .join("search.db")
            .is_file()
    });
}

#[test]
fn oracle_managed_model_receipt_needs_the_oracle_module() {
    for (preset, enabled) in [("full", true), ("standard", false)] {
        let place = Place::new(&format!("oracle-model-{preset}"));
        let host = place.start_in(
            "modules-owner-token",
            &[],
            &[("CLARP_MODULES_PRESET", preset)],
        );
        let info = host.get("/server-info");
        let key = "oracle_managed_model_receipt";
        let names = info["capabilities"]["features"].as_array().unwrap();
        assert_eq!(names.contains(&json!(key)), enabled);
        assert_eq!(
            info["contract"]["features"][key].as_u64(),
            enabled.then_some(252)
        );
    }
}

#[test]
fn standard_preset_exposes_lean_manifest_and_skips_janitors() {
    let place = Place::new("modules-standard");
    let cfg_dir = place.root.join("cfg");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    std::fs::write(
        cfg_dir.join("config.toml"),
        "[modules]\npreset = \"standard\"\n",
    )
    .unwrap();

    let host = place.start_with("", &["--config", cfg_dir.to_str().unwrap()]);
    let info = host.get("/server-info");
    assert!(
        info["contract"]["host"].as_u64().is_some_and(|n| n >= 233),
        "{info}"
    );
    assert_eq!(
        info["contract"]["features"]["module_manifest"], 233,
        "{info}"
    );
    assert_eq!(
        info["modules"],
        json!(["chats", "core", "notifications", "settings", "updates"]),
        "{info}"
    );

    // `janitors` disabled: zero built-in janitor agents are auto-seeded at boot, and the
    // janitors' routes answer 404.
    assert_eq!(host.ask("GET", "/janitors", None).0, 404);
    let snapshot = host.get("/agents/snapshot");
    assert!(
        snapshot["agents"].as_array().unwrap().is_empty(),
        "{snapshot}"
    );

    // Core Chats messaging works normally under the lean `standard` profile.
    let ada = host.new_agent("Ada");
    host.send(&ada, "Hello lean host", "lean-1");
    wait_for("Ada answers under standard preset", || {
        host.turns(&ada).len() >= 2 && host.state(&ada) == "done"
    });
}

#[test]
fn minimal_preset_and_search_disabled_skip_search_db_and_keep_core_enabled() {
    let place = Place::new("modules-minimal-no-search");
    let cfg_dir = place.root.join("cfg");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    std::fs::write(
        cfg_dir.join("config.toml"),
        "[modules]\npreset = \"minimal\"\ndisable = [\"chats\", \"settings\", \"core\"]\nsearch = false\n",
    )
    .unwrap();

    let host = place.start_with("", &["--config", cfg_dir.to_str().unwrap()]);
    let info = host.get("/server-info");
    assert_eq!(
        info["modules"],
        json!(["chats", "core", "settings"]),
        "core modules must stay enabled even if listed in disable: {info}"
    );
    let features = info["capabilities"]["features"].as_array().unwrap();
    assert!(features.contains(&json!("module_manifest")), "{info}");
    assert!(
        !features.contains(&json!("message_search")),
        "message_search must not be advertised when search = false: {info}"
    );
    assert!(
        !features.contains(&json!("search_positions")),
        "search_positions must not be advertised when search = false: {info}"
    );

    assert!(
        !place
            .root
            .join("data")
            .join("search")
            .join("search.db")
            .exists(),
        "search.db must not be opened when search = false"
    );

    // Calling GET /search when search is disabled returns an empty non-partial result cleanly
    // without touching disk.
    let answer = host.get("/search?q=hello");
    assert_eq!(answer["hits"], json!([]), "{answer}");
    assert_eq!(answer["partial"], false, "{answer}");
    assert!(
        !place
            .root
            .join("data")
            .join("search")
            .join("search.db")
            .exists()
    );
}

#[test]
fn env_overrides_and_cli_preset_customize_modules_manifest() {
    let place = Place::new("modules-env-cli");
    let host = place.start_in(
        "",
        &[],
        &[
            ("CLARP_MODULES_PRESET", "standard"),
            ("CLARP_MODULES_ENABLE", "goals,carMode"),
            ("CLARP_MODULES_DISABLE", "updates,core"),
        ],
    );
    let info = host.get("/server-info");
    assert_eq!(
        info["modules"],
        json!([
            "car_mode",
            "chats",
            "core",
            "goals",
            "notifications",
            "settings"
        ]),
        "{info}"
    );
    host.kill();

    let host_cli = place.start_with("", &["--modules-preset", "minimal"]);
    let cli_info = host_cli.get("/server-info");
    assert_eq!(
        cli_info["modules"],
        json!(["chats", "core", "settings"]),
        "{cli_info}"
    );
}

#[test]
fn install_host_defaults_malloc_arena_max_to_two_in_systemd_unit() {
    let tool = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/install-host");
    let place = Place::new("modules-install-arena");
    let from = place.root.join("from");
    std::fs::create_dir_all(&from).unwrap();
    program(
        &from.join("clarp-host"),
        "#!/bin/sh\n[ \"$1\" = tool-token ] && [ -n \"$CLARP_HOST_TOKEN\" ] && echo \"tools-token\"\nexit 0\n",
    );
    program(&from.join("clarp-shim"), "#!/bin/sh\n");
    let sums = place
        .command("sha256sum")
        .args(["clarp-host", "clarp-shim"])
        .current_dir(&from)
        .output()
        .unwrap();
    std::fs::write(from.join("SHA256SUMS"), sums.stdout).unwrap();

    let home = place.root.join("home");
    let bin = place.root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    program(
        &bin.join("systemctl"),
        "#!/bin/sh\ncase \"$2\" in show) exit 0 ;; *) exit 3 ;; esac\n",
    );
    let path = format!("{}:{}", bin.display(), sealed::PATH);
    let done = place
        .command("bash")
        .arg(&tool)
        .args(["--from", from.to_str().unwrap(), "--files-only"])
        .env("HOME", &home)
        .env("PATH", &path)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_DATA_HOME", home.join(".local/share"))
        .output()
        .unwrap();
    assert!(
        done.status.success(),
        "{}",
        String::from_utf8_lossy(&done.stderr)
    );
    let unit =
        std::fs::read_to_string(home.join(".config/systemd/user/clarp-host.service")).unwrap();
    for expected in [
        r#"Environment="MALLOC_ARENA_MAX=2""#,
        r#"Environment="MALLOC_TRIM_THRESHOLD_=131072""#,
        r#"Environment="MALLOC_MMAP_THRESHOLD_=131072""#,
    ] {
        assert!(
            unit.lines().any(|line| line.trim() == expected),
            "expected {expected} in clarp-host.service:\n{unit}"
        );
    }
}

#[test]
fn install_host_wires_clarp_aliases_alongside_pod_and_never_installs_bare_pod() {
    let tool = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/install-host");
    let place = Place::new("pod-layer2-aliases");
    let from = place.root.join("from");
    std::fs::create_dir_all(&from).unwrap();
    program(
        &from.join("clarp-host"),
        "#!/bin/sh\n[ \"$1\" = tool-token ] && [ -n \"$CLARP_HOST_TOKEN\" ] && echo \"tools-token\"\nexit 0\n",
    );
    program(&from.join("clarp-shim"), "#!/bin/sh\n");
    std::fs::write(from.join("COMMIT"), "abcdef1234567890\n").unwrap();
    let sums = place
        .command("sha256sum")
        .args(["clarp-host", "clarp-shim"])
        .current_dir(&from)
        .output()
        .unwrap();
    std::fs::write(from.join("SHA256SUMS"), sums.stdout).unwrap();

    let home = place.root.join("home");
    let bin = place.root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    program(
        &bin.join("systemctl"),
        "#!/bin/sh\ncase \"$2\" in show) exit 0 ;; *) exit 3 ;; esac\n",
    );
    let path = format!("{}:{}", bin.display(), sealed::PATH);
    let run_install = || {
        let done = place
            .command("bash")
            .arg(&tool)
            .args(["--from", from.to_str().unwrap(), "--files-only"])
            .env("HOME", &home)
            .env("PATH", &path)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .output()
            .unwrap();
        assert!(
            done.status.success(),
            "{}",
            String::from_utf8_lossy(&done.stderr)
        );
    };
    run_install();

    let share = home.join(".local/share/clarp-host");
    let config = home.join(".config/clarp-host");
    assert!(config.join("config.toml").is_file());
    assert!(share.join("bin/clarp-host").is_file());
    assert_eq!(
        std::fs::read_link(share.join("bin/pod-host")).unwrap(),
        std::path::PathBuf::from("clarp-host")
    );
    assert_eq!(
        std::fs::read_link(share.join("releases/abcdef123456/bin/pod-host")).unwrap(),
        std::path::PathBuf::from("clarp-host")
    );

    for suffix in [
        "admin",
        "goal",
        "agent-bg",
        "agent-tasks",
        "agent-artifacts",
        "connectors",
        "story",
        "sub-agent",
        "media-publish",
    ] {
        let primary = format!("pod-{suffix}");
        let alias = format!("clarp-{suffix}");
        assert!(
            share.join("tools").join(&primary).is_file(),
            "missing primary tool {primary}"
        );
        assert_eq!(
            std::fs::read_link(share.join("tools").join(&alias)).unwrap(),
            std::path::PathBuf::from(&primary),
            "expected {alias} -> {primary}"
        );
    }

    let local_bin = home.join(".local/bin");
    let clarp_admin = local_bin.join("clarp-admin");
    let pod_admin = local_bin.join("pod-admin");
    let clarp_wrapper = std::fs::read_to_string(&clarp_admin).unwrap();
    let pod_wrapper = std::fs::read_to_string(&pod_admin).unwrap();
    assert!(
        clarp_wrapper.contains("# managed-by-clarp"),
        "{clarp_wrapper}"
    );
    assert!(
        clarp_wrapper.contains("clarp-host/tools/clarp-admin"),
        "{clarp_wrapper}"
    );
    assert!(pod_wrapper.contains("# managed-by-clarp"), "{pod_wrapper}");
    assert!(
        pod_wrapper.contains("clarp-host/tools/pod-admin"),
        "{pod_wrapper}"
    );

    // Never install a bare `pod` binary (collides with CocoaPods on macOS).
    for forbidden in [
        local_bin.join("pod"),
        share.join("bin/pod"),
        share.join("tools/pod"),
    ] {
        assert!(
            !forbidden.exists() && forbidden.symlink_metadata().is_err(),
            "bare pod binary must never be installed at {}",
            forbidden.display()
        );
    }

    // Do not clobber an unrelated non-Clarp binary at ~/.local/bin/pod-admin.
    std::fs::write(&pod_admin, "#!/bin/sh\necho custom-user-pod-admin\n").unwrap();
    run_install();
    assert_eq!(
        std::fs::read_to_string(&pod_admin).unwrap(),
        "#!/bin/sh\necho custom-user-pod-admin\n"
    );
    assert!(
        std::fs::read_to_string(&clarp_admin)
            .unwrap()
            .contains("# managed-by-clarp")
    );
}

#[test]
fn retired_teams_routes_and_store_are_absent_on_a_full_host() {
    let place = Place::new("retired-teams");
    let legacy = place.root.join("data/teams.db");
    let host = place.start_with_token("retired-teams-owner-token");
    let info = host.get("/server-info");
    assert!(info["contract"]["features"].get("teams").is_none());
    assert_eq!(info["contract"]["features"]["teams_retired"], 256);
    assert!(
        !info["modules"]
            .as_array()
            .unwrap()
            .contains(&json!("teams"))
    );
    assert!(!legacy.exists());
    for (method, path) in [
        ("GET", "/teams"),
        ("POST", "/teams"),
        ("POST", "/teams/team-x/members"),
        ("GET", "/teams/team-x/messages"),
        ("POST", "/team-nudging"),
    ] {
        let (status, answer) = host.ask(method, path, Some(&json!({})));
        assert_eq!(status, 404, "{method} {path}: {answer}");
    }
    drop(host);

    // A non-SQLite marker would make startup fail if the Host reopened the old store.
    let existing = b"legacy database";
    std::fs::write(&legacy, existing).unwrap();
    let host = place.start_with_token("retired-teams-owner-token");
    assert!(host.get("/server-info").is_object());
    assert_eq!(std::fs::read(&legacy).unwrap(), existing);
}

#[test]
fn goal_keeper_module_edits_and_reset_share_legacy_configuration() {
    let place = Place::new("modules-goal-keeper");
    let host = place.start_with_token("modules-owner-token");
    let path = "/modules/goals/janitors/goal_keeper";
    let legacy = "/janitors/clarp-goal-keeper";
    let default = host.get("/modules/goals")["janitors"][0]["default_config"].clone();
    assert_eq!(default["enabled"], false);
    assert_eq!(default["interval_seconds"], 15);
    let (status, edited) = host.ask("PUT", path, Some(&json!({
        "enabled": true, "interval_seconds": 45, "debounce_seconds": 8, "model": "keeper-test-model",
    })));
    assert_eq!(status, 200, "{edited}");
    let old = host.get(legacy)["janitor"].clone();
    assert_eq!(old["enabled"], true);
    assert_eq!(old["options"]["interval_seconds"], 45);
    assert_eq!(old["model"], "keeper-test-model");
    assert!(
        old["attachments"]
            .as_array()
            .unwrap()
            .iter()
            .any(|attachment| {
                attachment["trigger_id"] == "agent-work-completed"
                    && attachment["config"]["coalesce_seconds"] == 8
            })
    );
    assert_eq!(
        host.ask(
            "POST",
            &format!("{legacy}/enabled"),
            Some(&json!({
                "expected_revision": old["revision"], "enabled": false,
            }))
        )
        .0,
        200,
    );
    assert_eq!(
        host.get("/modules/goals")["janitors"][0]["current_config"]["enabled"],
        false
    );
    let (status, reset) = host.ask("POST", &format!("{path}/reset"), None);
    assert_eq!(status, 200, "{reset}");
    assert_eq!(reset["janitors"][0]["current_config"], default);
    assert_eq!(
        host.get(legacy)["janitor"]["options"]["interval_seconds"],
        15
    );
}

#[test]
fn goals_owns_keeper_seed_even_without_the_janitors_module() {
    let disabled = Place::new("modules-goals-disabled");
    let skills = disabled.root.join("skills");
    std::fs::create_dir_all(skills.join("pod-goal")).unwrap();
    std::fs::write(
        skills.join("manifest.json"),
        json!({
            "version":1,"skills":[{"id":"pod-goal","pack":"core","description":"Goals"}]
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(skills.join("pod-goal/SKILL.md"), "# Goals").unwrap();
    let args = ["--skills", skills.to_str().unwrap()];
    let host = disabled.start_in(
        "modules-owner-token",
        &args,
        &[("CLARP_MODULES_DISABLE", "goals")],
    );
    let link = disabled.root.join("home/.codex/skills/pod-goal");
    assert!(!link.exists());
    assert_eq!(host.get("/modules/goals")["enabled"], false);
    assert_eq!(host.ask("GET", "/janitors/clarp-goal-keeper", None).0, 404);
    assert_eq!(
        host.get("/janitors")["janitors"].as_array().unwrap().len(),
        // No Goal keeper, plus the recording worker.
        clarp_kernel::janitors::roles().len()
    );

    host.kill();
    let host = disabled.start_in(
        "modules-owner-token",
        &args,
        &[("CLARP_MODULES_DISABLE", "janitors")],
    );
    wait_for("Goals skill was delivered on enabled boot", || {
        link.exists()
    });

    assert_eq!(host.ask("GET", "/janitors", None).0, 404);
    let (status, edited) = host.ask(
        "PATCH",
        "/modules/goals/janitors/goal_keeper",
        Some(&json!({"interval_seconds": 42})),
    );
    assert_eq!(status, 200, "{edited}");
    assert_eq!(
        edited["janitors"][0]["current_config"]["interval_seconds"],
        42
    );
}
