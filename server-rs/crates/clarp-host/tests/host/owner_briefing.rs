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
