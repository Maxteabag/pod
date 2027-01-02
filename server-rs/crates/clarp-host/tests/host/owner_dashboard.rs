use super::*;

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
if (root/"hold").exists():
    import time
    (root/"reading").touch()
    while (root/"hold").exists(): time.sleep(.02)
    assert len(json.dumps(data))<175000 and data["history_shortened"]
prior=json.loads(data["notebook"] or "[]")
if prior:
    assert not data["commits"]
    assert all(m["text"]!="Studio B at four" for m in data["messages"])
    ref=prior[0]["reference"]
    (root/"incremental").touch()
else:
    assert any(c["subject"]=="Published work" for c in data["commits"])
    ref=next(m["reference"] for m in data["messages"] if m["text"]=="Studio B at four")
    assert any(c["subject"]=="Stage lighting" for c in data["commits"])
past=root/"departed-reference"
for message in data["messages"]:
    if message["text"]=="Bring the score":
        past.write_text(message["reference"])
fresh=any(m["text"]=="Lighting ready" for m in data["messages"])
note=json.dumps([{"reference":ref,"summary":"Plan the lighting","urgency":"Today","group":"needs_you","title":"Friday rehearsal","detail":"Studio B at four. Lighting ready" if fresh else "Studio B at four."},
                 {"reference":ref,"group":"routine","detail":"Meter checks passed"},
                 {"reference":past.read_text(),"group":"moving","title":"Older item","detail":"Waiting"}])
plan={"notebook":note,"schedule":[],"cancel":[]}
print(json.dumps({"type":"item.completed","item":{"id":"x","type":"agent_message","text":json.dumps(plan)}}))
print(json.dumps({"type":"turn.completed"} if (root/"missing-count").exists() else {"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}))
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
    let repo = place.root.join("stage");
    std::fs::create_dir_all(&repo).unwrap();
    git_in(&repo, &["init", "-q"]);
    git_in(&repo, &["commit", "--allow-empty", "-qm", "Stage lighting"]);
    git_in(&repo, &["commit", "--allow-empty", "-qm", "Published work"]);
    git_in(&repo, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git_in(&repo, &["reset", "--soft", "HEAD~1"]);
    let host = start();
    let path = "/dashboards/pulse-briefing";
    let prior = json!({"kind":"native","title":"Prior","spec":{"blocks":[{"type":"hero","title":"Previous page"}]}});
    assert_eq!(host.ask("PUT", path, Some(&prior)).0, 200);
    let made = host.post(
        "/agents",
        json!({"name":"Studio","backend":"scripted","cwd":repo}),
    );
    let session = made["session"].as_str().unwrap().to_owned();
    let studio_id = made["agent"]["agent_id"].clone();
    host.send(&session, "Studio B at four", "studio");
    wait_for("message before activation", || {
        host.state(&session) == "done" && host.turns(&session).len() >= 2
    });
    let departed = host.new_agent("Departed");
    host.send(&departed, "Bring the score", "score");
    wait_for("the second history source", || {
        host.state(&departed) == "done" && host.turns(&departed).len() >= 2
    });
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
    assert!(bad["disclosures"].to_string().contains("helpers"));
    assert_eq!(bad["selected_reader"]["effort"], "medium");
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
    assert_eq!(made["janitors"][0]["current_config"]["backend"], "agy-acp");
    assert_eq!(
        made["janitors"][0]["current_config"]["model"],
        "gemini-4-neon"
    );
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
    assert_eq!(good["replaces"][0]["id"], "pulse-briefing");
    assert!(good["disclosures"].to_string().contains("72 hours"));
    std::fs::write(source.join("page.sh"), "exit 1").unwrap();
    install(&host, &format!("{root}/update"), &good);
    wait_for("good native page", || {
        host.get(path)["spec"]
            .to_string()
            .contains("Studio B at four")
    });
    let spec = host.get(path)["spec"].clone();
    let section = spec["sections"].as_array().unwrap().last().unwrap();
    assert_eq!(section["title"], "Bitter Lesson Telemetry");
    assert_eq!(section["blocks"][0]["items"][0]["value"], "2 tokens");
    assert!(section["blocks"][1].to_string().contains("2 sessions"));
    assert_eq!(section["blocks"][3]["title"], "Filtered Routine Noise");
    assert_eq!(section["blocks"][3]["body"], "Meter checks passed");
    assert!(!timer.exists());
    wait_for("another briefing with no new messages", || {
        std::fs::read_to_string(place.root.join("runs"))
            .unwrap()
            .lines()
            .count()
            >= 4
    });
    wait_for("no duplicate messages or commits", || {
        place.root.join("incremental").exists()
    });
    let tier = || host.get("/pulse-lab")["tiers"][0].clone();
    assert_eq!(tier()["backend"], "codex");
    assert!(tier()["last_run_at_ms"].is_number());
    let (code, _) = host.ask(
        "PATCH",
        "/pulse-lab",
        Some(&json!({"tier":"pulse","interval_mins":15})),
    );
    assert_eq!(code, 200);
    assert_eq!(tier()["interval_mins"], 15);
    assert!(host.get(path)["spec"].to_string().contains(&departed));
    assert_eq!(
        host.ask("DELETE", &format!("/agents/{departed}"), None).0,
        200
    );
    {
        let db = rusqlite::Connection::open(place.root.join("data/modules.db")).unwrap();
        db.execute_batch("CREATE TABLE IF NOT EXISTS janitor_runs(module TEXT,id TEXT,at_ms INTEGER,outcome TEXT,tokens INTEGER,latency_ms INTEGER,reason TEXT)").unwrap();
        for (hours, tokens) in [
            (1, Some(9500)),
            (2, None),
            (28, Some(300)),
            (30, None),
            (80, Some(6000)),
            (81, None),
        ] {
            db.execute(
                "INSERT INTO janitor_runs (module,id,at_ms,tokens) VALUES ('studio','mix',?1,?2)",
                rusqlite::params![now_ms() - hours * 3_600_000_i64, tokens],
            )
            .unwrap();
        }
    }
    host.send(&session, "Lighting ready", "lighting");
    wait_for("message after deletion", || host.state(&session) == "done");
    host.post("/pulse-lab/pulse/refresh", json!({}));
    wait_for("new briefing after a chat was deleted", || {
        host.get(path)["spec"]
            .to_string()
            .contains("Lighting ready")
    });
    let page = host.get(path);
    let total = |p: &Value| {
        p["spec"]["sections"].as_array().unwrap().last().unwrap()["blocks"][0]["items"][0]["value"]
            .clone()
    };
    let totals = |p: &Value| {
        p["spec"]["sections"].as_array().unwrap().last().unwrap()["blocks"][0]["items"].clone()
    };
    let day = totals(&page);
    assert_eq!(day[1]["value"], "9,500 tokens", "{day}");
    assert!(
        day[1]["delta"]
            .as_str()
            .unwrap()
            .contains("without a count")
    );
    assert!(
        page["spec"]
            .to_string()
            .contains("Pulse has counted only since")
    );
    let before_switch = total(&page);
    assert!(
        before_switch
            .as_str()
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .parse::<u64>()
            .unwrap()
            >= 4
    );
    assert!(page["spec"].to_string().contains(&session));
    assert!(!page["spec"].to_string().contains("Older item"));
    assert!(!page["spec"].to_string().contains(&departed));
    assert_eq!(page["refresh_interval_sec"], 60);
    assert!(page["spec"].to_string().contains("10-Second Briefing"));
    assert_eq!(host.ask("DELETE", path, None).0, 409);
    assert_eq!(host.ask("PUT", path, Some(&prior)).0, 409);
    let switch = &page["spec"]["blocks"][0]["items"][1]["action"];
    assert_eq!(switch["id"], "window");
    host.post(
        &format!("{path}/action"),
        json!({"action":"window","payload":switch["payload"]}),
    );
    let page = host.get(path);
    assert_eq!(before_switch, total(&page));
    let long = totals(&page);
    assert_eq!(long[1]["value"], "9,800 tokens", "{long}");
    assert!(
        long[1]["delta"]
            .as_str()
            .unwrap()
            .contains("without a count")
    );
    assert!(
        page["spec"]["header"]["subtitle"]
            .as_str()
            .unwrap()
            .contains("72 hours")
    );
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
    std::fs::write(place.root.join("missing-count"), "").unwrap();
    let hold = place.root.join("hold");
    std::fs::write(&hold, "").unwrap();
    for n in 0..10 {
        let text = "History ".repeat(4000);
        host.send(&session, &text, &format!("long-{n}"));
        wait_for("long fixture", || host.state(&session) == "done");
    }
    host.post("/pulse-lab/pulse/refresh", json!({}));
    wait_for("started one refresh", || {
        place.root.join("reading").exists()
    });
    assert!(host.get(path)["spec"].to_string().contains("Refreshing"));
    assert_eq!(host.post(&route, action.clone())["ok"], true);
    std::fs::remove_file(&hold).unwrap();
    wait_for("the same refresh publishes", || {
        host.get(path)["spec"].to_string().contains("shortened")
    });
    assert_eq!(runs().lines().count(), before.lines().count() + 1);
    let gap = totals(&host.get(path));
    assert_eq!(gap[0]["value"], before_switch);
    assert!(
        host.get(path)["spec"]
            .to_string()
            .contains("Pulse reviews have no token count")
    );
    assert!(!gap[1]["delta"].as_str().unwrap().contains('×'));
    assert!(
        !host.get(path)["spec"]
            .to_string()
            .contains("Studio B at four")
    );
    assert_eq!(host.ask("POST", &route, Some(&action)).0, 409);
    let row = host.get("/functions/pod.pulse");
    let (code, _) = host.ask(
        "PATCH",
        &format!("{root}/settings"),
        Some(&json!({"revision":row["revision"],"options":{"excluded_chats":[studio_id]}})),
    );
    assert_eq!(code, 200);
    assert!(!host.get(path).to_string().contains("Prior"));
    assert!(!host.get(path).to_string().contains("Older item"));
    let (code, _) = host.ask(
        "PATCH",
        "/pulse-lab",
        Some(&json!({"tier":"pulse","enabled":false})),
    );
    assert_eq!(code, 200);
    assert!(host.get(path)["spec"].to_string().contains("paused"));
    assert_ne!(host.get(path)["title"], "Prior");
    let (status, _) = host.ask_as(
        &clarp_host::tool_token(OWNER),
        "PATCH",
        "/pulse-lab",
        Some(&json!({"tier":"pulse","enabled":true})),
    );
    assert_eq!(status, 403);
    assert_eq!(host.get("/functions/pod.pulse")["enabled"], false);
    let row = host.get("/functions/pod.pulse");
    let (code, removed) = host.ask(
        "DELETE",
        &format!("{root}?revision={}&keep_data=false", row["revision"]),
        None,
    );
    assert_eq!(code, 200);
    assert!(timer.exists());
    assert_eq!(removed["timer_restored"], true);
    assert_eq!(host.get(path)["title"], "Prior");
}

#[test]
fn a_damaged_store_does_not_break_independent_dashboards_or_expose_the_shadowed_one() {
    let place = Place::new("dashboard-shadow");
    let host = place.start_with_token(OWNER);
    for id in ["studio", "weekly"] {
        assert_eq!(host.ask("PUT",&format!("/dashboards/{id}"),Some(&json!({"kind":"native","title":id,"spec":{"blocks":[{"type":"hero","title":"Stale page"}]}}))).0,200);
    }
    drop(host);
    let data = place.root.join("data");
    let markers = data.join("dashboard-owners");
    std::fs::create_dir_all(&markers).unwrap();
    std::fs::write(markers.join("studio"), "").unwrap();
    std::fs::write(data.join("plugins.db"), "unreadable").unwrap();
    let abandoned = data.join("dashboard-work").join("work-1234");
    std::fs::create_dir_all(&abandoned).unwrap();
    std::fs::write(abandoned.join("input.json"), "fixture").unwrap();
    let host = place.start_with_token(OWNER);
    wait_for("interrupted render removed", || !abandoned.exists());
    assert_eq!(host.get("/dashboards/weekly")["title"], "weekly");
    assert!(
        !host
            .get("/dashboards/studio")
            .to_string()
            .contains("Stale page")
    );
    assert!(
        host.get("/dashboards")["dashboards"]
            .to_string()
            .contains("weekly")
    );
}

#[test]
fn gemini_subscription_refresh_without_new_messages_and_failed_timer_restoration() {
    let place = Place::new("owner-gemini");
    let fake=super::super::agy_acp::FAKE.replace(
        r#"text(sid, "agent_message_chunk", "Hel")"#,
        r#"text(sid, "agent_message_chunk", json.dumps({"notebook":"[]","schedule":[],"cancel":[]}))"#)
        .replace(r#"text(sid, "agent_message_chunk", "lo")"#,"pass");
    let agy = place.root.join("agy");
    program(&agy, &fake);
    let units = place.root.join(".config/systemd/user");
    std::fs::create_dir_all(&units).unwrap();
    std::fs::write(units.join("pulse-briefing-refresh.timer"), "fixture").unwrap();
    std::fs::write(place.root.join("active"), "yes").unwrap();
    program(
        &place.root.join("systemctl"),
        r#"#!/bin/sh
case "$2" in
is-active) test -e "$HOME/active";;
disable) rm "$HOME/active";;
enable) exit 0;;
*) exit 3;;
esac
"#,
    );
    let path_env = format!("{}:/usr/bin:/bin", place.root.display());
    let host = place.start_in(
        OWNER,
        &[],
        &[
            ("PATH", &path_env),
            ("HOME", place.root.to_str().unwrap()),
            ("CLARP_AGY_PROGRAM", agy.to_str().unwrap()),
        ],
    );
    let folder = place.root.join("data/own-plugins/brief");
    std::fs::create_dir_all(&folder).unwrap();
    for (name, text) in [
        (
            "pod-plugin.toml",
            include_str!("../../../../../plugins/pulse/pod-plugin.toml"),
        ),
        (
            "brief.md",
            include_str!("../../../../../plugins/pulse/brief.md"),
        ),
        (
            "page.sh",
            include_str!("../../../../../plugins/pulse/page.sh"),
        ),
    ] {
        std::fs::write(folder.join(name), text).unwrap();
    }
    let preview = host.post("/plugins/preview", json!({"own_folder":"brief"}));
    let installed = host.post(
        "/plugins/install",
        json!({"digest":preview["digest"],"revision":preview["revision"],"own_dashboard":true}),
    );
    let root = "/plugins/pod.pulse";
    let (code,edit)=host.ask("PATCH",&format!("{root}/settings"),Some(&json!({"backend":"agy-acp","model":"gemini-4-neon-medium","revision":installed["revision"]})));
    assert_eq!(code, 200, "{edit}");
    host.post(
        &format!("{root}/enable"),
        json!({"revision":edit["revision"]}),
    );
    let ready = || {
        host.get("/pulse-lab")["tiers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["backend"] == "agy-acp" && t["model"] == "gemini-4-neon-medium")
    };
    wait_for("Gemini publication", ready);
    let calls = || super::super::agy_acp::asked(&place, "session/prompt").len();
    let rendered = host.get("/dashboards/pulse-briefing")["spec"].to_string();
    assert!(rendered.contains("Bitter Lesson Telemetry"));
    assert!(!rendered.contains("Filtered Routine Noise"));
    assert_eq!(calls(), 1);
    assert!(
        host.get("/dashboards/pulse-briefing")["spec"]
            .to_string()
            .contains("All caught up")
    );
    assert_eq!(calls(), 1);
    host.post("/pulse-lab/pulse/refresh", json!({}));
    wait_for("manual refresh", || {
        calls() == 2
            && host.get("/functions/pod.pulse")["janitors"][0]["run_log"]
                .as_array()
                .unwrap()
                .len()
                >= 2
    });
    host.post("/lockdown/start", json!({"duration_seconds":1800}));
    assert!(
        !host.get("/dashboards/pulse-briefing")["spec"]
            .to_string()
            .contains("All caught up")
    );
    drop(host);
    let clock = place.root.join("clock-offset");
    std::fs::write(&clock, "3600000").unwrap();
    let host = place.start_in(
        OWNER,
        &[],
        &[
            ("PATH", &path_env),
            ("HOME", place.root.to_str().unwrap()),
            ("CLARP_AGY_PROGRAM", agy.to_str().unwrap()),
            ("CLARP_TEST_CLOCK_OFFSET_FILE", clock.to_str().unwrap()),
        ],
    );
    let row = host.get("/functions/pod.pulse");
    let (code, result) = host.ask(
        "DELETE",
        &format!("{root}?revision={}&keep_data=false", row["revision"]),
        None,
    );
    assert_eq!(code, 200, "{result}");
    assert_eq!(result["timer_restored"], false);
    assert!(result["warning"].as_str().unwrap().contains("timer"));
}

#[test]
fn background_access_inherits_parent_privacy_and_keeps_finished_helpers() {
    let place = Place::new("pulse-scope");
    let model = place.root.join("codex");
    program(
        &model,
        r#"#!/usr/bin/env python3
import json,pathlib,sys,time
root=pathlib.Path(__file__).parent
data=json.load(sys.stdin)
(root/"input").write_text(json.dumps(data))
if (root/"hold").exists():
    (root/"reading").touch()
    while (root/"hold").exists(): time.sleep(.02)
plan={"notebook":"[]","schedule":[],"cancel":[]}
print(json.dumps({"type":"item.completed","item":{"id":"x","type":"agent_message","text":json.dumps(plan)}}))
print(json.dumps({"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}))
"#,
    );
    let start = || {
        place.start_in(
            OWNER,
            &[],
            &[
                ("CLARP_CODEX_PROGRAM", model.to_str().unwrap()),
                ("HOME", place.root.to_str().unwrap()),
            ],
        )
    };
    let host = start();
    let parent = host.post("/agents", json!({"name":"Manager","backend":"scripted"}));
    let session = parent["session"].as_str().unwrap();
    let helper = host.post(
        "/agents",
        json!({"name":"Studio","parent":session,"role":"helper","backend":"scripted"}),
    );
    let child = helper["session"].as_str().unwrap();
    let say = |id: &str| {
        host.send(child, id, id);
        wait_for("helper finished", || {
            host.state(child) == "done" && json!(host.turns(child)).to_string().contains(id)
        });
    };
    say("before-grant");
    let folder = place.root.join("data/own-plugins/studio");
    std::fs::create_dir_all(&folder).unwrap();
    let manifest = include_str!("../../../../../plugins/pulse/pod-plugin.toml");
    let preview = || host.post("/plugins/preview", json!({"own_folder":"studio"}));
    for (name, text) in [
        (
            "page.sh",
            include_str!("../../../../../plugins/pulse/page.sh"),
        ),
        (
            "brief.md",
            include_str!("../../../../../plugins/pulse/brief.md"),
        ),
    ] {
        std::fs::write(folder.join(name), text).unwrap();
    }
    let path = folder.join("pod-plugin.toml");
    std::fs::write(&path, manifest.replace(", \"background_work\"", "")).unwrap();
    let first = preview();
    let made = host.post(
        "/plugins/install",
        json!({"digest":first["digest"],"revision":0,"own_dashboard":true}),
    );
    let root = "/plugins/pod.pulse";
    let edit = |patch: Value| {
        let (code, row) = host.ask("PATCH", &format!("{root}/settings"), Some(&patch));
        assert_eq!(code, 200, "{row}");
        row
    };
    let settings = edit(json!({"backend":"codex","revision":made["revision"]}));
    host.post(
        &format!("{root}/enable"),
        json!({"revision":settings["revision"]}),
    );
    let page = || host.get("/dashboards/pulse-briefing")["spec"].to_string();
    let current = || host.get("/functions/pod.pulse");
    let input = || std::fs::read_to_string(place.root.join("input")).unwrap();
    wait_for("first review", || {
        current()["janitors"][0]["run_log"][0]["outcome"] == "reviewed"
    });
    assert!(page().contains("All caught up"));
    assert!(!input().contains("before-grant"));
    std::fs::write(&path, manifest).unwrap();
    let next = preview();
    assert!(next["new_access"].to_string().contains("helpers"));
    host.post(
        &format!("{root}/update"),
        json!({"digest":next["digest"],"revision":next["revision"],"own_dashboard":true}),
    );
    wait_for("helper permitted", || {
        input().contains("before-grant")
            && current()["revision"].as_u64().unwrap() > next["revision"].as_u64().unwrap() + 1
    });
    let exclude = |ids: Value| {
        edit(json!({"revision":current()["revision"],"options":{"excluded_chats":ids}}));
    };
    exclude(json!([parent["agent"]["agent_id"]]));
    say("excluded-work");
    exclude(json!([]));
    let refresh = || {
        let rev = current()["revision"].as_u64().unwrap();
        host.post(&format!("{root}/rebuild"), json!({"revision":rev}));
        wait_for("rebuild done", || {
            current()["revision"].as_u64().unwrap() > rev + 1
        });
    };
    refresh();
    assert!(!input().contains("excluded-work"));
    host.post(
        "/agent-provider",
        json!({"session":session,"cloud_speech":false}),
    );
    say("private-work");
    host.post(
        "/agent-provider",
        json!({"session":session,"cloud_speech":true}),
    );
    say("published-work");
    let hold = place.root.join("hold");
    std::fs::write(&hold, "").unwrap();
    let rev = current()["revision"].as_u64().unwrap();
    let route = format!("{root}/rebuild");
    assert_eq!(
        host.ask_as(
            &clarp_host::tool_token(OWNER),
            "POST",
            &route,
            Some(&json!({"revision":rev}))
        )
        .0,
        403
    );
    host.post(&route, json!({"revision":rev}));
    wait_for("read the helper", || place.root.join("reading").exists());
    assert!(!input().contains("private-work"));
    assert!(input().contains("published-work"));
    host.post("/agent-archive", json!({"session":child,"archived":true}));
    assert!(page().contains("All caught up"));
    std::fs::remove_file(hold).unwrap();
    wait_for("archive during review", || {
        current()["revision"].as_u64().unwrap() > rev + 1
    });
    assert_eq!(
        current()["janitors"][0]["run_log"][0]["outcome"],
        "reviewed"
    );
    assert!(page().contains("All caught up"));
    refresh();
    assert!(input().contains("published-work"));
    assert!(!input().contains("private-work"));

    // After a cold restart an archived agent may have no in-memory row.
    drop(host);
    std::fs::remove_file(place.root.join("input")).unwrap();
    let host = start();
    let rev = host.get("/functions/pod.pulse")["revision"]
        .as_u64()
        .unwrap();
    host.post(&route, json!({"revision":rev}));
    wait_for("cold archive read", || {
        host.get("/functions/pod.pulse")["revision"]
            .as_u64()
            .unwrap()
            > rev + 1
    });
    assert!(input().contains("published-work"));
    assert!(!input().contains("private-work"));
}
