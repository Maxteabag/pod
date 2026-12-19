use super::bound_privacy::{bound_agent, own_home};
use super::*;

#[test]
fn router_uses_older_indexed_messages_and_recall_without_exposing_bound_history() {
    let place = Place::new("router-history");
    let codex = place.root.join("codex");
    let recall = place.root.join("recall");
    let clock = place.root.join("clock-offset");
    let asked = place.root.join("asked");
    let recall_rows = place.root.join("recall-rows");
    std::fs::write(&clock, "0").unwrap();
    program(&codex, super::bound_privacy::CODEX);
    let model = place.root.join("claude-router");
    program(
        &model,
        &format!(
            r#"#!/usr/bin/env python3
import json, sys
question = sys.stdin.read()
guide, packet = question.split("INPUT:\n", 1)
packet = json.loads(packet)
with open({asked:?}, "a") as f:
    print(json.dumps({{"packet": packet, "guide": guide}}), file=f)
if "iHerb" in packet["utterance"]:
    matches = packet.get("history_matches", [])
    target = matches[0]["session"] if matches else None
else:
    matches = packet.get("recall_matches", [])
    target = next((hit["matched_session"] for hit in matches if "matched_session" in hit), None)
if target:
    print(json.dumps({{"kind":"agent_message","confidence":0.99,"addressing":True,
                       "target_session":target,"reason":"Matching transcript"}}))
else:
    print(json.dumps({{"kind":"clarify","reason":"No owner","spoken_text":"Who should take this?"}}))
"#,
            asked = asked.to_str().unwrap()
        ),
    );
    program(
        &recall,
        &format!(
            r#"#!/usr/bin/env python3
import sys, time
from pathlib import Path
assert sys.argv[1] == "search" and sys.argv[3] == "--json", sys.argv
query = sys.argv[2]
if "budget probe" in query:
    clock = Path({clock:?})
    staged = clock.with_suffix(".next")
    staged.write_text(str(int(clock.read_text()) + 185_000))
    staged.replace(clock)
if "stall" in query:
    time.sleep(20)
if "broken" in query:
    sys.exit(2)
if "malformed" in query:
    print("[not-json]")
elif "sourdough" in query:
    print("[recall] warming")
    print(open({rows:?}).read())
else:
    print("[]")
"#,
            rows = recall_rows.to_str().unwrap(),
            clock = clock.to_str().unwrap()
        ),
    );
    let host = place.start_in(
        "router-history-owner",
        &[],
        &[
            ("CLARP_TEST_CLOCK_OFFSET_FILE", clock.to_str().unwrap()),
            ("CLARP_CODEX_PROGRAM", codex.to_str().unwrap()),
            ("CLARP_CLAUDE_PROGRAM", model.to_str().unwrap()),
            ("CLARP_DELEGATOR_RECALL", "1"),
            ("CLARP_RECALL_BIN", recall.to_str().unwrap()),
            ("CLARP_DELEGATOR_RECALL_TIMEOUT_MS", "750"),
        ],
    );
    let ada = host.new_agent("Ada");
    let ben = host.new_agent("Ben");
    let private_home = own_home(&place, "bound-private-home");
    let private = bound_agent(&host, "Private", &private_home);
    host.send(&private, "creatine yerba iHerb SecretBoundLocal", "private");
    wait_for("bound answer", || host.state(&private) == "done");
    host.send(&ada, "iHerb research, creatine and yerba", "old");
    wait_for("old answer", || host.state(&ada) == "done");
    for number in 0..6 {
        let note = format!("follow-up note {number}");
        host.send(&ada, &note, &format!("new-{number}"));
        wait_for("follow-up answer", || {
            host.conversation(&ada).contains(&said("assistant", &note))
        });
    }
    wait_for("both matching transcripts indexed", || {
        host.get("/search?q=creatine")["hits"]
            .as_array()
            .is_some_and(|hits| {
                hits.iter().any(|hit| hit["session"] == ada)
                    && hits.iter().any(|hit| hit["session"] == private)
            })
    });
    let snapshot = host.get("/agents/snapshot");
    let row = |session: &str| {
        snapshot["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|agent| agent["session"] == session)
            .unwrap()
    };
    let ada_id = row(&ada)["conversation_id"].as_str().unwrap();
    assert!(!ada_id.is_empty());
    let private_id = row(&private)["backend_session_id"].as_str().unwrap();
    assert!(!private_id.is_empty());
    let hit = |path: &str, text: &str| {
        json!({
            "source":"codex", "path":path, "host":"fixture-laptop", "text":text,
            "ts":"2026-10-01T00:00:00Z", "project":"recipes", "score":0.8
        })
    };
    let path = format!("/sessions/rollout-2026-10-01-{ada_id}.jsonl");
    std::fs::write(
        &recall_rows,
        json!([
            hit(&format!("/session/{private_id}.jsonl"), "SecretBoundRecall"),
            hit(
                &format!("{}/sessions/old.jsonl", private_home.display()),
                "SecretBoundHome"
            ),
            hit(
                &path,
                &format!("Cross-machine sourdough recipe {}", "ø".repeat(360))
            ),
            hit(&path, "duplicate"),
            hit("/sessions/older.jsonl", "Prior starter experiment"),
        ])
        .to_string(),
    )
    .unwrap();

    std::fs::write(&clock, "2400000").unwrap();
    host.send(&ben, "the current focus", "focus");
    wait_for("Ben's answer", || host.state(&ben) == "done");
    host.post("/select", json!({ "session":ben }));
    let settings = |ms| {
        host.ask(
            "POST",
            "/orchestrator/settings",
            Some(&json!({
                "enabled":true, "provider":"claude", "timeout_ms":ms
            })),
        )
    };
    assert_eq!(settings(90_000).1["settings"]["timeout_ms"], 90_000);
    assert_eq!(settings(180_000).1["settings"]["timeout_ms"], 180_000);
    assert_eq!(settings(180_001).0, 400);

    let route = |words: &str| {
        let (status, reply) = host.ask(
            "POST",
            "/orchestrator/route-delegation",
            Some(&json!({
                "session":ben, "text":words, "hands_free":true
            })),
        );
        assert_eq!(status, 200, "{reply}");
        reply
    };
    let questions = || -> Vec<Value> {
        std::fs::read_to_string(&asked)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    };
    let local = route("iHerb creatine yerba supplements delivery");
    assert_eq!(local["orchestrator"]["action"], "route", "{local}");
    assert_eq!(local["session"], ada);

    // Move the focus away and let Ada become idle again. Recall alone must promote her.
    std::fs::write(&clock, "4800000").unwrap();
    host.send(&ben, "ready for another request", "focus-again");
    wait_for("Ben's next answer", || host.state(&ben) == "done");
    host.post("/select", json!({ "session":ben }));
    let recall = route("sourdough planning");
    assert_eq!(recall["orchestrator"]["action"], "route", "{recall}");
    assert_eq!(recall["session"], ada);
    let seen = questions();
    let (local, remote): (Vec<_>, Vec<_>) = seen.iter().partition(|entry| {
        entry["packet"]["utterance"]
            .as_str()
            .unwrap()
            .contains("iHerb")
    });
    assert_eq!((local.len(), remote.len()), (2, 2), "{seen:?}");
    for entry in &local {
        let packet = &entry["packet"];
        let agent = packet["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["session"] == ada)
            .unwrap();
        assert_eq!(
            agent["recent_user_messages"].as_array().unwrap().len(),
            5,
            "{entry}"
        );
        assert!(!agent["recent_user_messages"].to_string().contains("iHerb"));
        let hits = packet["history_matches"].as_array().unwrap();
        assert!(!hits.is_empty() && hits.len() <= 2, "{entry}");
        assert!(hits.iter().all(|hit| hit["session"] == ada));
        assert!(hits[0]["snippet"].as_str().unwrap().contains("iHerb"));
        assert!(packet.get("recall_matches").is_none());
    }
    for entry in &remote {
        let hits = entry["packet"]["recall_matches"].as_array().unwrap();
        assert_eq!(hits.len(), 2, "{entry}");
        assert_eq!(hits[0]["matched_session"], ada);
        assert_eq!(hits[0]["host"], "fixture-laptop");
        assert!(hits[0]["snippet"].as_str().unwrap().chars().count() <= 320);
        assert!(hits[1].get("matched_session").is_none());
        let guide = entry["guide"].as_str().unwrap();
        assert!(guide.contains("history_matches") && guide.contains("recall_matches"));
        assert!(guide.contains("cite the relevant match in reason"));
    }
    assert!(
        seen.iter()
            .all(|entry| !entry.to_string().contains("SecretBound"))
    );

    let call = host.post(
        "/calls",
        json!({ "agents": [ben], "principal":"router-history-test" }),
    );
    let call_id = call["call"]["call_id"].as_str().unwrap();
    let (status, result) = host.ask("POST", "/orchestrator/route-delegation", Some(&json!({
        "session":ben, "call_id":call_id, "text":"sourdough and iHerb creatine", "hands_free":true
    })));
    assert_eq!(status, 200, "{result}");
    assert_eq!(result["orchestrator"]["action"], "clarify", "{result}");
    let seen = questions();
    let scoped = &seen.last().unwrap()["packet"];
    assert!(scoped.get("history_matches").is_none(), "{scoped}");
    assert!(scoped.get("recall_matches").is_none(), "{scoped}");
    let listed = scoped["agents"].as_array().unwrap();
    assert_eq!(listed.len(), 1, "{scoped}");
    assert_eq!(listed[0]["session"], ben);

    let degraded = route("iHerb creatine yerba stall");
    assert_eq!(degraded["orchestrator"]["action"], "route", "{degraded}");
    assert_eq!(degraded["session"], ada);

    let longer = route("budget probe");
    assert_eq!(longer["orchestrator"]["action"], "clarify", "{longer}");
    assert_eq!(std::fs::read_to_string(&clock).unwrap(), "4985000");

    wait_for("Ada's routed reply", || host.state(&ada) == "done");
    host.post(
        "/agent-archive",
        json!({ "session": ada, "archived": true }),
    );
    let archived = route("sourdough and iHerb creatine");
    assert_eq!(archived["orchestrator"]["action"], "clarify", "{archived}");
    let seen = questions();
    let packet = &seen.last().unwrap()["packet"];
    assert!(packet.get("history_matches").is_none(), "{packet}");
    let hits = packet["recall_matches"].as_array().unwrap();
    assert_eq!(hits.len(), 1, "{packet}");
    assert_eq!(hits[0]["snippet"], "Prior starter experiment");

    for failure in ["stall", "broken", "malformed", "missing"] {
        if failure == "missing" {
            std::fs::remove_file(place.root.join("recall")).unwrap();
        }
        let response = route(failure);
        assert_eq!(response["orchestrator"]["action"], "clarify", "{response}");
        let seen = questions();
        let packet = &seen.last().unwrap()["packet"];
        assert!(packet.get("recall_matches").is_none(), "{packet}");
        assert!(packet.get("history_matches").is_none(), "{packet}");
    }
}
