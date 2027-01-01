//! The audit trail of proactive thinking, as the owner reads it.

use super::*;

/// Off, a check leaves no trace of its reasoning on the disk; on, the model's own line is kept
/// for a check that stayed silent and for one that spoke, for the owner and no agent, until he
/// clears it.
#[test]
fn the_audit_trail_keeps_why_a_check_spoke_or_stayed_silent_only_while_the_owner_has_it_on() {
    let place = Place::new("proactive-audit");
    let claude = place.root.join("claude");
    program(&claude, CLAUDE);
    let world = [("CLARP_CLAUDE_PROGRAM", claude.to_str().unwrap())];
    let host = place.start_in("proactive-audit-owner", &[], &world);
    let features = &host.get("/server-info")["capabilities"]["features"];
    assert!(
        features
            .as_array()
            .unwrap()
            .contains(&json!("proactive_audit_log"))
    );
    let made = host.post("/agents", json!({"name": "Reader", "backend": "claude"}));
    let session = made["session"].as_str().unwrap().to_owned();
    let on = json!({"second_thought_enabled": true, "quiet_hours_start": 0,
                    "quiet_hours_end": 0, "daily_budget": 10});
    assert_eq!(host.ask("PUT", "/proactive-settings", Some(&on)).0, 200);
    let file = place.root.join("data/proactive-audit.jsonl");

    host.send(&session, "What is here?", "audit-1");
    wait_for("the unrecorded tap", || {
        taps(&host, &session, "second_thought").len() == 1
    });
    std::thread::sleep(Duration::from_secs(1));
    assert!(!file.exists());
    assert_eq!(
        host.get("/proactive-audit"),
        json!({"audit_log": false, "entries": []})
    );

    let (status, changed) = host.ask(
        "PUT",
        "/proactive-settings",
        Some(&json!({"audit_log": true})),
    );
    assert_eq!((status, &changed["audit_log"]), (200, &json!(true)));
    let entries = || host.get("/proactive-audit")["entries"].clone();
    // The deep research after a correction is an entry of its own.
    let of = |track: &str| -> Vec<Value> {
        let entries = entries();
        let entries = entries.as_array().unwrap().iter();
        entries
            .filter(|entry| entry["track"] == track)
            .cloned()
            .collect()
    };
    let count = || of("second_thought").len();
    std::fs::write(place.root.join("silent"), "").unwrap();
    host.send(&session, "And now?", "audit-2");
    wait_for("the silent check's entry", || count() == 1);
    std::fs::remove_file(place.root.join("silent")).unwrap();
    std::fs::write(place.root.join("looks"), "").unwrap();
    host.send(&session, "Once more?", "audit-3");
    wait_for("the spoken check's entry", || count() == 2);
    wait_for("the entry of its deep research", || {
        of("deep_research").len() == 1
    });

    let deep = of("deep_research").remove(0);
    assert_eq!(deep["outcome"], "silent", "{deep}");
    assert_eq!(deep["private_note"], "covered");
    assert_eq!(deep["effort"], "max");
    let kept = json!(of("second_thought"));
    assert_eq!(deep["turn_id"], kept[0]["turn_id"]);
    assert_eq!(kept[0]["outcome"], "spoke", "{kept}");
    assert_eq!(kept[0]["private_note"], "a new fact");
    assert_eq!(
        kept[0]["message_preview"],
        "On second thought: ask for the statement first."
    );
    assert_eq!(
        kept[0]["steps"],
        json!([
            {"kind": "web_search", "tool": "WebSearch", "detail": "example form"},
            {"kind": "fetch", "tool": "WebFetch", "detail": "https://example.com/form"},
            {"kind": "read", "tool": "Read", "detail": "/srv/example/notes.md"},
        ])
    );
    assert!(kept[1].get("steps").is_none(), "{kept}");
    // Neither what the agent alone is told nor what a tool gave back is on the disk.
    let written = std::fs::read_to_string(&file).unwrap();
    assert!(written.contains("https://example.com/form"));
    for private in ["/srv/forms", "note_for_agent", "what it gave back"] {
        assert!(!written.contains(private), "{written}");
    }
    let chat = json!(taps(&host, &session, "second_thought")).to_string();
    assert!(!chat.contains("example.com"), "{chat}");
    assert_eq!(kept[1]["outcome"], "silent");
    assert_eq!(kept[1]["private_note"], "nothing new");
    assert_eq!(kept[1]["message_preview"], "");
    for entry in kept.as_array().unwrap() {
        assert_eq!(entry["track"], "second_thought");
        assert_eq!(entry["session"], session.as_str());
        assert_eq!(entry["agent_name"], row(&host, &session)["persona"]);
        assert_eq!(entry["provider"], "claude");
        assert_eq!(entry["effort"], "");
        assert_eq!(entry["model"], "claude-opus-5-6");
        assert!(entry["turn_id"].is_u64() && entry["duration_ms"].is_u64());
        assert!(entry["timestamp_ms"].as_i64().unwrap() > 0);
    }
    let newest = host.get("/proactive-audit?limit=1");
    assert_eq!(newest["entries"], json!([entries()[0]]));

    let tools = clarp_host::tool_token(&host.token);
    let (limited, _) = pair(&host, "Guest", "limited");
    for (stranger, method, expected) in [
        (&tools, "GET", 200),
        (&tools, "DELETE", 403),
        (&limited, "GET", 403),
        (&limited, "DELETE", 403),
    ] {
        let (status, _) = host.ask_as(stranger, method, "/proactive-audit", None);
        assert_eq!(status, expected, "{method}");
    }
    assert_eq!(count(), 2);
    assert_eq!(host.ask("DELETE", "/proactive-audit", None).0, 200);
    assert!(!file.exists());
    assert_eq!(
        host.get("/proactive-audit"),
        json!({"audit_log": true, "entries": []})
    );
}
