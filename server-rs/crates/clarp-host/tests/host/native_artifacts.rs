//! Public lifecycle checks on isolated Host processes. No backend turns are sent.
use super::*;

fn command() -> Value {
    serde_json::from_str(include_str!(
        "../../../../../contract/fixtures/pod-labs-command.json"
    ))
    .unwrap()
}

fn publish(host: &Host, session: &str, body: Value) -> String {
    let (status, res) = host.ask(
        "POST",
        "/artifacts",
        Some(&json!({"session":session,"type":"native_ui","title":"Pod Labs","payload":body})),
    );
    assert_eq!(status, 201, "{res}");
    assert_eq!(res["artifact"]["payload"]["revision"], 1);
    res["artifact"]["artifact_id"].as_str().unwrap().to_owned()
}

#[test]
fn native_ui_live_changes_promotions_and_typed_instances_survive_restart() {
    let place = Place::new("native-artifact");
    let host = place.start_with("native-test", &["--launcher", "direct"]);
    assert_eq!(host.get("/peers"), json!([]));
    let session = host.new_agent("Lab");
    let payload = command();
    let raw = payload.to_string();
    let invoke = |args: &[&str]| {
        let mut argv = vec!["pod-agent-artifacts"];
        argv.extend_from_slice(args);
        let (exit, out, err) = tool(&host, &place.root, None, &argv);
        assert_eq!(exit, 0, "{out} {err}");
        serde_json::from_str::<Value>(&out).unwrap()
    };
    let checked = invoke(&["create-ui", &session, "Pod Labs", &raw, "--validate-only"]);
    assert_eq!(checked["valid"], true);
    assert!(
        host.get("/artifacts?type=native_ui")["artifacts"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let opened = invoke(&["create-ui", &session, "Pod Labs", &raw]);
    let id = opened["artifact"]["artifact_id"].as_str().unwrap();
    let path = format!("/artifacts/{id}");
    let first = host.get(&path);
    assert_eq!(first["artifact"]["payload"]["revision"], 1);
    let heard = host.listen_at("/events?token=native-test");
    wait_for("stream opened", || !heard.lock().unwrap().is_empty());
    let next = invoke(&[
        "update-ui",
        id,
        r#"{"ready":18}"#,
        "--expected-revision",
        "1",
    ]);
    assert_eq!(next["artifact"]["payload"]["revision"], 2);
    wait_for("app receives updated revision", || {
        heard.lock().unwrap().iter().any(|e| {
            e["type"] == "artifact_updated" && e["artifact_id"] == id && e["revision"] == 2
        })
    });
    let updated = host.get(&path);
    assert_eq!(
        updated["artifact"]["payload"]["spec"]["blocks"][1]["items"][0]["value"],
        18
    );
    assert_eq!(
        updated["artifact"]["created_at"],
        first["artifact"]["created_at"]
    );
    let good = json!({"action":"check","payload":{"scope":"workers"}});
    let action = format!("{path}/action");
    assert_eq!(host.post(&action, good)["message"], "Worker check complete");
    assert_eq!(
        host.ask(
            "POST",
            &action,
            Some(&json!({"action":"check","payload":{"scope":"fleet"}}))
        )
        .0,
        409
    );
    let name = "labs-command";
    assert_eq!(
        invoke(&["promote-type", id, name, "--validate-only"])["valid"],
        true
    );
    assert_eq!(host.get("/artifact-types")["count"], 0);
    let saved = invoke(&["promote-type", id, name]);
    assert_eq!(saved["type_id"], name);
    assert!(saved["spec"].get("data").is_none());
    assert!(saved["spec"].get("action_command").is_none());
    assert_eq!(
        host.ask(
            "POST",
            &format!("{path}/promote-type"),
            Some(&json!({"type_id":name}))
        )
        .0,
        409
    );
    let mut data = payload["data"].clone();
    data["ready"] = json!(22);
    let another = host.new_agent("Second");
    let other = invoke(&[
        "create-ui",
        &another,
        "Second",
        "--type",
        name,
        "--data",
        &data.to_string(),
    ]);
    let again = other["artifact"]["artifact_id"].as_str().unwrap();
    assert_ne!(again, id);
    for body in [
        host.get("/artifacts"),
        host.get("/artifacts?full=1"),
        host.get(&path),
        invoke(&["list-types"]),
    ] {
        assert!(!body.to_string().contains("CLARP_ACTION"));
    }
    let (status, _) = host.ask("DELETE", "/artifact-types/labs-command", None);
    assert_eq!(status, 200);
    host.kill();
    let host = place.start_with("native-test", &["--launcher", "direct"]);
    assert_eq!(host.get("/peers"), json!([]));
    assert_eq!(host.get(&path)["artifact"]["payload"]["data"]["ready"], 18);
    assert_eq!(
        host.get(&format!("/artifacts/{again}"))["artifact"]["payload"]["data"]["ready"],
        22
    );
    assert_eq!(host.get("/artifact-types")["count"], 0);
    let heard = host.listen_at("/events?token=native-test");
    wait_for("stream after restart", || !heard.lock().unwrap().is_empty());
    let timestamp = host.get(&path)["artifact"]["updated_at"].clone();
    host.post(
        &format!("{path}/discard"),
        json!({"expected_updated_at":timestamp}),
    );
    wait_for("discard invalidates the current revision", || {
        heard.lock().unwrap().iter().any(|e| {
            e["type"] == "artifact_updated"
                && e["artifact_id"] == id
                && e["revision"] == 2
                && e["deleted_at"].as_i64().is_some()
        })
    });
    assert_eq!(host.ask("GET", &path, None).0, 404);
}

#[test]
fn native_ui_conflicting_writers_and_failed_refresh_never_advance_twice() {
    let place = Place::new("native-race");
    let host = place.start_with("race-test", &["--launcher", "direct"]);
    assert_eq!(host.get("/peers"), json!([]));
    let s = host.new_agent("Race");
    let id = publish(
        &host,
        &s,
        json!({"spec":{"blocks":[{"type":"card","body":"{{name}}"}]},"data":{"name":"one"},"command":"printf 'invalid'"}),
    );
    let path = format!("/artifacts/{id}");
    let patch = |name: &str| {
        host.ask(
            "PATCH",
            &path,
            Some(&json!({"data":{"name":name},"expected_revision":1})),
        )
        .0
    };
    let mut codes = std::thread::scope(|scope| {
        let a = scope.spawn(|| patch("two"));
        let b = scope.spawn(|| patch("three"));
        [a.join().unwrap(), b.join().unwrap()]
    });
    codes.sort();
    assert_eq!(codes, [200, 409]);
    assert_eq!(
        host.ask("POST", &format!("{path}/refresh"), Some(&json!({})))
            .0,
        502
    );
    assert_eq!(
        host.ask(
            "POST",
            &path,
            Some(&json!({"payload_patch":{"revision":99}}))
        )
        .0,
        409
    );
    assert_eq!(host.ask("PATCH", &path, Some(&json!({"data":[] }))).0, 409);
    assert_eq!(host.ask("PUT", &path, Some(&json!({"data":{} }))).0, 409);
    assert_eq!(
        host.ask(
            "PATCH",
            &format!("{path}?validate_only=1"),
            Some(&json!({"data":{"name":"preview"}}))
        )
        .0,
        200
    );
    assert_eq!(host.get(&path)["artifact"]["revision"], 2);
    let id = publish(
        &host,
        &s,
        json!({"blocks":[{"type":"card","body":"{{name}}"}],"data":{"name":"before"},"command":r#"printf '{"name":"after"}'"#,"refresh_interval_sec":5}),
    );
    let refresh = format!("/artifacts/{id}/refresh");
    let live = host.post(&refresh, json!({}));
    assert_eq!(
        live["artifact"]["payload"]["spec"]["blocks"][0]["body"],
        "after"
    );
    assert_eq!(live["artifact"]["revision"], 2);
    assert_eq!(host.post(&refresh, json!({}))["changed"], false);
}

#[test]
fn native_ui_explicit_id_has_one_owner_and_tools_need_maker_identity() {
    let place = Place::new("native-owner");
    let host = place.start_with("test-token", &["--launcher", "direct"]);
    assert_eq!(host.get("/peers"), json!([]));
    let a = host.new_agent("Maker");
    let b = host.new_agent("Other");
    let body = |session: &str| {
        json!({"type":"native_ui","artifact_id":"shared-id","title":"One",
        "session":session,"payload":{"blocks":[{"type":"card","body":"Live"}],"command":"touch must-not-run"}})
    };
    let token = clarp_host::tool_token("test-token");
    assert_eq!(
        host.ask_as(&token, "POST", "/artifacts", Some(&body(&a))).0,
        403
    );
    let create = |session: &str| host.ask("POST", "/artifacts", Some(&body(session))).0;
    let mut codes = std::thread::scope(|scope| {
        let first = scope.spawn(|| create(&a));
        let second = scope.spawn(|| create(&b));
        [first.join().unwrap(), second.join().unwrap()]
    });
    codes.sort();
    assert_eq!(codes, [201, 409]);
    assert_eq!(
        host.get("/artifacts?type=native_ui")["artifacts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let id = "/artifacts/shared-id";
    assert_eq!(
        host.ask_as(&token, "PATCH", id, Some(&json!({"data":{"x":4}})))
            .0,
        403
    );
    assert_eq!(
        host.ask(
            "POST",
            &format!("{id}/refresh?validate_only=1"),
            Some(&json!({}))
        )
        .0,
        400
    );
    assert!(!place.root.join("data/must-not-run").exists());
    assert_eq!(
        host.post(
            &format!("{id}/promote-type?validate_only=1"),
            json!({"type_id":"private-view"})
        )["valid"],
        true
    );
    assert_eq!(host.get("/artifact-types")["count"], 0);
}

#[test]
fn native_ui_promote_and_share_check_displayed_identity_before_external_effects() {
    let place = Place::new("native-identity");
    let host = place.start_with("test-token", &["--launcher", "direct"]);
    assert_eq!(host.get("/peers"), json!([]));
    let session = host.new_agent("Author");
    let id = publish(&host, &session, command());
    let promote = format!("/artifacts/{id}/promote-type");
    assert_eq!(
        host.ask(
            "POST",
            &promote,
            Some(&json!({"type_id":"workers","expected_revision":10}))
        )
        .0,
        409
    );
    let saved = host.post(&promote, json!({"type_id":"workers","expected_revision":1}));
    let digest = saved["portable_digest"].as_str().unwrap();
    assert_eq!(digest.len(), 64);
    assert_eq!(
        host.ask("POST", "/artifact-types", Some(&saved["spec"])).0,
        409
    );
    let share = "/artifact-types/workers/share";
    assert_eq!(host.ask("POST", share, Some(&json!({}))).0, 400);
    let token = clarp_host::tool_token("test-token");
    let body = json!({"expected_digest":digest});
    assert_eq!(host.ask_as(&token, "POST", share, Some(&body)).0, 403);
    let check = format!("{share}?validate_only=1");
    assert_eq!(host.post(&check, body.clone())["portable_digest"], digest);
    let mut replacement = saved["spec"].clone();
    replacement["name"] = json!("New template");
    assert_eq!(
        host.ask("PUT", "/artifact-types/workers", Some(&replacement))
            .0,
        409
    );
    replacement["action_command"] = Value::Null;
    assert_eq!(
        host.ask("PUT", "/artifact-types/workers", Some(&replacement))
            .0,
        200
    );
    assert_eq!(host.ask("POST", share, Some(&body)).0, 409);
    assert_eq!(host.ask("POST", &check, Some(&body)).0, 409);
}

#[test]
fn native_ui_a_bare_card_can_become_a_split_view_in_place() {
    let place = Place::new("native-fleeting");
    let host = place.start_with("test-token", &["--launcher", "direct"]);
    assert_eq!(host.get("/peers"), json!([]));
    let session = host.new_agent("One off");
    let id = publish(
        &host,
        &session,
        json!({"blocks":[{"type":"card","body":"Waiting"}]}),
    );
    let args = [
        "pod-agent-artifacts",
        "update-ui",
        &id,
        r#"{"blocks":[{"type":"card","body":"Ready"}]}"#,
        "--layout",
        "--expected-revision",
        "1",
    ];
    let (code, out, err) = tool(&host, &place.root, None, &args);
    assert_eq!(code, 0, "{out} {err}");
    let wide = json!({"blocks":[{"type":"split","items":[{"blocks":[{"type":"card","body":"Left"}]},{"blocks":[{"type":"card","body":"Right"}]}]}]});
    let (code, out, err) = tool(
        &host,
        &place.root,
        None,
        &[
            "pod-agent-artifacts",
            "update-ui",
            &id,
            &wide.to_string(),
            "--desktop-layout",
            "--desktop-only",
        ],
    );
    assert_eq!(code, 0, "{out} {err}");
    let latest = host.get(&format!("/artifacts/{id}"));
    let payload = &latest["artifact"]["payload"];
    assert_eq!(payload["spec"]["blocks"][0]["body"], "Ready");
    assert_eq!(payload["desktop_layout"], wide);
    assert_eq!(payload["revision"], 3);
    assert_eq!(payload["desktop_only"], true);
    let (code, out, err) = tool(
        &host,
        &place.root,
        None,
        &[
            "pod-agent-artifacts",
            "update-ui",
            &id,
            "{}",
            "--universal",
            "--expected-revision",
            "3",
        ],
    );
    assert_eq!(code, 0, "{out} {err}");
    let latest = host.get(&format!("/artifacts/{id}"));
    assert_eq!(latest["artifact"]["payload"]["desktop_only"], false);
    assert_eq!(latest["artifact"]["payload"]["revision"], 4);
    assert_eq!(latest["artifact"]["payload"]["desktop_layout"], wide);
}
