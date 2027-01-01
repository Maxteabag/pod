//! Dashboards and Stories as `PodHostFeature`s (with Oracle, Goals and Janitors beside
//! them): registered, each serves what it served before; disabled at boot, none is registered:
//! its paths answer 404, its command or tool is not there, `modules` and `FEATURES` leave it
//! out, and it opens and starts nothing (no dashboards folder).

use super::*;

/// The owner's token both Hosts are started with.
const TOKEN: &str = "wave2-owner-token";

/// Every route of the three features, with a body where the route reads one.
fn feature_routes() -> Vec<(&'static str, &'static str, Option<Value>)> {
    vec![
        ("GET", "/dashboards", None),
        ("GET", "/dashboards/ops", None),
        (
            "PUT",
            "/dashboards/ops",
            Some(json!({ "html": "<p>x</p>" })),
        ),
        ("DELETE", "/dashboards/ops", None),
        (
            "POST",
            "/dashboards/ops/action",
            Some(json!({ "action": "go" })),
        ),
        ("GET", "/dashboards/ops/assets/a.png", None),
        ("GET", "/oracle/status", None),
        ("GET", "/janitors", None),
        ("GET", "/janitor-policy", None),
    ]
}

#[test]
fn registered_dashboards_and_stories_serve_what_they_served() {
    let place = Place::new("wave2-features-on");
    // An owner's token: the Oracle's routes answer only an authenticated caller.
    let host = place.start_with(TOKEN, &[]);

    let info = host.get("/server-info");
    let modules = info["modules"].as_array().unwrap();
    for key in ["dashboards", "stories", "oracle", "goals", "janitors"] {
        assert!(modules.contains(&json!(key)), "{key}: {info}");
    }
    assert!(info["contract"]["features"]["oracle"].is_number(), "{info}");
    assert!(
        info["contract"]["features"]["janitor_scheduled_tasks"].is_number(),
        "{info}"
    );

    // Dashboards: written as a folder, listed, read with its HTML, an asset, deleted.
    let (status, saved) = host.ask(
        "PUT",
        "/dashboards/ops",
        Some(&json!({ "html": "<title>Ops</title><p>hi</p>", "order": 3 })),
    );
    assert_eq!(status, 200, "{saved}");
    assert_eq!(saved["id"], "ops", "{saved}");
    assert_eq!(saved["kind"], "html", "{saved}");
    assert_eq!(saved["html"], "<title>Ops</title><p>hi</p>", "{saved}");
    let dir = place.root.join("data/dashboards/ops");
    assert!(dir.join("dashboard.json").is_file());

    // One that is only checked is not kept, and its command is not run.
    assert_eq!(
        info["contract"]["features"]["dashboard_validate_only"], 312,
        "{info}"
    );
    let ran = place.root.join("ran");
    let draft = json!({
        "command": format!("touch '{}'", ran.display()),
        "spec": { "blocks": [{ "type": "card", "body": 7 }, { "type": "nope" }] },
    });
    let (status, checked) = host.ask("PUT", "/dashboards/ops?validate_only=1", Some(&draft));
    assert_eq!(status, 200, "{checked}");
    assert_eq!(checked["valid"], false, "{checked}");
    assert!(
        checked["errors"].as_array().unwrap().len() >= 2,
        "{checked}"
    );
    assert!(!ran.exists());
    assert_eq!(host.get("/dashboards/ops")["kind"], "html");
    std::fs::write(dir.join("a.css"), "body{}").unwrap();
    let listed = host.get("/dashboards");
    assert_eq!(listed["dashboards"][0]["id"], "ops", "{listed}");
    assert_eq!(listed["dashboards"][0]["order"], 3, "{listed}");
    let (status, _) = host.ask("GET", "/dashboards/ops/assets/a.css", None);
    assert_eq!(status, 200);
    let (status, refused) = host.ask("GET", "/dashboards/Bad..Id", None);
    assert_eq!(status, 400, "{refused}");
    let (status, acked) = host.ask(
        "POST",
        "/dashboards/ops/action",
        Some(&json!({ "action": "go" })),
    );
    assert_eq!(status, 200, "{acked}");
    assert_eq!(acked["ok"], true, "{acked}");
    let (status, removed) = host.ask("DELETE", "/dashboards/ops", None);
    assert_eq!(status, 200, "{removed}");
    assert_eq!(removed, json!({ "ok": true, "id": "ops" }));
    let (status, _) = host.ask("GET", "/dashboards/ops", None);
    assert_eq!(status, 404);

    // Stories: `clarp-story` is the Stories feature's tool.
    let (exit, stdout, stderr) = tool(&host, &place.root, None, &["clarp-story", "--help"]);
    assert_eq!(exit, 0, "{stdout}{stderr}");
    assert!(stdout.contains("usage: pod-story"), "{stdout}");

    // Oracle and Janitors still serve their routes.
    let (status, _) = host.ask("GET", "/oracle/status", None);
    assert_eq!(status, 200);
    let janitors = host.get("/janitors")["janitors"].as_array().unwrap().len();
    assert_eq!(janitors, clarp_kernel::janitors::roles().len() + 1);
}

#[test]
fn disabled_dashboards_and_stories_are_never_registered_and_open_nothing() {
    let place = Place::new("wave2-features-off");
    let host = place.start_in(
        TOKEN,
        &["--modules-preset", "full"],
        &[(
            "CLARP_MODULES_DISABLE",
            "dashboards,stories,oracle,goals,janitors,recordings",
        )],
    );

    let info = host.get("/server-info");
    let off = [
        "dashboards",
        "stories",
        "oracle",
        "goals",
        "janitors",
        "recordings",
    ];
    let expected: Vec<&str> = clarp_host::modules::Module::ALL
        .iter()
        .map(|module| module.key())
        .filter(|key| !off.contains(key))
        .collect();
    assert_eq!(info["modules"], json!(expected), "{info}");
    let features = &info["contract"]["features"];
    for capability in [
        "oracle",
        "oracle_contact",
        "oracle_internal_primary",
        "janitor_scheduled_tasks",
        "janitor_capture_ready",
        "janitor_preserve_enabled_on_save",
        "janitor_adaptive_intervals",
        "dashboard_validate_only",
    ] {
        assert!(features.get(capability).is_none(), "{capability}: {info}");
    }
    assert!(features["module_manifest"].is_number(), "{info}");

    for (method, path, body) in feature_routes() {
        let (status, answer) = host.ask(method, path, body.as_ref());
        assert_eq!(status, 404, "{method} {path}: {answer}");
    }

    let (exit, stdout, stderr) = tool(&host, &place.root, None, &["clarp-story", "--help"]);
    assert_eq!(exit, 69, "{stdout}{stderr}");
    assert!(stderr.contains("not available"), "{stderr}");

    // Nothing of theirs was opened or seeded, and core chats still work.
    assert!(!place.root.join("data/dashboards").exists());
    let snapshot = host.get("/agents/snapshot");
    assert!(
        snapshot["agents"].as_array().unwrap().is_empty(),
        "no janitor may be installed: {snapshot}"
    );
    let ada = host.new_agent("Ada");
    host.send(&ada, "Hello lean host", "wave2-1");
    wait_for("Ada answers with the features off", || {
        host.turns(&ada).len() >= 2 && host.state(&ada) == "done"
    });
}
