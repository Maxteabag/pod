use super::*;
use crate::bound_privacy::{CODEX, agent_id, bound_agent, first_turn_token, own_home};

const TOKEN: &str = "widget-owner-fixture";

fn template() -> Value {
    json!({"title":"Scorecard","spec":{"version":1,"theme":{"border_style":"retro"},"body":{
        "type":"vstack","children":[
            {"type":"metric","value":"{{state.score}}"},
            {"type":"toggle","label":"Done","checked":"{{state.done}}","action":"state_toggle","payload":{"key":"done"}}
        ]
    }},"state":{"score":0,"done":false}})
}

#[test]
fn widgets_crud_catalog_and_concurrent_state_actions() {
    let place = Place::new("widgets-crud");
    let host = place.start_with_token(TOKEN);
    let info = host.get("/server-info");
    assert_eq!(info["contract"]["features"]["custom_widgets"], 258);
    assert!(
        info["features"]
            .as_array()
            .unwrap()
            .contains(&json!("custom_widgets"))
    );
    assert!(
        info["modules"]
            .as_array()
            .unwrap()
            .contains(&json!("widgets"))
    );
    let entries = host.get("/modules");
    let manifest = entries["modules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "widgets")
        .unwrap();
    assert_eq!(
        manifest["instructions"]["files"][0]["path"],
        "pod-widgets/SKILL.md"
    );
    assert_eq!(manifest["janitors"], json!([]), "{manifest}");
    assert_eq!(manifest["instructions"]["tokens_per_turn"], 0);
    assert_eq!(manifest["ui_surfaces"].as_array().unwrap().len(), 3);
    let path = "/widgets/score";
    assert_eq!(host.ask("PUT", "/widgets/Score", Some(&template())).0, 400);
    let (status, detail) = host.ask("PUT", path, Some(&template()));
    assert_eq!(status, 200, "{detail}");
    assert_eq!(detail["refresh_interval_sec"], 900);
    assert_eq!(detail["sizes"], json!(["small", "medium", "large"]));
    assert_eq!(detail["icon"], "square.grid.2x2.fill");
    assert_eq!(detail["order"], 1000);
    assert!(detail.get("theme").is_none(), "{detail}");
    let listed = host.get("/widgets");
    assert_eq!(listed["widgets"][0]["id"], "score");
    assert_eq!(listed["widgets"][0]["theme"]["border_style"], "retro");
    assert_eq!(listed["dir"], json!(place.root.join("data/widgets")));
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                let (status, answer) = host.ask(
                    "POST",
                    "/widgets/score/action",
                    Some(&json!({"action":"state_inc","payload":{"key":"score","delta":1}})),
                );
                assert_eq!(status, 200, "{answer}");
            });
        }
    });
    let toggled = host.post(
        "/widgets/score/action",
        json!({"action":"state_toggle","payload":{"key":"done"}}),
    );
    assert_eq!(
        toggled["widget"]["spec"]["body"]["children"][0]["value"],
        "8"
    );
    assert_eq!(
        toggled["widget"]["spec"]["body"]["children"][1]["checked"],
        true
    );
    let set = host.post(
        "/widgets/score/action",
        json!({"action":"state_set","payload":{"key":"score","value":12}}),
    );
    assert_eq!(set["widget"]["spec"]["body"]["children"][0]["value"], "12");
    let mut update = template();
    update.as_object_mut().unwrap().remove("state");
    update["title"] = json!("Score");
    let (status, detail) = host.ask("PUT", path, Some(&update));
    assert_eq!(status, 200, "{detail}");
    assert_eq!(detail["spec"]["body"]["children"][0]["value"], "12");
    assert_eq!(
        host.ask("DELETE", path, None),
        (200, json!({"ok":true,"id":"score"}))
    );
    assert_eq!(host.ask("GET", path, None).0, 404);
    assert_eq!(host.get("/widgets")["widgets"], json!([]));
}

#[test]
fn widgets_commands_use_state_and_keep_a_stale_last_good_spec() {
    let place = Place::new("widgets-command");
    let host = place.start_with_token(TOKEN);
    let request = json!({
        "title":"Live",
        "command":["sh","-c", r#"test "$POD_WIDGET_ID" = live && test "$PWD" = "$POD_WIDGET_DIR" && test -f "$POD_WIDGET_STATE_FILE" && test -z "${CLARP_HOST_TOKEN+set}" && test ! -f failed && printf '{"version":1,"body":{"type":"text","text":"Live {{state.score}}"}}'"#],
        "action_command": r#"IFS= read -r input || :; case "$input" in '{"action":"custom","payload":{"label":"go"}}') printf '{"version":1,"body":{"type":"text","text":"Custom"}}';; *) exit 2;; esac"#,
        "state":{"score":7}
    });
    let (status, detail) = host.ask("PUT", "/widgets/live", Some(&request));
    assert_eq!(status, 200, "{detail}");
    assert_eq!(detail["spec"]["body"]["text"], "Live 7");
    assert_eq!(detail["stale"], false);
    assert_eq!(detail["error"], Value::Null);
    let custom = host.post(
        "/widgets/live/action",
        json!({"action":"custom","payload":{"label":"go"}}),
    );
    assert_eq!(custom["message"], "Updated");
    assert_eq!(custom["widget"]["spec"]["body"]["text"], "Custom");
    let refreshed = host.post("/widgets/live/action", json!({"action":"refresh"}));
    assert_eq!(refreshed["widget"]["spec"]["body"]["text"], "Live 7");
    std::fs::write(place.root.join("data/widgets/live/failed"), []).unwrap();
    let stale = host.get("/widgets/live");
    assert_eq!(stale["spec"]["body"]["text"], "Live 7");
    assert_eq!(stale["stale"], true);
    assert_eq!(stale["generated_at"], refreshed["widget"]["generated_at"]);
    assert!(stale["error"].is_string());
    let inc = host.post(
        "/widgets/live/action",
        json!({"action":"state_inc","payload":{"key":"score","delta":1}}),
    );
    assert_eq!(inc["widget"]["spec"]["body"]["text"], "Live 8");

    let (status, replaced) = host.ask(
        "PUT",
        "/widgets/live",
        Some(&json!({"title":"Live","command":"exit 1"})),
    );
    assert_eq!(status, 200, "{replaced}");
    assert_eq!(replaced["stale"], true);
    assert_eq!(replaced["spec"]["body"]["text"], "Live 8");
}

#[test]
fn widgets_preview_artifacts_and_prompt_dispatch() {
    let place = Place::new("widgets-preview");
    let host = place.start_with_token(TOKEN);
    host.post(
        "/agents",
        json!({"name":"Echo","session":"echo","backend":"scripted"}),
    );
    let mut request = template();
    request["publish_to_session"] = json!("echo");
    let (status, detail) = host.ask("PUT", "/widgets/score", Some(&request));
    assert_eq!(status, 200, "{detail}");
    let attempted = json!({
        "type":"widget","title":"Another preview","session":"echo",
        "payload":{"widget_id":"score","widget":detail}
    });
    assert_eq!(host.ask("POST", "/artifacts", Some(&attempted)).0, 409);
    let artifacts = host.get("/artifacts?session=echo");
    assert_eq!(artifacts["artifacts"][0]["type"], "widget", "{artifacts}");
    assert_eq!(
        artifacts["artifacts"][0]["payload"]["widget_id"], "score",
        "{artifacts}"
    );
    assert_eq!(
        artifacts["artifacts"][0]["payload"]["widget"]["spec"],
        detail["spec"]
    );
    let posted = host.post(
        "/widgets/score/publish",
        json!({"session":"echo","caption":"Latest score"}),
    );
    assert_eq!(posted["artifact"]["summary"], "Latest score", "{posted}");
    let prompted = host.post(
        "/widgets/score/action",
        json!({"action":"prompt_agent","payload":{
            "session":"echo", "text":"Summarize this scoreboard"
        }}),
    );
    assert_eq!(prompted["dispatched"], true, "{prompted}");
    wait_within(
        "widget prompt reaches target chat",
        Duration::from_secs(10),
        || {
            host.get("/log?session=echo")
                .to_string()
                .contains("Summarize this scoreboard")
        },
    );
}

/// Every way a client reads a widget artifact names the widget and holds its rendered snapshot
/// on the row itself.
#[test]
fn widgets_artifact_rows_carry_the_widget_in_every_representation() {
    let place = Place::new("widgets-wire-rows");
    let host = place.start_with_token(TOKEN);
    host.post(
        "/agents",
        json!({"name":"Echo","session":"echo","backend":"scripted"}),
    );
    let mut request = template();
    // Larger than any limit at which a list row clips or omits text.
    let long = "x".repeat(20_000);
    request["spec"]["body"]["children"]
        .as_array_mut()
        .unwrap()
        .push(json!({"type":"text","text":long}));
    request["publish_to_session"] = json!("echo");
    let (status, detail) = host.ask("PUT", "/widgets/score", Some(&request));
    assert_eq!(status, 200, "{detail}");
    assert_eq!(detail["spec"]["body"]["children"][0]["value"], "0");
    let carries = |row: &Value, from: &str| {
        assert_eq!(row["type"], "widget", "{from}: {row}");
        assert_eq!(row["widget_id"], "score", "{from}: {row}");
        assert_eq!(row["widget"]["id"], "score", "{from}: {row}");
        assert_eq!(row["widget"]["spec"], detail["spec"], "{from}: {row}");
    };
    let posted = host.post(
        "/widgets/score/publish",
        json!({"session":"echo","caption":"Latest score"}),
    );
    carries(&posted["artifact"], "publish answer");

    for query in ["", "&representation=flat-v1", "&representation=summary-v1"] {
        let path = format!("/artifacts?session=echo{query}");
        let listed = host.get(&path);
        let rows = listed["artifacts"].as_array().unwrap();
        // One from PUT's publish_to_session, one from POST publish.
        assert_eq!(rows.len(), 2, "{path}: {listed}");
        for row in rows {
            carries(row, &path);
            assert_eq!(row.get("payload").is_some(), query.is_empty(), "{path}");
            let id = row["artifact_id"].as_str().unwrap();
            let one = format!("/artifacts/{id}?{}", query.trim_start_matches('&'));
            carries(&host.get(&one)["artifact"], &one);
        }
    }
}

fn pair_device(host: &Host, scope: &str) -> (String, String) {
    let issued = host.post(
        "/pairing/issue",
        json!({
            "device_name":"Widget test","scope":scope,"url":"https://host.example:7690"
        }),
    );
    let (status, paired) = host.ask_as(
        "",
        "POST",
        "/pairing/exchange",
        Some(&json!({"code":issued["code"]})),
    );
    assert_eq!(status, 201, "{paired}");
    (
        paired["device"]["device_id"].as_str().unwrap().to_string(),
        paired["device"]["token"].as_str().unwrap().to_string(),
    )
}

fn pair(host: &Host, scope: &str) -> String {
    pair_device(host, scope).1
}

#[test]
fn widgets_prompt_agent_deduplicates_within_cooldown_and_audits_caller() {
    let place = Place::new("widgets-prompt-dedup");
    let host = place.start_with_token(TOKEN);
    host.post(
        "/agents",
        json!({"name":"Echo","session":"echo","backend":"scripted"}),
    );
    let (status, _) = host.ask("PUT", "/widgets/score", Some(&template()));
    assert_eq!(status, 200);

    let (device_id, device_token) = pair_device(&host, "full");

    // First tap from paired device dispatches normally.
    let (status, first) = host.ask_as(
        &device_token,
        "POST",
        "/widgets/score/action",
        Some(&json!({
            "action": "prompt_agent",
            "payload": {"session": "echo", "text": "Summarize this scoreboard"}
        })),
    );
    assert_eq!(status, 200, "{first}");
    assert_eq!(first["ok"], true, "{first}");
    assert_eq!(first["dispatched"], true, "{first}");
    assert!(first.get("deduplicated").is_none(), "{first}");

    // Immediate duplicate tap (even with extra whitespace) is suppressed without enqueuing a turn.
    let (status, duplicate) = host.ask_as(
        &device_token,
        "POST",
        "/widgets/score/action",
        Some(&json!({
            "action": "prompt_agent",
            "payload": {"session": "echo", "text": "  Summarize   this scoreboard \n"}
        })),
    );
    assert_eq!(status, 200, "{duplicate}");
    assert_eq!(duplicate["ok"], true, "{duplicate}");
    assert_eq!(duplicate["dispatched"], false, "{duplicate}");
    assert_eq!(duplicate["deduplicated"], true, "{duplicate}");
    assert_eq!(duplicate["widget"]["id"], "score", "{duplicate}");

    // Concurrent rapid duplicate taps also stay deduplicated.
    let distinct = "Check another metric";
    let results: Vec<(u16, Value)> = std::thread::scope(|scope| {
        (0..4)
            .map(|_| {
                scope.spawn(|| {
                    host.ask(
                        "POST",
                        "/widgets/score/action",
                        Some(&json!({
                            "action": "prompt_agent",
                            "payload": {"session": "echo", "text": distinct}
                        })),
                    )
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect()
    });
    let dispatched_count = results
        .iter()
        .filter(|(code, body)| *code == 200 && body["dispatched"] == true)
        .count();
    let dedup_count = results
        .iter()
        .filter(|(code, body)| {
            *code == 200 && body["dispatched"] == false && body["deduplicated"] == true
        })
        .count();
    assert_eq!(dispatched_count, 1, "{results:?}");
    assert_eq!(dedup_count, 3, "{results:?}");

    // Wait for both distinct prompts to settle and verify only one turn per prompt was enqueued.
    wait_within(
        "both distinct widget prompts reach target chat",
        Duration::from_secs(10),
        || {
            let log = host.get("/log?session=echo").to_string();
            log.contains("Summarize this scoreboard") && log.contains(distinct)
        },
    );
    wait_for("echo finishes turns", || host.state("echo") == "done");
    let log = host.get("/log?session=echo");
    let user_turns: Vec<&str> = log["turns"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == "user")
        .filter_map(|m| m["text"].as_str())
        .collect();
    assert_eq!(
        user_turns
            .iter()
            .filter(|t| **t == "Summarize this scoreboard")
            .count(),
        1,
        "{user_turns:?}"
    );
    assert_eq!(
        user_turns.iter().filter(|t| **t == distinct).count(),
        1,
        "{user_turns:?}"
    );

    // Non-prompt_agent actions are NOT blocked by the prompt_agent cooldown.
    let inc1 = host.post(
        "/widgets/score/action",
        json!({"action":"state_inc","payload":{"key":"score","delta":1}}),
    );
    let inc2 = host.post(
        "/widgets/score/action",
        json!({"action":"state_inc","payload":{"key":"score","delta":1}}),
    );
    assert_eq!(inc1["widget"]["spec"]["body"]["children"][0]["value"], "1");
    assert_eq!(inc2["widget"]["spec"]["body"]["children"][0]["value"], "2");
    let toggled = host.post(
        "/widgets/score/action",
        json!({"action":"state_toggle","payload":{"key":"done"}}),
    );
    assert_eq!(
        toggled["widget"]["spec"]["body"]["children"][1]["checked"],
        true
    );
    let refreshed = host.post("/widgets/score/action", json!({"action":"refresh"}));
    assert_eq!(refreshed["ok"], true, "{refreshed}");

    // Audit log records widget id, action, session, and caller identity without leaking tokens.
    wait_within("audit log lines flushed", Duration::from_secs(5), || {
        let heard = host.heard.lock().unwrap();
        heard.contains(&format!(
            "clarp-host: widget action: id=score action=prompt_agent session=echo caller={device_id}"
        )) && heard.contains(&format!(
            "clarp-host: widget action suppressed (duplicate within cooldown): id=score action=prompt_agent session=echo caller={device_id}"
        )) && heard.contains(
            "clarp-host: widget action: id=score action=prompt_agent session=echo caller=owner"
        ) && heard.contains(
            "clarp-host: widget action: id=score action=state_inc caller=owner"
        ) && heard.contains(
            "clarp-host: widget action: id=score action=refresh caller=owner"
        )
    });
    let heard = host.heard.lock().unwrap().clone();
    assert!(!heard.contains(TOKEN), "owner token leaked in audit log");
    assert!(
        !heard.contains(&device_token),
        "device token leaked in audit log"
    );
}

#[test]
fn widgets_auth_scope_and_bound_publication() {
    let place = Place::new("widgets-auth");
    let codex = place.root.join("codex");
    program(&codex, CODEX);
    let host = place.start_in(
        TOKEN,
        &[],
        &[("CLARP_CODEX_PROGRAM", codex.to_str().unwrap())],
    );
    let tools = clarp_host::tool_token(TOKEN);
    let limited = pair(&host, "limited");
    let full = pair(&host, "full");
    assert_eq!(host.ask_as("", "GET", "/widgets", None).0, 401);
    assert_eq!(host.ask_as(&tools, "GET", "/widgets", None).0, 200);
    assert_eq!(host.ask_as(&full, "GET", "/widgets", None).0, 200);
    assert_eq!(
        host.ask_as(&tools, "PUT", "/widgets/score", Some(&template()))
            .0,
        200
    );
    assert_eq!(
        host.ask_as(
            &tools,
            "POST",
            "/widgets/score/action",
            Some(&json!({"action":"refresh"}))
        )
        .0,
        200
    );
    for (method, path) in [
        ("GET", "/widgets"),
        ("GET", "/widgets/score"),
        ("PUT", "/widgets/score"),
        ("DELETE", "/widgets/score"),
        ("POST", "/widgets/score/action"),
        ("POST", "/widgets/score/publish"),
    ] {
        assert_eq!(
            host.ask_as(&limited, method, path, Some(&json!({}))).0,
            403,
            "{method} {path}"
        );
    }
    assert_eq!(host.ask_as(&tools, "DELETE", "/widgets/score", None).0, 200);

    let private = bound_agent(&host, "Private", &own_home(&place, "private-home"));
    let open = host.new_agent("Open");
    for who in [&private, &open] {
        host.send(who, "begin", "first");
        wait_for("first turn", || host.state(who) == "done");
    }
    let turn = first_turn_token(&place, &agent_id(&host, &private));
    let open_turn = first_turn_token(&place, &agent_id(&host, &open));
    let headers = |turn: &str, body: Value, method, path| {
        fetch(
            &host,
            &tools,
            method,
            path,
            &[("x-clarp-turn", turn), ("content-type", "application/json")],
            body.to_string().as_bytes(),
        )
    };
    let mut request = template();
    request["publish_to_session"] = json!(open);
    assert_eq!(
        headers(&turn, request.clone(), "PUT", "/widgets/private").status,
        403
    );
    request["publish_to_session"] = json!(private);
    assert_eq!(
        headers(&turn, request, "PUT", "/widgets/private").status,
        200
    );
    assert_eq!(host.ask_as(&full, "GET", "/widgets/private", None).0, 200);
    let hidden = headers(&open_turn, Value::Null, "GET", "/widgets/private");
    assert_eq!(hidden.status, 403);
    let listed = headers(&open_turn, Value::Null, "GET", "/widgets");
    assert_eq!(listed.status, 200);
    assert!(!String::from_utf8_lossy(&listed.body).contains("\"private\""));
    assert_eq!(
        headers(
            &open_turn,
            json!({"action":"refresh"}),
            "POST",
            "/widgets/private/action"
        )
        .status,
        403
    );
    assert_eq!(
        headers(
            &open_turn,
            json!({"session":"open"}),
            "POST",
            "/widgets/private/publish"
        )
        .status,
        403
    );

    let (status, _) = host.ask("PUT", "/widgets/shared", Some(&template()));
    assert_eq!(status, 200);
    let changed = headers(
        &turn,
        json!({"action":"state_set","payload":{"key":"score","value":"private update"}}),
        "POST",
        "/widgets/shared/action",
    );
    assert_eq!(
        changed.status,
        200,
        "{}",
        String::from_utf8_lossy(&changed.body)
    );
    let denied = headers(
        &open_turn,
        json!({"action":"refresh"}),
        "POST",
        "/widgets/shared/action",
    );
    assert_eq!(denied.status, 403);
    assert!(!String::from_utf8_lossy(&denied.body).contains("private update"));
    wait_within(
        "agent widget action audited",
        Duration::from_secs(5),
        || {
            host.heard.lock().unwrap().contains(&format!(
                "clarp-host: widget action: id=shared action=state_set caller=agent:{private}"
            ))
        },
    );
    assert!(
        !host.heard.lock().unwrap().contains(&turn),
        "turn token leaked in audit log"
    );
}

#[test]
fn widgets_disabled_removes_routes_and_feature_without_creating_storage() {
    let place = Place::new("widgets-disabled");
    let host = place.start_in(TOKEN, &[], &[("CLARP_MODULES_DISABLE", "widgets")]);
    let info = host.get("/server-info");
    assert!(info["contract"]["features"].get("custom_widgets").is_none());
    assert!(
        !info["modules"]
            .as_array()
            .unwrap()
            .contains(&json!("widgets"))
    );
    assert_eq!(host.ask("GET", "/widgets", None).0, 404);
    assert_eq!(host.ask("PUT", "/widgets/score", Some(&template())).0, 404);
    assert!(!place.root.join("data/widgets").exists());
}
