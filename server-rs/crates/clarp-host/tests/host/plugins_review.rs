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
fn owner_dashboard_uses_approved_source_and_preserves_the_previous_page_until_valid() {
    let place = Place::new("pulse-owner");
    let model = place.root.join("codex");
    program(
        &model,
        r#"#!/usr/bin/env python3
import json,pathlib,sys
root=pathlib.Path(__file__).parent
data=json.load(sys.stdin)
with (root/'runs').open("a") as out: out.write("call\n")
ref=data["messages"][0]["reference"]
note=json.dumps([{"reference":ref,"title":"Friday rehearsal","detail":"Studio B at four."}])
plan={"notebook":note,"schedule":[],"cancel":[]}
print(json.dumps({"type":"item.completed","item":{"id":"x","type":"agent_message","text":json.dumps(plan)}}))
print(json.dumps({"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}))
"#,
    );
    let units = place.root.join(".config/systemd/user");
    std::fs::create_dir_all(&units).unwrap();
    std::fs::write(units.join("pulse-briefing-refresh.timer"), "fixture").unwrap();
    let timer = place.root.join("old-active");
    std::fs::write(&timer, "yes").unwrap();
    program(
        &place.root.join("systemctl"),
        r#"#!/bin/sh
test "$4" = pulse-briefing-refresh.timer || exit 2
case "$2" in
is-active) test -e "$HOME/old-active";;
disable) rm "$HOME/old-active";;
enable) touch "$HOME/old-active";;
*) exit 3;;
esac
"#,
    );
    let path_env = format!("{}:/usr/bin:/bin", place.root.display());
    let start = || {
        place.start_in(
            OWNER,
            &[],
            &[
                ("CLARP_CODEX_PROGRAM", model.to_str().unwrap()),
                ("HOME", place.root.to_str().unwrap()),
                ("PATH", &path_env),
            ],
        )
    };
    let host = start();
    let path = "/dashboards/pulse-briefing";
    let prior = json!({"kind":"native","title":"Prior","spec":{"blocks":[{"type":"hero","title":"Previous page"}]}});
    assert_eq!(host.ask("PUT", path, Some(&prior)).0, 200);
    let session = host.new_agent("Studio");
    let source = place.root.join("data/own-plugins/brief");
    std::fs::create_dir_all(&source).unwrap();
    let script = include_str!("../../../../../plugins/pulse/page.sh");
    let manifest = include_str!("../../../../../plugins/pulse/pod-plugin.toml");
    let instructions = include_str!("../../../../../plugins/pulse/brief.md");
    let mut uploaded = json!({"files":{}});
    for (name, text) in [
        ("pod-plugin.toml", manifest),
        ("page.sh", script),
        ("brief.md", instructions),
    ] {
        std::fs::write(source.join(name), text).unwrap();
        uploaded["files"][name] = json!(STANDARD.encode(text));
    }
    let own = json!({"own_folder":"brief"});
    assert_eq!(host.ask("POST", "/plugins/preview", Some(&uploaded)).0, 400);
    assert_ne!(
        host.ask_as(
            &clarp_host::tool_token(OWNER),
            "POST",
            "/plugins/preview",
            Some(&own)
        )
        .0,
        200
    );
    assert_ne!(
        host.ask(
            "POST",
            "/plugins/preview",
            Some(&json!({"own_folder":"../brief"}))
        )
        .0,
        200
    );
    std::fs::write(source.join("page.sh"), "echo '{}invalid'").unwrap();
    let bad = host.post("/plugins/preview", own.clone());
    let install = |app: &Host, route: &str, p: &Value| {
        app.post(
            route,
            json!({"digest":p["digest"],"revision":p["revision"],"own_dashboard":true}),
        )
    };
    assert_eq!(
        host.ask(
            "POST",
            "/plugins/install",
            Some(&json!({"digest":bad["digest"],"revision":0}))
        )
        .0,
        400
    );
    let made = install(&host, "/plugins/install", &bad);
    assert_eq!(made["enabled"], false);
    let root = "/plugins/pod.pulse";
    let (status, settings) = host.ask(
        "PATCH",
        &format!("{root}/settings"),
        Some(&json!({"revision":made["revision"],"backend":"codex","interval_seconds":3})),
    );
    assert_eq!(status, 200);
    host.post(
        &format!("{root}/enable"),
        json!({"revision":settings["revision"]}),
    );
    host.send(&session, "Studio B at four", "studio");
    let current = || host.get("/functions/pod.pulse");
    wait_for("invalid page rejected", || {
        current()["janitors"][0]["run_log"][0]["outcome"]
            .as_str()
            .is_some_and(|o| o.contains("dashboard"))
    });
    assert_eq!(host.get(path)["title"], "Prior");
    assert!(timer.exists());
    std::fs::write(source.join("page.sh"), script).unwrap();
    let good = host.post("/plugins/preview", own);
    assert_eq!(good["text"]["page.sh"], script);
    std::fs::write(source.join("page.sh"), "exit 1").unwrap();
    install(&host, &format!("{root}/update"), &good);
    wait_for("good native page", || {
        host.get(path)["spec"]
            .to_string()
            .contains("Studio B at four")
    });
    assert!(!timer.exists());
    let page = host.get(path);
    assert!(page["spec"].to_string().contains(&session));
    let runs = || std::fs::read_to_string(place.root.join("runs")).unwrap();
    let before = runs();
    drop(host);
    let host = start();
    assert_eq!(host.get(path)["spec"], page["spec"]);
    assert_eq!(runs(), before);
    assert_eq!(
        host.get("/dashboards")["dashboards"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["id"] == "pulse-briefing")
            .count(),
        1
    );
    let hide = &page["spec"]["sections"][0]["blocks"][1]["items"][1]["action"];
    assert_eq!(hide["id"], "hide");
    let action = json!({"action":"hide","payload":hide["payload"]});
    let route = format!("{path}/action");
    assert_eq!(host.post(&route, action.clone())["ok"], true);
    assert!(
        !host.get(path)["spec"]
            .to_string()
            .contains("Studio B at four")
    );
    assert_eq!(host.ask("POST", &route, Some(&action)).0, 409);
    let row = host.get("/functions/pod.pulse");
    host.post(
        &format!("{root}/disable"),
        json!({"revision":row["revision"]}),
    );
    assert_eq!(host.get(path)["title"], "Prior");
    let row = host.get("/functions/pod.pulse");
    let (code, _) = host.ask(
        "DELETE",
        &format!("{root}?revision={}&keep_data=false", row["revision"]),
        None,
    );
    assert_eq!(code, 200);
    assert!(timer.exists());
}
