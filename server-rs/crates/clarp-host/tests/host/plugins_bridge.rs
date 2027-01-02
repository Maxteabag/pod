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
