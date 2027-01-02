use super::*;

#[test]
fn installed_reader_uses_one_switch_across_devices_even_when_due() {
    let place = Place::new("reviewer-switch");
    let clock = place.root.join("offset");
    let model = place.root.join("codex");
    let called = place.root.join("invoked");
    program(
        &model,
        &format!(
            r#"#!/usr/bin/env python3
import json,sys
data=json.load(sys.stdin)
open('{}','a').write('called')
plan=dict(notebook=json.dumps(data['messages']),schedule=[],cancel=[],read_page=None)
print(json.dumps(dict(type='item.completed',item=dict(id='x',type='agent_message',text=json.dumps(plan)))))
print(json.dumps(dict(type='turn.completed',usage=dict(input_tokens=1,output_tokens=1))))
"#,
            called.display()
        ),
    );
    let start = || {
        place.start_in(
            OWNER,
            &[],
            &[
                ("CLARP_CODEX_PROGRAM", model.to_str().unwrap()),
                ("CLARP_TEST_CLOCK_OFFSET_FILE", clock.to_str().unwrap()),
            ],
        )
    };
    let advance = |n: i64| std::fs::write(&clock, (n * 600_000).to_string()).unwrap();
    advance(0);
    let host = start();
    let chat = host.new_agent("Amber");
    let preview = host.post("/plugins/preview", folder("1.0.0", "Stay quiet."));
    let installed = approve(&host, "/plugins/install", &preview);
    let key = installed["janitors"][0]["contact_session"]
        .as_str()
        .unwrap();
    let url = format!("/janitors/{key}");
    let toggle = format!("{url}/enabled");
    let runs = format!("{url}/runs?limit=1");
    let (status, edited) = host.ask(
        "PATCH",
        &format!("{ROOT}/settings"),
        Some(&json!({"revision":installed["revision"],"backend":"codex","interval_seconds":300})),
    );
    assert_eq!(status, 200);
    let mut current = host.post(
        &format!("{ROOT}/enable"),
        json!({"revision":edited["revision"]}),
    );
    for (i, device) in ["iOS", "Android", "Desktop"].iter().enumerate() {
        let (token, _) = pair(&host, device, "full");
        host.send(&chat, device, &format!("setup-{i}"));
        wait_for("turn finished", || host.state(&chat) == "done");
        let request = json!({"expected_revision":current["revision"],"enabled":false});
        // The timer is due, but its dispatcher is still waiting on the previous deadline.
        advance(i as i64 + 1);
        let (code, answer) = host.ask_as(&token, "POST", &toggle, Some(&request));
        assert_eq!(code, 200, "{answer}");
        assert_eq!(answer["janitor"]["enabled"], false);
        assert_eq!(host.ask_as(&token, "POST", &toggle, Some(&request)).0, 409);
        let paused = host.get("/functions/pod.follow-up");
        assert_eq!(paused["revision"], answer["janitor"]["revision"]);
        assert_eq!(paused["enabled"], false);
        assert_eq!(host.get(&runs)["runs"], json!([]));
        assert!(!called.exists());
        if i == 2 {
            break;
        }
        current = host.post(
            &format!("{ROOT}/enable"),
            json!({"revision":paused["revision"]}),
        );
        assert_eq!(host.get(&url)["janitor"]["enabled"], true);
    }
    drop(host);
    let host = start();
    let paused = host.get(&url);
    assert_eq!(paused["janitor"]["enabled"], false);
    let enabled = host.post(
        &toggle,
        json!({"expected_revision":paused["janitor"]["revision"],"enabled":true}),
    );
    assert_eq!(enabled["janitor"]["enabled"], true);
    assert_eq!(host.get("/functions/pod.follow-up")["enabled"], true);
    host.send(&chat, "new request", "resumed");
    wait_for("post-resume answer", || host.state(&chat) == "done");
    advance(4);
    host.post("/plugins/preview", folder("1.1.0", "Stay quiet."));
    wait_for("new review", || {
        host.get(&runs)["runs"][0]["outcome"] == "reviewed"
    });
    let row = &host.get(&runs)["runs"][0];
    assert_eq!(row["session"], key);
    assert_eq!(row["agent_id"], paused["janitor"]["agent_id"]);
    assert!(row["run_id"].is_string() && row["created_at"].is_number());
    assert_eq!(row["results"], json!([]));
    assert_eq!(std::fs::read_to_string(called).unwrap(), "called");
    let notes = host.get(&format!("{ROOT}/export"))["notebook"].to_string();
    assert!(notes.contains("new request") && !notes.contains("Desktop"));
}

#[test]
fn legacy_reader_edits_preserve_private_settings_and_require_a_current_revision() {
    let place = Place::new("reviewer-options");
    let host = place.start_with_token(OWNER);
    let (full, _) = pair(&host, "Phone", "full");
    let (limited, _) = pair(&host, "Limited", "limited");
    let preview = host.post("/plugins/preview", folder("1.0.0", "Default"));
    let installed = approve(&host, "/plugins/install", &preview);
    let url = format!(
        "/janitors/{}",
        installed["janitors"][0]["contact_session"]
            .as_str()
            .unwrap()
    );
    let (status,edited)=host.ask("PATCH",&format!("{ROOT}/settings"),Some(&json!({"revision":installed["revision"],"backend":"codex","prompt":"Private text","interval_seconds":387,"options":{"excluded_chats":["excluded"]}})));
    assert_eq!(status, 200, "{edited}");
    let catalog = host.get("/janitors");
    assert!(!catalog.to_string().contains("Private text"));
    let template = catalog["templates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|v| v["id"] == "plugin")
        .unwrap();
    assert_eq!(template["creatable"], false);
    let item = &host.get(&url)["janitor"];
    let attachment = &item["attachments"][0];
    assert_eq!(attachment["config"]["interval_seconds"], 387);
    assert!(
        catalog["triggers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["trigger_id"] == attachment["trigger_id"])
    );
    let configure = format!("{url}/configure");
    let mut body = json!({"expected_revision":item["revision"],"template_id":"plugin","scope":{"agent_ids":[],"exclude_agent_ids":[]},"attachments":[attachment],"backend":"codex","model":"test-reader","effort":"high"});
    {
        let token = limited;
        for (method, path, payload) in [
            ("GET", format!("{url}/runs"), None),
            ("POST", configure.clone(), Some(body.clone())),
            (
                "POST",
                format!("{url}/enabled"),
                Some(json!({"expected_revision":item["revision"],"enabled":true})),
            ),
        ] {
            assert_eq!(host.ask_as(&token, method, &path, payload.as_ref()).0, 403);
        }
    }
    for extra in [
        json!({"options":{"excluded_chats":[]}}),
        json!({"scope":{"agent_ids":["a"]}}),
        json!({"attachments":[]}),
        json!({"template_id":"scheduled-prompt"}),
    ] {
        let mut invalid = body.clone();
        invalid
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        assert_eq!(host.ask("POST", &configure, Some(&invalid)).0, 400);
    }
    for effort in ["high", "medium"] {
        body["effort"] = json!(effort);
        let (code, saved) = host.ask_as(&full, "POST", &configure, Some(&body));
        assert_eq!(code, 200, "{saved}");
        assert_eq!(host.ask("POST", &configure, Some(&body)).0, 409);
        let state = host.get("/functions/pod.follow-up");
        let job = &state["janitors"][0];
        assert_eq!(job["options"][0]["value"], json!(["excluded"]));
        assert_eq!(job["current_config"]["prompt"], "Private text");
        assert_eq!(job["current_config"]["interval_seconds"], 387);
        assert_eq!(job["current_config"]["model"], "test-reader");
        assert_eq!(job["current_config"]["effort"], effort);
        assert_eq!(saved["janitor"]["revision"], state["revision"]);
        body["expected_revision"] = state["revision"].clone();
        for key in ["backend", "model"] {
            body.as_object_mut().unwrap().remove(key);
        }
        body["attachments"][0]
            .as_object_mut()
            .unwrap()
            .remove("next_run_at");
    }
}

#[test]
fn personal_agent_commands_control_the_same_installed_reviewer() {
    let place = Place::new("reviewer-command");
    let at = super::super::agent_capabilities::scene(&place);
    let host = &at.host;
    let run = |args: &[&str]| {
        let mut words = vec!["pod-admin"];
        words.extend_from_slice(args);
        at.said(&place, &words)
    };
    assert_eq!(at.from("", "GET", "/functions", &Value::Null).0, 403);
    assert_eq!(
        at.from("bad", "POST", "/plugins/preview", &folder("1.0.0", "Other"))
            .0,
        403
    );
    let id = "pod.follow-up";
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../plugins/follow-up");
    let v = run(&["plugin", "preview", path.to_str().unwrap()]);
    let digest = v["digest"].as_str().unwrap();
    assert_eq!(run(&["plugin", "source", digest])["digest"], digest);
    let item = run(&["plugin", "install", digest, "0"]);
    let session = item["janitors"][0]["contact_session"].as_str().unwrap();
    let rev = || run(&["plugin", "show", id])["revision"].to_string();
    assert!(run(&["plugin", "list"])["functions"].is_array());
    run(&[
        "plugin",
        "settings",
        id,
        &rev(),
        r#"{"interval_seconds":555,"backend":"codex"}"#,
    ]);
    assert_eq!(run(&["plugin", "enable", id, &rev()])["enabled"], true);
    run(&["janitor", "pause", session]);
    assert_eq!(host.get("/functions/pod.follow-up")["enabled"], false);
    let path = format!("/janitors/{session}");
    at.done(
        "POST",
        &format!("{path}/configure"),
        &json!({"expected_revision":rev().parse::<u64>().unwrap(),"effort":"high"}),
    );
    at.done(
        "POST",
        &format!("{path}/enabled"),
        &json!({"expected_revision":rev().parse::<u64>().unwrap(),"enabled":true}),
    );
    at.done("GET", &format!("{path}/runs"), &Value::Null);
    let _private = at.private(&place);
    assert!(run(&["plugin", "list"])["functions"].is_array());
    assert_eq!(run(&["plugin", "source", digest])["digest"], digest);
    assert_eq!(run(&["plugin", "show", id])["enabled"], true);
    run(&["plugin", "disable", id, &rev()]);
    let next = host.post("/plugins/preview", folder("1.1.0", "Leave notes."));
    assert_eq!(
        run(&[
            "plugin",
            "update",
            id,
            next["digest"].as_str().unwrap(),
            &rev()
        ])["version"],
        "1.1.0"
    );
    run(&["plugin", "remove", id, &rev(), "--keep-data"]);
    assert_eq!(host.ask("GET", "/functions/pod.follow-up", None).0, 404);
}

#[test]
fn a_personal_automation_turn_works_after_it_ends_and_a_stale_one_explains_recovery() {
    use super::super::bound_privacy::{agent_id, first_turn_token};
    let place = Place::new("plugin-automation-turn");
    let offset = place.root.join("offset");
    std::fs::write(&offset, "0").unwrap();
    let at = super::super::agent_capabilities::scene_with(
        &place,
        &[("CLARP_TEST_CLOCK_OFFSET_FILE", offset.to_str().unwrap())],
    );
    let task = at.host.new_agent("Timer");
    assert_eq!(
        at.tool(
            &place,
            &[
                "pod-admin",
                "prompt",
                "--from",
                &at.open,
                "--to",
                &task,
                "--text",
                "Review the folder."
            ]
        )
        .0,
        0
    );
    wait_for("automated turn ended", || at.host.state(&task) == "done");
    let token = first_turn_token(&place, &agent_id(&at.host, &task));
    let ask = || {
        at.from(
            &token,
            "POST",
            "/plugins/preview",
            &folder("1.0.0", "Stay quiet."),
        )
    };
    assert_eq!(ask().0, 200);
    std::fs::write(&offset, "691200000").unwrap();
    let (code, answer) = ask();
    assert_eq!(code, 403);
    assert!(
        answer["error"].as_str().unwrap().contains("new turn"),
        "{answer}"
    );
}

#[test]
fn signed_personal_and_organization_callers_have_distinct_views_with_bound_chats() {
    use super::super::bound_privacy::{agent_id, first_turn_token};
    let place = Place::new("mixed-reviewers");
    let at = super::super::agent_capabilities::scene(&place);
    let _bound = at.private(&place);
    let work = at.host.new_agent("Team");
    at.host.send(&work, "test", "for-team");
    wait_for("team turn", || at.host.state(&work) == "done");
    let team_id = agent_id(&at.host, &work);
    let team_turn = first_turn_token(&place, &team_id);
    let mut at = at;
    drop(at.host);
    let mut r = kept_records(&place, "agent").remove(&team_id).unwrap();
    r["org_id"] = json!("test-organization");
    keep_record(&place, "agent", &team_id, &r);
    at.host = place.start_with_token(super::super::agent_capabilities::TOKEN);
    let host = &at.host;
    let both = |method: &str, path: &str, b: &Value| {
        let denied = at.from(&team_turn, method, path, b);
        assert_eq!(denied.0, 403, "{method} {path} {denied:?}");
        at.done(method, path, b)
    };
    let package = both("POST", "/plugins/preview", &folder("1.0.0", "Stay quiet."));
    let source = format!("/plugins/source/{}", package["digest"].as_str().unwrap());
    both("GET", &source, &Value::Null);
    let installed = both(
        "POST",
        "/plugins/install",
        &json!({"revision":0,"digest":package["digest"]}),
    );
    let session = installed["janitors"][0]["contact_session"]
        .as_str()
        .unwrap();
    let edit = both(
        "PATCH",
        &format!("{ROOT}/settings"),
        &json!({"revision":installed["revision"],"backend":"codex"}),
    );
    let enabled = both(
        "POST",
        &format!("{ROOT}/enable"),
        &json!({"revision":edit["revision"]}),
    );
    let saved = both(
        "POST",
        &format!("/janitors/{session}/configure"),
        &json!({"expected_revision":enabled["revision"],"effort":"high"}),
    );
    assert_eq!(saved["janitor"]["enabled"], true);
    both("GET", &format!("/janitors/{session}/runs"), &Value::Null);
    let paused = both(
        "POST",
        &format!("{ROOT}/disable"),
        &json!({"revision":saved["janitor"]["revision"]}),
    );
    let preview = both("POST", "/plugins/preview", &folder("1.1.0", "Stay quiet."));
    let updated = both(
        "POST",
        &format!("{ROOT}/update"),
        &json!({"revision":paused["revision"],"digest":preview["digest"]}),
    );
    for path in [
        "/functions",
        "/functions/pod.follow-up",
        &format!("{ROOT}/scheduled"),
        &format!("{ROOT}/export"),
    ] {
        both("GET", path, &Value::Null);
    }
    let issued = at.done(
        "POST",
        "/pairing/issue",
        &json!({"device_name":"Phone","scope":"full","url":"https://host.example:7690"}),
    );
    let (code, paired) = host.ask_as(
        "",
        "POST",
        "/pairing/exchange",
        Some(&json!({"code":issued["code"],"device_name":""})),
    );
    assert_eq!(code, 201);
    let phone = paired["device"]["token"].as_str().unwrap();
    assert_eq!(host.ask_as(phone, "GET", "/functions", None).0, 200);
    assert_eq!(
        host.ask_as(phone, "GET", &format!("/janitors/{session}/runs"), None)
            .0,
        200
    );
    both(
        "DELETE",
        &format!("{ROOT}?revision={}&keep_data=false", updated["revision"]),
        &Value::Null,
    );
}

#[test]
fn export_for_a_turn_rechecks_privacy_even_while_off() {
    let place = Place::new("private-before-review");
    let at = super::super::agent_capabilities::scene(&place);
    let host = &at.host;
    let chat = host.new_agent("Walk");
    let preview = host.post("/plugins/preview", folder("1.0.0", "Stay quiet."));
    let installed = approve(host, "/plugins/install", &preview);
    let mut state = json!({"since_ms":1,"cursors":{},"timers":{"old":{"to":chat,"at":"2039-05-12 12:00","text":"private-timer"}}});
    state["cursors"][&chat] = json!(0);
    host.post(&format!("{ROOT}/import"),json!({"revision":installed["revision"],"state":state,"notebook":"private-notebook","paused":true,"allowed_only":true}));
    host.post(
        "/agent-provider",
        json!({"session":chat,"cloud_speech":false}),
    );
    let path = format!("{ROOT}/export");
    let personal = at.done("GET", &path, &Value::Null);
    assert_eq!(personal["withheld"], true, "{personal}");
    assert!(!personal.to_string().contains("private-"));
    let admin = fetch(
        host,
        super::super::agent_capabilities::TOKEN,
        "GET",
        &path,
        &[("x-clarp-turn", &at.turn)],
        b"",
    );
    assert_eq!(admin.status, 200);
    assert!(!String::from_utf8_lossy(&admin.body).contains("private-"));
    let original = host.get(&path);
    assert_eq!(original["notebook"], "private-notebook");
    assert_eq!(original["state"]["timers"]["old"]["text"], "private-timer");
}

#[test]
fn signed_schedule_and_goal_turns_can_operate_an_installed_reviewer() {
    use super::super::bound_privacy::{agent_id, signed_turn_token};
    let place = Place::new("reviewer-background");
    let clock = place.root.join("offset");
    let program_path = place.root.join("codex");
    program(&program_path, super::super::native_agent_goal::CODEX);
    let start = || {
        place.start_in(
            OWNER,
            &["--schedules-checked-every-ms", "100"],
            &[
                ("CLARP_TEST_CLOCK_OFFSET_FILE", clock.to_str().unwrap()),
                ("CLARP_CODEX_PROGRAM", program_path.to_str().unwrap()),
            ],
        )
    };
    std::fs::write(&clock, "0").unwrap();
    let host = start();
    let timer = host.new_agent("Alarm");
    let schedule = json!({"session":timer,"name":"Clock","cron_expression":"* * * * *","prompt":"Look again."});
    let (status, created) = host.ask("POST", "/agent-schedules", Some(&schedule));
    assert_eq!(status, 201, "{created}");
    let preview = host.post("/plugins/preview", folder("1.0.0", "Leave notes."));
    let installed = approve(&host, "/plugins/install", &preview);
    let path = format!(
        "/janitors/{}/runs",
        installed["janitors"][0]["contact_session"]
            .as_str()
            .unwrap()
    );
    drop(host);
    std::fs::write(&clock, "65000").unwrap();
    let host = start();
    let check = |key: &str, n: u64| {
        let token = signed_turn_token(&place, &agent_id(&host, key), n);
        for url in ["/functions/pod.follow-up", path.as_str()] {
            let response = fetch(
                &host,
                &clarp_host::tool_token(OWNER),
                "GET",
                url,
                &[("x-clarp-turn", &token)],
                b"",
            );
            assert_eq!(
                response.status,
                200,
                "{url} {key} {}",
                String::from_utf8_lossy(&response.body)
            );
        }
    };
    wait_for("first scheduled run", || host.state(&timer) == "done");
    check(&timer, 1);
    host.post(
        "/agents",
        json!({"name":"Ridge","session":"ridge","backend":"codex"}),
    );
    host.send("ridge", "Start a thread", "open");
    wait_for("opening turn", || host.state("ridge") == "done");
    host.post(
        "/agent-goal",
        json!({"session":"ridge","objective":"Look again."}),
    );
    wait_for("new goal turn", || host.state("ridge") == "thinking");
    check("ridge", 2);
    host.post("/stop", json!({"session":"ridge"}));
}
