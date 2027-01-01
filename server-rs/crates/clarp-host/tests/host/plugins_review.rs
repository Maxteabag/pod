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
    for scenario in ["mixed", "repeat", "page-loop", "endless", "restart"] {
        let place = Place::new("plugin-pages");
        let model = place.root.join("codex");
        let program_text = r#"#!/usr/bin/env python3
import json,sys
data=json.load(sys.stdin)
address="http://127.0.0.1/fixture"
plan={"notebook":"","schedule":[],"cancel":[],"read_page":address}
import pathlib
if (pathlib.Path(__file__).parent/"ready").exists():
    plan={"notebook":data["messages"][0]["text"],"schedule":[],"cancel":[],"read_page":None}
elif "CASE"=="mixed" and "pages" in data:
    plan={"notebook":"The partial plan caused a fetch","schedule":[],"cancel":[]}
elif data.get("pages_closed"):
    if "CASE"=="mixed":
        assert "pages" not in data
    if "CASE"=="repeat":
        assert data["pages"]=={address:None}
    with open(sys.argv[sys.argv.index("--output-schema")+1]) as f:
        assert "read_page" not in json.load(f)["properties"]
    if "CASE" not in ("endless","restart") and not ("CASE"=="page-loop" and "pages" in data):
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
        let original = host.get(&format!("{ROOT}/export"))["state"]["cursors"][&session].clone();
        host.send(&session, "Check the list", "public-demo");
        wait_for("reply", || {
            host.state(&session) == "done" && host.turns(&session).len() >= 2
        });
        if scenario == "restart" {
            wait_for("first failure recorded", || {
                host.get("/functions/pod.follow-up")["janitors"][0]["run_log"][0]["outcome"]
                    .as_str()
                    .is_some_and(|v| v.contains("no plan"))
            });
            drop(host);
            let host = place.start_in(
                OWNER,
                &[],
                &[("CLARP_CODEX_PROGRAM", model.to_str().unwrap())],
            );
            wait_for("reported as unreviewed after restart", || {
                host.get("/functions/pod.follow-up")["janitors"][0]["run_log"][0]["outcome"]
                    .as_str()
                    .is_some_and(|v| v.contains("not reviewed"))
            });
            assert_ne!(
                host.get(&format!("{ROOT}/export"))["state"]["cursors"][&session],
                original
            );
            continue;
        }
        let state = || host.get(&format!("{ROOT}/export"));
        if scenario == "endless" {
            let outcome = || {
                host.get("/functions/pod.follow-up")["janitors"][0]["run_log"][0]["outcome"].clone()
            };
            wait_for("incomplete review recorded", || outcome().is_string());
            assert!(outcome().as_str().unwrap().contains("no plan"));
            assert_eq!(state()["state"]["cursors"][&session], original);
            std::fs::write(place.root.join("ready"), "").unwrap();
            wait_for("retry with the same messages", || {
                state()["notebook"] == "Check the list"
            });
        }
        wait_for("cursor saved", || {
            state()["state"]["cursors"][&session]
                .as_u64()
                .is_some_and(|c| c > 0)
        });
        if scenario == "mixed" {
            assert_eq!(state()["pending_wakes"]["booking"]["note"], "Booking");
        }
        if scenario != "endless" {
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

#[test]
fn a_reply_to_a_message_steered_during_lockdown_stays_private() {
    let place = Place::new("review-steer");
    let claude = place.root.join("claude");
    program(&claude, super::super::queue_steer::CLAUDE);
    let model = place.root.join("codex");
    program(
        &model,
        r#"#!/usr/bin/env python3
import json,sys
data=json.load(sys.stdin)
plan={"notebook":json.dumps(data["messages"]),"schedule":[],"cancel":[],"read_page":None}
print(json.dumps({"type":"item.completed","item":{"id":"x","type":"agent_message","text":json.dumps(plan)}}))
print(json.dumps({"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}))
"#,
    );
    let host = place.start_in(
        OWNER,
        &[],
        &[
            ("CLARP_CODEX_PROGRAM", model.to_str().unwrap()),
            ("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap()),
        ],
    );
    let m = host.post("/agents", json!({"name":"Steer","backend":"claude"}));
    let session = m["session"].as_str().unwrap();
    host.send(session, "work", "work");
    wait_for("started", || place.root.join("started").exists());
    host.send(session, "more", "more");
    std::fs::write(place.root.join("go"), "").unwrap();
    wait_for("ready to steer", || {
        host.get(&format!("/turn-queue?session={session}"))["steerable"] == true
    });
    assert_eq!(host.ask("POST", "/turn-queue/more/steer", None).0, 202);
    wait_for("answer", || {
        host.state(session) == "done"
            && host
                .turns(session)
                .iter()
                .any(|r| r["text"] == "answered both")
    });
    let rows = host.turns(session);
    let steer = rows.iter().find(|r| r["text"] == "more").unwrap();
    let at = steer["sent_at"]
        .as_str()
        .unwrap_or_else(|| steer["timestamp"].as_str().unwrap())
        .parse::<jiff::Timestamp>()
        .unwrap()
        .as_millisecond();
    // Reproduce a completed lock enclosing the extra message only.
    let db = rusqlite::Connection::open(place.root.join("data/lockdown.sqlite")).unwrap();
    db.execute("INSERT INTO review_periods VALUES(?,?,'[]')", [at, at + 1])
        .unwrap();
    drop(db);
    let preview = host.post("/plugins/preview", folder("1.0.0", "Review"));
    let installed = approve(&host, "/plugins/install", &preview);
    let (code, edited) = host.ask(
        "PATCH",
        &format!("{ROOT}/settings"),
        Some(&json!({"backend":"codex","revision":installed["revision"]})),
    );
    assert_eq!(code, 200);
    let mut history = json!({"since_ms":1,"cursors":{},"timers":{}});
    history["cursors"][session] = json!(0);
    let imported=host.post(&format!("{ROOT}/import"),json!({"revision":edited["revision"],"state":history,"notebook":"","paused":true,"allowed_only":true}));
    host.post(
        &format!("{ROOT}/enable"),
        json!({"revision":imported["revision"]}),
    );
    let note = || {
        host.get(&format!("{ROOT}/export"))["notebook"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    wait_for("initial message included", || note().contains("work"));
    assert!(!note().contains("answered both"), "{}", note());
}

#[test]
fn a_janitors_question_and_install_notice_have_independent_visibility() {
    let place = Place::new("plugin-inbox-scope");
    let claude = place.root.join("claude");
    program(&claude, &format!("#!/bin/sh\n{STAND_IN_ANSWERS}"));
    let host = place.start_in(
        OWNER,
        &[],
        &[("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap())],
    );
    let (phone, _) = pair(&host, "Owner device", "full");
    let (limited, _) = pair(&host, "Limited device", "limited");
    // Seed the ordinary journal before conversion, since the public API
    // does not let a caller speak on a janitor's behalf.
    let made = host.post(
        "/agents",
        json!({"name":"Plugin Example","backend":"claude"}),
    );
    let session = made["session"].as_str().unwrap();
    assert!(session.starts_with("plugin-"));
    let question =
        json!({"session":session,"title":"Use this draft?","question":"Use this draft?"});
    assert_eq!(host.ask("POST", "/decisions", Some(&question)).0, 201);
    for (kind, title, reference) in [
        (
            "release",
            "Installed Example",
            "plugin-install:plugin-example:3",
        ),
        ("release", "Internal result", "elsewhere"),
        ("document", "Internal document", "report"),
    ] {
        let body = json!({"session":session,"type":kind,"title":title,"summary":"Example","reference_id":reference,"payload":{"content":"Test","version":"1.0.0"}});
        let (status, answer) = host.ask("POST", "/artifacts", Some(&body));
        assert_eq!(status, 201, "{answer}");
    }
    let (status, reply) = host.ask("POST", "/janitors", Some(&every_minute(session, 120)));
    assert_eq!(status, 200, "{reply}");
    let read = |token: &str| {
        let (status, page) = host.ask_as(token, "GET", "/attention/inbox", None);
        assert!(matches!(status, 200 | 401 | 403), "{page}");
        assert!(!page.to_string().contains("Internal result"));
        assert!(!page.to_string().contains("Internal document"));
        page
    };
    for token in [phone.as_str(), OWNER] {
        let page = read(token);
        let rows = page["artifacts"].as_array().unwrap();
        assert_eq!(
            rows.iter()
                .filter(|a| a["title"] == "Installed Example")
                .count(),
            1,
            "{page}"
        );
        assert_eq!(
            rows.iter()
                .filter(|a| a["title"] == "Use this draft?")
                .count(),
            1,
            "{page}"
        );
    }
    for token in [limited, clarp_host::tool_token(OWNER)] {
        assert!(!read(&token).to_string().contains("Installed Example"));
    }
}
