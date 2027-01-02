use super::*;

#[test]
fn daily_briefing_resumes_a_failed_part_and_keeps_hidden_items_across_rebuilds() {
    let place = Place::new("pulse-resume");
    let model = place.root.join("codex");
    program(
        &model,
        r#"#!/usr/bin/env python3
import json,pathlib,sys
root=pathlib.Path(__file__).parent
data=json.load(sys.stdin)
rows=data['messages']
old=next((m['reference'] for m in rows if m['text']=='Oldest rehearsal'),None)
if old:
    with (root/'starts').open('a') as f: f.write('start\n')
    (root/'old').write_text(old)
if (root/'omit').exists():
    items=[]
else:
    if not old and (root/'fail').exists():
        (root/'fail').unlink()
        sys.exit(1)
    if (root/'old').exists():
        items=[dict(title="Rehearsal",detail="Studio",group="moving",reference=(root/'old').read_text())]
    else:
        items=[]
    if any(m['text']=='Last event' for m in rows):
        (root/'last').touch()
    if data.get('dashboard_state',{}).get('hidden'):
        (root/'hidden').touch()
plan={"notebook":json.dumps(items),"schedule":[],"cancel":[]}
print(json.dumps({"type":"item.completed","item":{"id":"x","type":"agent_message","text":json.dumps(plan)}}))
print(json.dumps({"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}))
"#,
    );
    let clock = place.root.join("clock-offset");
    std::fs::write(&clock, "0").unwrap();
    let start = || {
        place.start_in(
            OWNER,
            &[],
            &[
                ("CLARP_CODEX_PROGRAM", model.to_str().unwrap()),
                ("HOME", place.root.to_str().unwrap()),
                ("CLARP_TEST_CLOCK_OFFSET_FILE", clock.to_str().unwrap()),
            ],
        )
    };
    let host = start();
    let folder = place.root.join("data/own-plugins/studio");
    std::fs::create_dir_all(&folder).unwrap();
    for (name, text) in [
        (
            "page.sh",
            include_str!("../../../../../plugins/pulse/page.sh"),
        ),
        (
            "brief.md",
            include_str!("../../../../../plugins/pulse/brief.md"),
        ),
        (
            "pod-plugin.toml",
            include_str!("../../../../../plugins/pulse/pod-plugin.toml"),
        ),
    ] {
        std::fs::write(folder.join(name), text).unwrap();
    }
    let path = "/dashboards/pulse-briefing";
    let prior = json!({"kind":"native","title":"Prior","spec":{"blocks":[{"type":"hero","title":"Previous page"}]}});
    assert_eq!(host.ask("PUT", path, Some(&prior)).0, 200);
    let session = host.new_agent("Studio");
    host.send(&session, "Oldest rehearsal", "first");
    wait_for("first entry", || host.state(&session) == "done");
    // Four bytes per character. A single initial review cannot contain this history.
    for n in 0..120 {
        host.send(&session, &"\u{1d11e}".repeat(360), &format!("music-{n}"));
        wait_for("additional entry", || host.state(&session) == "done");
    }
    host.send(&session, "Last event", "last");
    wait_for("last entry", || host.state(&session) == "done");
    std::fs::write(place.root.join("fail"), "").unwrap();
    let p = host.post("/plugins/preview", json!({"own_folder":"studio"}));
    let made = host.post(
        "/plugins/install",
        json!({"digest":p["digest"],"revision":0,"own_dashboard":true}),
    );
    let (code, changed) = host.ask(
        "PATCH",
        "/plugins/pod.pulse/settings",
        Some(&json!({"backend":"codex","revision":made["revision"]})),
    );
    assert_eq!(code, 200);
    host.post(
        "/plugins/pod.pulse/enable",
        json!({"revision":changed["revision"]}),
    );
    let status = |h: &Host| h.get("/functions/pod.pulse");
    wait_for("failed part", || {
        status(&host)["janitors"][0]["run_log"][0]["outcome"]
            .as_str()
            .is_some_and(|v| v.contains("could not finish"))
    });
    assert_eq!(host.get(path)["title"], "Prior");
    let starts = || {
        std::fs::read_to_string(place.root.join("starts"))
            .unwrap()
            .lines()
            .count()
    };
    assert_eq!(starts(), 1);
    drop(host);
    std::fs::write(&clock, "1000000").unwrap();
    let host = start();
    wait_for("resume", || {
        host.get(path)["spec"].to_string().contains("Rehearsal")
    });
    assert!(place.root.join("last").exists());
    assert_eq!(starts(), 1);
    let hide = host.get(path)["spec"]["sections"][0]["blocks"][1]["items"][1]["action"].clone();
    host.post(
        &format!("{path}/action"),
        json!({"action":"hide","payload":hide["payload"]}),
    );
    std::fs::write(place.root.join("omit"), "").unwrap();
    let revision = status(&host)["revision"].as_u64().unwrap();
    host.post("/pulse-lab/pulse/refresh", json!({}));
    wait_for("one review without the hidden item", || {
        status(&host)["revision"].as_u64().unwrap() > revision + 1
    });
    std::fs::remove_file(place.root.join("omit")).unwrap();
    drop(host);
    std::fs::write(&clock, "90000000").unwrap();
    let host = start();
    wait_for("next daily build", || {
        starts() == 2
            && status(&host)["janitors"][0]["run_log"][0]["outcome"] == "reviewed"
            && place.root.join("hidden").exists()
    });
    host.post(
        &format!("{path}/action"),
        json!({"action":"window","payload":{"hours":"72"}}),
    );
    assert!(!host.get(path)["spec"].to_string().contains("Rehearsal"));
}

#[test]
fn pulse_publishes_while_chats_move_and_marks_an_unreviewed_interval_until_rebuilt() {
    let place = Place::new("pulse-moving");
    let model = place.root.join("codex");
    program(
        &model,
        r#"#!/usr/bin/env python3
import json,pathlib,sys,time
root=pathlib.Path(__file__).parent
data=json.load(sys.stdin)
with (root/'calls').open('a') as log:
    log.write(json.dumps([m["text"] for m in data["messages"]])+"\n")
if (root/'hold').exists():
    (root/'reading').touch()
    while (root/'hold').exists(): time.sleep(.02)
plan={} if (root/'invalid').exists() else {"notebook":"[]","schedule":[],"cancel":[]}
print(json.dumps({"type":"item.completed","item":{"id":"x","type":"agent_message","text":json.dumps(plan)}}))
print(json.dumps({"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}))
"#,
    );
    let host = place.start_in(
        OWNER,
        &[],
        &[
            ("CLARP_CODEX_PROGRAM", model.to_str().unwrap()),
            ("HOME", place.root.to_str().unwrap()),
        ],
    );
    let folder = place.root.join("data/own-plugins/studio");
    std::fs::create_dir_all(&folder).unwrap();
    for (name, text) in [
        (
            "page.sh",
            include_str!("../../../../../plugins/pulse/page.sh"),
        ),
        (
            "brief.md",
            include_str!("../../../../../plugins/pulse/brief.md"),
        ),
        (
            "pod-plugin.toml",
            include_str!("../../../../../plugins/pulse/pod-plugin.toml"),
        ),
    ] {
        std::fs::write(folder.join(name), text).unwrap();
    }
    let session = host.new_agent("Studio");
    let say = |text: &str| {
        host.send(&session, text, text);
        wait_for("event recorded", || {
            host.state(&session) == "done" && json!(host.turns(&session)).to_string().contains(text)
        });
    };
    say("first-item");
    let hold = place.root.join("hold");
    std::fs::write(&hold, "").unwrap();
    let p = host.post("/plugins/preview", json!({"own_folder":"studio"}));
    let made = host.post(
        "/plugins/install",
        json!({"digest":p["digest"],"revision":0,"own_dashboard":true}),
    );
    let (code, changed) = host.ask(
        "PATCH",
        "/plugins/pod.pulse/settings",
        Some(&json!({"backend":"codex","revision":made["revision"]})),
    );
    assert_eq!(code, 200);
    host.post(
        "/plugins/pod.pulse/enable",
        json!({"revision":changed["revision"]}),
    );
    let status = || host.get("/functions/pod.pulse");
    let calls = || std::fs::read_to_string(place.root.join("calls")).unwrap();
    let page = || host.get("/dashboards/pulse-briefing")["spec"].to_string();
    wait_for("first call", || place.root.join("reading").exists());
    say("during-review");
    std::fs::remove_file(hold).unwrap();
    wait_for("published even though the journal moved", || {
        status()["janitors"][0]["run_log"][0]["outcome"] == "reviewed"
    });
    assert_eq!(calls().lines().count(), 1);
    let refresh = || {
        let rev = status()["revision"].as_u64().unwrap();
        host.post("/pulse-lab/pulse/refresh", json!({}));
        wait_for("review ended", || {
            status()["revision"].as_u64().unwrap() > rev + 1
        });
    };
    refresh();
    assert!(calls().lines().last().unwrap().contains("during-review"));
    say("unreadable-batch");
    let invalid = place.root.join("invalid");
    std::fs::write(&invalid, "").unwrap();
    refresh();
    refresh();
    assert!(
        status()["janitors"][0]["run_log"][0]["outcome"]
            .as_str()
            .unwrap()
            .contains("twice")
    );
    std::fs::remove_file(invalid).unwrap();
    say("next-batch");
    refresh();
    let observed = calls();
    let last = observed.lines().last().unwrap();
    assert!(last.contains("next-batch"));
    assert!(!last.contains("unreadable-batch"));
    assert!(page().contains("were not reviewed"));
    host.post(
        "/plugins/pod.pulse/rebuild",
        json!({"revision":status()["revision"]}),
    );
    wait_for("rebuild replaces gap", || {
        !page().contains("were not reviewed")
    });
    assert!(calls().lines().last().unwrap().contains("unreadable-batch"));
}

#[test]
fn changing_the_reader_after_privacy_rebuilds_the_briefing() {
    private_source_then_save("model");
}

#[test]
fn resuming_after_privacy_rebuilds_the_briefing() {
    private_source_then_save("resume");
}

#[test]
fn updating_after_privacy_rebuilds_the_briefing() {
    private_source_then_save("update");
}

#[test]
fn importing_into_a_paused_briefing_rechecks_sources_before_replacing_the_notebook() {
    private_source_then_save("import");
}

fn private_source_then_save(change: &str) {
    use super::super::bound_privacy::{agent_id, first_turn_token};
    let place = Place::new(&format!("briefing-save-{change}"));
    let model = place.root.join("codex");
    program(
        &model,
        r#"#!/usr/bin/env python3
import json,pathlib,sys,time
root=pathlib.Path(__file__).parent
data=json.load(sys.stdin)
while (root/'hold').exists(): time.sleep(.02)
items=[dict(title=m['text'],detail='Studio',group='moving',reference=m['reference'])
       for m in data['messages'] if m['text'] in ('Private rehearsal','Public concert')]
plan=dict(notebook=json.dumps(items),schedule=[],cancel=[])
print(json.dumps(dict(type='item.completed',item=dict(id='x',type='agent_message',text=json.dumps(plan)))))
print(json.dumps(dict(type='turn.completed',usage=dict(input_tokens=1,output_tokens=1))))
"#,
    );
    let host = place.start_in(
        OWNER,
        &[],
        &[
            ("CLARP_CODEX_PROGRAM", model.to_str().unwrap()),
            ("HOME", place.root.to_str().unwrap()),
        ],
    );
    let dir = place.root.join("data/own-plugins/studio");
    std::fs::create_dir_all(&dir).unwrap();
    let manifest = include_str!("../../../../../plugins/pulse/pod-plugin.toml");
    for (name, text) in [
        (
            "page.sh",
            include_str!("../../../../../plugins/pulse/page.sh"),
        ),
        (
            "brief.md",
            include_str!("../../../../../plugins/pulse/brief.md"),
        ),
        ("pod-plugin.toml", manifest),
    ] {
        std::fs::write(dir.join(name), text).unwrap();
    }
    let private = host.new_agent("Rehearsal");
    let open = host.new_agent("Concert");
    for (session, text) in [(&private, "Private rehearsal"), (&open, "Public concert")] {
        host.send(session, text, text);
        wait_for("chat visible", || {
            host.state(session) == "done" && json!(host.turns(session)).to_string().contains(text)
        });
    }
    let token = first_turn_token(&place, &agent_id(&host, &open));
    let path = "/dashboards/pulse-briefing";
    let page = || host.get(path)["spec"].to_string();
    let other = || {
        let response = fetch(
            &host,
            &clarp_host::tool_token(OWNER),
            "GET",
            path,
            &[("x-clarp-turn", &token)],
            b"",
        );
        assert_eq!(response.status, 200);
        String::from_utf8(response.body).unwrap()
    };
    let preview = || host.post("/plugins/preview", json!({"own_folder":"studio"}));
    let p = preview();
    let made = host.post(
        "/plugins/install",
        json!({"digest":p["digest"],"revision":0,"own_dashboard":true}),
    );
    let key = made["janitors"][0]["contact_session"].as_str().unwrap();
    let catalog = host.get("/janitors");
    let template = catalog["templates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == "plugin-dashboard")
        .unwrap();
    assert!(
        template["supported_providers"]
            .as_array()
            .unwrap()
            .contains(&json!("agy-acp"))
    );
    let (code, edited) = host.ask(
        "PATCH",
        "/plugins/pod.pulse/settings",
        Some(&json!({"backend":"codex","revision":made["revision"]})),
    );
    assert_eq!(code, 200, "{edited}");
    host.post(
        "/plugins/pod.pulse/enable",
        json!({"revision":edited["revision"]}),
    );
    wait_for("both items published", || {
        let (status, made) = host.ask("GET", path, None);
        let said = made["spec"].to_string();
        status == 200 && said.contains("Private rehearsal") && said.contains("Public concert")
    });
    assert!(other().contains("Private rehearsal"));
    if change == "import" {
        // Stop while the page is still valid. Privacy changes while paused.
        let enabled = host.get("/functions/pod.pulse");
        host.post(
            "/plugins/pod.pulse/disable",
            json!({"revision":enabled["revision"]}),
        );
    }
    let hold = place.root.join("hold");
    std::fs::write(&hold, "").unwrap();
    host.post(
        "/agent-provider",
        json!({"session":private,"cloud_speech":false}),
    );
    let rev = || host.get("/functions/pod.pulse")["revision"].clone();
    match change {
        "import" => {
            host.post(
                "/plugins/pod.pulse/import",
                json!({
                    "revision":rev(),"paused":true,"allowed_only":true,"notebook":"[]",
                    "state":{"since_ms":1,"cursors":{},"timers":{}}
                }),
            );
            host.post("/plugins/pod.pulse/enable", json!({"revision":rev()}));
        }
        "model" => {
            host.post(&format!("/janitors/{key}/configure"),json!({"expected_revision":rev(),"template_id":"plugin-dashboard","model":"fixture-reader"}));
            assert!(!page().contains("Private rehearsal"));
            host.post("/pulse-lab/pulse/refresh", json!({}));
        }
        "resume" => {
            host.post("/plugins/pod.pulse/disable", json!({"revision":rev()}));
            host.post("/plugins/pod.pulse/enable", json!({"revision":rev()}));
        }
        _ => {
            std::fs::write(
                dir.join("pod-plugin.toml"),
                manifest.replace("1.0.0", "1.1.0"),
            )
            .unwrap();
            let next = preview();
            host.post(
                "/plugins/pod.pulse/update",
                json!({"revision":next["revision"],"digest":next["digest"],"own_dashboard":true}),
            );
        }
    }
    assert!(!page().contains("Private rehearsal"));
    assert!(!other().contains("Private rehearsal"));
    std::fs::remove_file(hold).unwrap();
    wait_for("the earlier public item comes back", || {
        page().contains("Public concert")
    });
    assert!(!page().contains("Private rehearsal"));
    assert!(!other().contains("Private rehearsal"));
}
