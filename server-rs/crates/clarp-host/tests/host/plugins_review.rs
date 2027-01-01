use super::*;

#[test]
fn the_reply_of_a_private_or_excluded_turn_stays_out_after_readmission() {
    let place = Place::new("plugin-private-turn");
    let model = place.root.join("codex");
    program(
        &model,
        r#"#!/usr/bin/env python3
import json,sys
data=json.load(sys.stdin)
plan={"notebook":data["notebook"]+json.dumps(data["messages"]),"schedule":[],"cancel":[],"read_page":None}
print(json.dumps({"type":"item.completed","item":{"id":"x","type":"agent_message","text":json.dumps(plan)}}))
print(json.dumps({"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}))
"#,
    );
    let claude = place.root.join("claude");
    let held = place.root.join("held");
    let script = format!(
        "#!/bin/sh\nread -r message\ncase \"$message\" in *HOLDREPLY*) touch '{0}'; while test -e '{0}';do sleep .05; done\n{2}exit 0;; esac\n{1}",
        held.display(),
        STAND_IN_ANSWERS,
        STAND_IN_ANSWERS.replace("on it", "hidden answer")
    );
    program(&claude, &script);
    let host = place.start_in(
        OWNER,
        &[],
        &[
            ("CLARP_CODEX_PROGRAM", model.to_str().unwrap()),
            ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
        ],
    );
    let m = host.post("/agents", json!({"name":"Amber","backend":"claude"}));
    let session = m["session"].as_str().unwrap();
    let id = &m["agent"]["agent_id"];
    host.send(session, "HOLDREPLY before setup", "before-install");
    wait_for("the pre-install turn to begin", || held.exists());
    let preview = host.post("/plugins/preview", folder("1.0.0", "Keep messages."));
    let installed = approve(&host, "/plugins/install", &preview);
    let (code, edited) = host.ask(
        "PATCH",
        &format!("{ROOT}/settings"),
        Some(&json!({"backend":"codex","interval_seconds":2,"revision":installed["revision"]})),
    );
    assert_eq!(code, 200);
    host.post(
        &format!("{ROOT}/enable"),
        json!({"revision":edited["revision"]}),
    );
    std::fs::remove_file(&held).unwrap();
    wait_for("late pre-install answer", || host.state(session) == "done");
    host.send(session, "after setup", "after-setup");
    let setup = || host.get(&format!("{ROOT}/export"))["notebook"].to_string();
    wait_for("post-enable message", || setup().contains("after setup"));
    assert!(!setup().contains("hidden answer"));
    let change = |exclude: bool, hide: bool| {
        if exclude {
            let current = host.get(&format!("{ROOT}/export"));
            let ids = if hide { json!([id]) } else { json!([]) };
            let (status, result) = host.ask(
                "PATCH",
                &format!("{ROOT}/settings"),
                Some(&json!({"revision":current["revision"],"options":{"excluded_chats":ids}})),
            );
            assert_eq!(status, 200, "{result}");
        } else {
            host.post(
                "/agent-provider",
                json!({"session":session,"cloud_speech":!hide}),
            );
        }
    };
    for exclude in [false, true] {
        change(exclude, true);
        host.send(
            session,
            "HOLDREPLY private question",
            &format!("hidden-{exclude}"),
        );
        wait_for("the private turn to begin", || held.exists());
        let before = host.get(&format!("{ROOT}/export"))["revision"]
            .as_u64()
            .unwrap();
        wait_for("a sweep while hidden", || {
            host.get(&format!("{ROOT}/export"))["revision"]
                .as_u64()
                .unwrap()
                > before
        });
        change(exclude, false);
        std::fs::remove_file(&held).unwrap();
        wait_for("private answer", || host.state(session) == "done");
        let visible = format!("visible again {exclude}");
        host.send(session, &visible, &format!("shown-{exclude}"));
        wait_for("the visible answer", || host.state(session) == "done");
        let notes = || {
            host.get(&format!("{ROOT}/export"))["notebook"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        wait_for("the public reply", || {
            notes().contains(&visible) && notes().contains("on it")
        });
        assert!(!notes().contains("private question"));
        assert!(!notes().contains("hidden answer"), "{}", notes());
    }
}

#[test]
fn a_repeat_or_a_reader_that_keeps_asking_for_pages_cannot_stall_the_cursor() {
    for scenario in ["mixed", "repeat", "endless"] {
        let place = Place::new("plugin-pages");
        let model = place.root.join("codex");
        let program_text = r#"#!/usr/bin/env python3
import json,sys
data=json.load(sys.stdin)
address="http://127.0.0.1/fixture"
plan={"notebook":"","schedule":[],"cancel":[],"read_page":address}
if "CASE"=="mixed" and "pages" in data:
    plan={"notebook":"The partial plan caused a fetch","schedule":[],"cancel":[]}
elif data.get("pages_closed"):
    if "CASE"=="mixed":
        assert "pages" not in data
    else:
        assert data["pages"]=={address:None}
    with open(sys.argv[sys.argv.index("--output-schema")+1]) as f:
        assert "read_page" not in json.load(f)["properties"]
    if "CASE"!="endless":
        plan={"notebook":"Finished with the repeated page","schedule":[],"cancel":[]}
if "CASE"=="mixed":
    plan["schedule"]=[{"key":"booking","reference":data["messages"][0]["reference"],"note":"Booking","requested":False,"at":"2040-05-12T12:00:00Z"}]
print(json.dumps({"type":"item.completed","item":{"id":"x","type":"agent_message","text":json.dumps(plan)}}))
print(json.dumps({"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}))
"#;
        program(&model, &program_text.replace("CASE", scenario));
        let host = place.start_in(
            OWNER,
            &[],
            &[("CLARP_CODEX_PROGRAM", model.to_str().unwrap())],
        );
        let session = host.new_agent("Page");
        let preview = host.post("/plugins/preview", folder("1.0.0", "Check a page."));
        let installed = approve(&host, "/plugins/install", &preview);
        let (code, edited) = host.ask(
            "PATCH",
            &format!("{ROOT}/settings"),
            Some(&json!({"backend":"codex","interval_seconds":2,"revision":installed["revision"]})),
        );
        assert_eq!(code, 200);
        host.post(
            &format!("{ROOT}/enable"),
            json!({"revision":edited["revision"]}),
        );
        host.send(&session, "Check the list", "public-demo");
        wait_for("reply", || {
            host.state(&session) == "done" && host.turns(&session).len() >= 2
        });
        let state = || host.get(&format!("{ROOT}/export"));
        wait_for("cursor saved", || {
            state()["state"]["cursors"][&session]
                .as_u64()
                .is_some_and(|c| c > 0)
        });
        if scenario == "mixed" {
            assert_eq!(state()["pending_wakes"]["booking"]["note"], "Booking");
        }
        if scenario == "endless" {
            assert!(!state()["refusals"].as_array().unwrap().is_empty());
        } else {
            assert_eq!(state()["notebook"], "Finished with the repeated page");
        }
    }
}

#[test]
fn a_second_mixed_request_preserves_the_notebook_and_is_reported() {
    let place = Place::new("plugin-no-plan");
    let model = place.root.join("codex");
    program(
        &model,
        r#"#!/usr/bin/env python3
import json,sys
data=json.load(sys.stdin)
plan={"notebook":"","schedule":[{"key":"invalid"}],"cancel":[],"read_page":"http://127.0.0.1/fixture"}
print(json.dumps({"type":"item.completed","item":{"id":"x","type":"agent_message","text":json.dumps(plan)}}))
print(json.dumps({"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}))
"#,
    );
    let host = place.start_in(
        OWNER,
        &[],
        &[("CLARP_CODEX_PROGRAM", model.to_str().unwrap())],
    );
    let preview = host.post("/plugins/preview", folder("1.0.0", "Review the notebook."));
    let installed = approve(&host, "/plugins/install", &preview);
    let (code, edited) = host.ask(
        "PATCH",
        &format!("{ROOT}/settings"),
        Some(&json!({"backend":"codex","revision":installed["revision"]})),
    );
    assert_eq!(code, 200);
    let imported=host.post(&format!("{ROOT}/import"),json!({"revision":edited["revision"],"state":{"since_ms":1,"cursors":{},"timers":{}},"notebook":"Remember the concert","paused":true,"allowed_only":true}));
    host.post(
        &format!("{ROOT}/enable"),
        json!({"revision":imported["revision"]}),
    );
    let result =
        || host.get("/functions/pod.follow-up")["janitors"][0]["run_log"][0]["outcome"].clone();
    wait_for("reported review", || result().is_string());
    assert_eq!(
        host.get(&format!("{ROOT}/export"))["notebook"],
        "Remember the concert"
    );
    assert!(result().as_str().unwrap().contains("no plan"));
}
