//! The recent feed does not own a chat's history or its visible cards.
use super::*;
use crate::bound_privacy::{agent_id, bound_agent, own_home};

const SYNC: &str = "/artifact-sync";

// The listener opens before recovery finishes. During startup, sync
// deliberately returns retry instead of making claims about missing cards.
fn start_ready(place: &Place, token: &str) -> Host {
    let host = place.start_with_token(token);
    wait_for("the Host to finish recovery", || {
        host.get("/host/start")["stage"] == "started"
    });
    host
}

fn publish(host: &Host, session: &str, id: &str) -> Value {
    let (status, made) = host.ask(
        "POST",
        "/artifacts",
        Some(&json!({
            "session":session,"type":"document","artifact_id":id,"title":id,
            "status":"ready","payload":{"content":"Example"}
        })),
    );
    assert_eq!(status, 201, "{made}");
    made["artifact"].clone()
}

fn chat(host: &Host, session: &str, known: Value) -> Value {
    json!({"chat":{"agent_id":agent_id(host,session),"session":session,"known":known}})
}

#[test]
fn artifact_sync_does_not_infer_loss_from_a_full_recent_page() {
    let place = Place::new("sync-recent");
    let host = start_ready(&place, "");
    let a = host.new_agent("First");
    let b = host.new_agent("Other");
    publish(&host, &a, "older");
    let mut ask = chat(&host, &a, json!([{"artifact_id":"older"}]));
    ask["recent"] = json!({"limit":50});
    let first = host.post(SYNC, ask.clone());
    let row = &first["chat"]["known"][0];
    assert_eq!(row["status"], "changed");
    assert_eq!(row["artifact"]["title"], "older");
    assert_eq!(first["recent"]["has_more"], false);
    ask["chat"]["known"][0]["validator"] = row["validator"].clone();
    for i in 0..50 {
        publish(&host, &b, &format!("other-{i:02}"));
    }
    let full = host.post(SYNC, ask.clone());
    let recent = &full["recent"];
    assert_eq!(recent["artifacts"].as_array().unwrap().len(), 50);
    assert!(
        recent["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["session"] == b)
    );
    assert_eq!(recent["has_more"], true);
    assert_eq!(recent["limit"], 50);
    assert_eq!(full["chat"]["known"][0]["status"], "unchanged");
    host.post("/artifacts/older/pin", json!({"pinned":true}));
    let change = host.post(SYNC, ask.clone());
    let replacement = &change["chat"]["known"][0];
    assert_eq!(replacement["status"], "changed");
    assert_eq!(replacement["artifact"]["pinned"], true);
    assert_ne!(replacement["validator"], row["validator"]);
    let current = &replacement["artifact"]["updated_at"];
    host.post(
        "/artifacts/older/discard",
        json!({"expected_updated_at":current}),
    );
    let deleted = host.post(SYNC, ask);
    assert_eq!(deleted["recent"]["has_more"], false);
    assert_eq!(
        deleted["chat"]["known"][0],
        json!({"artifact_id":"older","status":"unavailable"})
    );
}

#[test]
fn artifact_sync_reports_identical_misses_for_deleted_moved_hidden_and_absent_ids() {
    let place = Place::new("sync-misses");
    let host = start_ready(&place, "admin");
    let a = host.new_agent("Here");
    let b = host.new_agent("There");
    let secret = bound_agent(&host, "Secret", &own_home(&place, "own"));
    let discard = publish(&host, &a, "deleted");
    host.post(
        "/artifacts/deleted/discard",
        json!({"expected_updated_at":discard["updated_at"]}),
    );
    publish(&host, &b, "other-chat");
    publish(&host, &secret, "hidden");
    let names = ["deleted", "other-chat", "hidden", "absent"];
    let known = names.map(|id| json!({"artifact_id":id,"validator":"old"}));
    let ask = chat(&host, &a, json!(known));
    let tools = clarp_host::tool_token("admin");
    let (status, body) = host.ask_as(&tools, "POST", SYNC, Some(&ask));
    assert_eq!(status, 200, "{body}");
    let expected = names.map(|id| json!({"artifact_id":id,"status":"unavailable"}));
    assert_eq!(body, json!({"chat":{"status":"ok","known":expected}}));
    let denied = chat(&host, &secret, json!(known));
    let mut unknown = denied.clone();
    unknown["chat"]["agent_id"] = json!("not-a-member");
    let refused = host.ask_as(&tools, "POST", SYNC, Some(&denied));
    assert_eq!(refused, host.ask_as(&tools, "POST", SYNC, Some(&unknown)));
    assert_eq!(
        refused.1,
        json!({"chat":{"status":"unavailable","known":expected}})
    );
    let mut wrong = ask;
    wrong["chat"]["session"] = json!(b);
    assert_eq!(host.post(SYNC, wrong)["chat"]["status"], "unavailable");
}

#[test]
fn artifact_sync_history_keeps_its_boundary_when_a_new_card_arrives() {
    let place = Place::new("sync-history");
    let host = start_ready(&place, "");
    let session = host.new_agent("Cards");
    for i in 0..5 {
        publish(&host, &session, &format!("card-{i}"));
    }
    let mut ask = chat(&host, &session, json!([{"artifact_id":"card-0"}]));
    ask["chat"]["history"] = json!({"limit":2});
    let first = host.post(SYNC, ask.clone());
    let mut page = first["chat"]["history"].clone();
    publish(&host, &session, "new");
    let mut seen = Vec::new();
    loop {
        for row in page["artifacts"].as_array().unwrap() {
            seen.push(row["artifact_id"].as_str().unwrap().to_owned());
        }
        if page["has_more"] == false {
            break;
        }
        assert!(seen.len() < 6);
        ask["chat"]["history"]["cursor"] = page["next_cursor"].clone();
        page = host.post(SYNC, ask.clone())["chat"]["history"].clone();
    }
    assert_eq!(seen, ["card-4", "card-3", "card-2", "card-1", "card-0"]);
    ask["chat"]["history"]["cursor"] = json!("bad");
    let bad = host.post(SYNC, ask);
    assert_eq!(bad["chat"]["history"]["status"], "reset");
    assert_eq!(bad["chat"]["known"][0]["status"], "changed");
}

#[test]
fn artifact_sync_validates_all_pages_and_keeps_sections_independent() {
    let place = Place::new("sync-inbox");
    let host = start_ready(&place, "admin");
    let session = host.new_agent("Updates");
    for i in 0..4 {
        publish(&host, &session, &format!("item-{i}"));
    }
    let ask = json!({"inbox":{"limit":1},"pins":{},"libraries":{"include_agents":true}});
    let first = host.post(SYNC, ask.clone());
    assert_eq!(first["pins"]["artifacts"], json!([]));
    assert_eq!(first["libraries"]["libraries"][0]["artifact_count"], 4);
    let mut held = ask.clone();
    for name in ["inbox", "pins", "libraries"] {
        assert!(first[name]["validator"].is_string(), "{first}");
        held[name]["validator"] = first[name]["validator"].clone();
    }
    let quiet = host.post(SYNC, held.clone());
    for name in ["inbox", "pins", "libraries"] {
        assert_eq!(quiet[name]["status"], "unchanged");
    }
    let mut next = ask.clone();
    next["inbox"]["cursor"] = first["inbox"]["next_cursor"].clone();
    let second = host.post(SYNC, next.clone());
    assert_eq!(second["inbox"]["validator"], first["inbox"]["validator"]);
    assert_ne!(second["inbox"]["artifacts"], first["inbox"]["artifacts"]);
    host.post("/artifacts/item-3/pin", json!({"pinned":true}));
    let changed = host.post(SYNC, held);
    assert_eq!(changed["inbox"]["status"], "page");
    assert_ne!(first["inbox"]["validator"], changed["inbox"]["validator"]);
    assert_eq!(changed["pins"]["artifacts"][0]["artifact_id"], "item-3");
    assert_eq!(host.post(SYNC, next)["inbox"]["status"], "reset");
    let (limited, _) = pair(&host, "Limited", "limited");
    let (status, page) = host.ask_as(&limited, "POST", SYNC, Some(&ask));
    assert_eq!(status, 200);
    assert_eq!(page["libraries"], json!({"status":"unavailable"}));
    assert_eq!(page["pins"]["status"], "page");
    assert_ne!(page["pins"]["validator"], changed["pins"]["validator"]);
}

#[test]
fn artifact_sync_advertises_the_limit_and_never_truncates_a_request() {
    let place = Place::new("sync-bound");
    let host = start_ready(&place, "");
    let session = host.new_agent("Cards");
    let info = host.get("/server-info");
    assert_eq!(info["contract"]["features"]["artifact_sync"], 385);
    assert_eq!(info["capabilities"]["artifact_sync"]["max_known_ids"], 500);
    let mut names: Vec<_> = (0..500)
        .map(|n| json!({"artifact_id":format!("item-{n}")}))
        .collect();
    let body = host.post(SYNC, chat(&host, &session, json!(names)));
    assert_eq!(
        body["chat"]["known"].as_array().map(Vec::len),
        Some(500),
        "{body}"
    );
    names.push(json!({"artifact_id":"last"}));
    assert_eq!(
        host.ask("POST", SYNC, Some(&chat(&host, &session, json!(names))))
            .0,
        400
    );
    assert_eq!(
        host.ask(
            "POST",
            SYNC,
            Some(&chat(&host, &session, json!([names[0], names[0]])))
        )
        .0,
        400
    );
}

#[test]
fn artifact_sync_sees_playback_beyond_the_first_inbox_page() {
    let place = Place::new("sync-playback");
    let host = start_ready(&place, crate::audio_artifacts::TOKEN);
    let author = host.new_agent("Listening");
    for id in ["a", "b", "c"] {
        publish(&host, &author, id);
    }
    crate::audio_playback_progress::published(&host, &author);
    let mut ask = chat(&host, &author, json!([{"artifact_id":"book"}]));
    ask["inbox"] = json!({"limit":1});
    let first = host.post(SYNC, ask.clone());
    let old = &first["chat"]["known"][0];
    assert_eq!(old["status"], "changed");
    assert_ne!(first["inbox"]["artifacts"][0]["artifact_id"], "book");
    ask["inbox"]["validator"] = first["inbox"]["validator"].clone();
    ask["chat"]["known"][0]["validator"] = old["validator"].clone();
    let quiet = host.post(SYNC, ask.clone());
    assert_eq!(quiet["inbox"]["status"], "unchanged");
    let progress =
        json!({"position_sec":312.5,"duration_sec":600,"chapter_index":1,"updated_at_ms":1000});
    assert_eq!(
        host.ask("PUT", "/artifacts/book/playback-progress", Some(&progress))
            .0,
        200
    );
    let after = host.post(SYNC, ask);
    let changed = &after["chat"]["known"][0];
    assert_eq!(changed["status"], "changed");
    assert_eq!(
        changed["artifact"]["updated_at"],
        old["artifact"]["updated_at"]
    );
    assert_eq!(
        changed["artifact"]["playback_progress"]["position_sec"],
        312.5
    );
    assert_eq!(after["inbox"]["status"], "page");
    assert_eq!(first["inbox"]["artifacts"], after["inbox"]["artifacts"]);
    assert_ne!(first["inbox"]["validator"], after["inbox"]["validator"]);
}

#[test]
fn artifact_sync_keeps_a_healthy_update_when_another_book_is_unreadable() {
    let place = Place::new("sync-broken");
    let host = start_ready(&place, "");
    let a = host.new_agent("Damaged");
    let b = host.new_agent("Working");
    let id = agent_id(&host, &a);
    let mut ask = chat(&host, &a, json!([{"artifact_id":"old-card"}]));
    ask["inbox"] = json!({});
    publish(&host, &a, "old-card");
    host.kill();
    // A killed Host can leave a complete database in the WAL. Set aside the
    // entire fixture and make opening log.db fail even on a privileged runner.
    let dir = place.root.join("data/agents").join(&id);
    std::fs::rename(&dir, place.root.join("offline")).unwrap();
    std::fs::create_dir_all(dir.join("log.db")).unwrap();
    let host = start_ready(&place, "");
    publish(&host, &b, "new-card");
    let result = host.post(SYNC, ask);
    assert_eq!(result["chat"], json!({"status":"retry"}), "{result}");
    assert_eq!(result["inbox"]["incomplete"], true);
    assert_eq!(result["inbox"]["retry_agent_ids"], json!([id]));
    assert_eq!(result["inbox"]["artifacts"][0]["artifact_id"], "new-card");
}

#[test]
fn artifact_sync_ignores_running_plan_clocks() {
    let place = Place::new("sync-time");
    let host = start_ready(&place, "");
    let session = host.new_agent("Writer");
    let plan = goal(
        &host,
        &place.root,
        &[
            "create",
            &session,
            "trial",
            "Try it",
            r#"[{"id":"work","title":"Do the work"}]"#,
            r#"{"outcome":"A trial","criteria":["Observed"],"limits":"Offline"}"#,
        ],
    );
    goal(
        &host,
        &place.root,
        &[
            "step",
            plan["plan_id"].as_str().unwrap(),
            "0",
            "work",
            "in_progress",
        ],
    );
    let plan = host.get(&format!("/artifacts?session={session}&type=plan"))["artifacts"][0].clone();
    let id = plan["artifact_id"].as_str().unwrap();
    let mut ask = chat(&host, &session, json!([{"artifact_id":id}]));
    let first = host.post(SYNC, ask.clone());
    let row = &first["chat"]["known"][0];
    assert_eq!(row["artifact"]["plan"]["items"][0]["status"], "in_progress");
    ask["chat"]["known"][0]["validator"] = row["validator"].clone();
    let clock = &row["artifact"]["plan"]["server_now"];
    wait_for("the plan clock to tick", || {
        let next = host.get(&format!("/artifacts?session={session}&type=plan"));
        next["artifacts"][0]["plan"]["server_now"] != *clock
    });
    assert_eq!(
        host.post(SYNC, ask)["chat"]["known"][0]["status"],
        "unchanged"
    );
}

#[test]
fn artifact_sync_keeps_a_known_local_card_in_an_archived_chat() {
    let place = Place::new("sync-archived");
    let host = start_ready(&place, "");
    let session = host.new_agent("Author");
    publish(&host, &session, "earlier");
    let ask = chat(&host, &session, json!([{"artifact_id":"earlier"}]));
    host.post("/agent-archive", json!({"session":session,"archived":true}));
    host.get(&format!("/log?session={session}"));
    let result = host.post(SYNC, ask);
    assert_eq!(result["chat"]["known"][0]["status"], "changed", "{result}");
}

#[test]
fn artifact_sync_reports_a_damaged_roster_record_only_to_the_owner() {
    let place = Place::new("sync-roster");
    start_ready(&place, "admin").kill();
    keep_record(&place, "agent", "not-readable", &json!({"bad":true}));
    let host = start_ready(&place, "admin");
    assert_eq!(host.get("/host/start")["left_out"]["agent"], 1);
    let ask = json!({"chat":{"session":"gone","agent_id":"not-readable"},"inbox":{}});
    let owner = host.post(SYNC, ask.clone());
    assert_eq!(owner["inbox"]["incomplete"], true, "{owner}");
    assert_eq!(owner["inbox"]["retry_agent_ids"], json!(["not-readable"]));
    assert_eq!(owner["chat"]["status"], "retry");
    let tools = clarp_host::tool_token("admin");
    let (_, other) = host.ask_as(&tools, "POST", SYNC, Some(&ask));
    assert!(other["inbox"].get("retry_agent_ids").is_none());
    assert_eq!(other["chat"]["status"], "unavailable");
}

#[test]
fn artifact_sync_memberships_refresh_secondary_only_edits() {
    let place = Place::new("sync-placement");
    let host = start_ready(&place, "owner");
    let author = host.new_agent("Map maker");
    publish(&host, &author, "map");
    for (id, parent) in [("lib-trip", None), ("lib-walk", Some("lib-trip"))] {
        let request = json!({"library_id":id,"name":id,"parent_library_id":parent});
        assert_eq!(
            host.ask("POST", "/artifact-libraries", Some(&request)).0,
            201
        );
    }
    host.post("/artifacts/map/library", json!({"library_id":"lib-trip"}));
    host.post("/artifacts/map/pin", json!({"pinned":true}));
    let mut request = chat(&host, &author, json!([{"artifact_id":"map"}]));
    request["chat"]["history"] = json!({});
    request["recent"] = json!({});
    request["pins"] = json!({});
    request["libraries"] = json!({"include_agents":false});
    let validate = |request: &mut Value, answer: &Value| {
        for section in ["libraries", "recent", "pins"] {
            assert_eq!(answer[section]["status"], "page", "{answer}");
            request[section]["validator"] = answer[section]["validator"].clone();
        }
        let card = &answer["chat"]["known"][0];
        assert_eq!(card["status"], "changed");
        request["chat"]["known"][0]["validator"] = card["validator"].clone();
        request["chat"]["history"]["validator"] = answer["chat"]["history"]["validator"].clone();
    };
    let legacy = host.post(SYNC, request.clone());
    assert!(
        legacy["recent"]["artifacts"][0]
            .get("library_ids")
            .is_none()
    );
    validate(&mut request, &legacy);
    let old = request.clone();
    request["memberships"] = json!(true);
    let first = host.post(SYNC, request.clone());
    validate(&mut request, &first);
    for (action, count) in [("add", 1), ("remove", 0)] {
        let same = host.post(SYNC, request.clone());
        for section in ["libraries", "recent", "pins"] {
            assert_eq!(same[section]["status"], "unchanged", "{same}");
        }
        assert_eq!(same["chat"]["known"][0]["status"], "unchanged");
        let mut change = json!({"action":action, "library_id":"lib-walk"});
        if action == "remove" {
            change["if_revision"] =
                host.get("/artifacts/map?memberships=1")["artifact"]["library_revision"].clone();
        }
        let edit = host.post("/artifacts/map/libraries", change);
        assert_eq!(edit["library_id"], "lib-trip");
        let changed = host.post(SYNC, request.clone());
        validate(&mut request, &changed);
        for row in [
            &changed["chat"]["known"][0]["artifact"],
            &changed["chat"]["history"]["artifacts"][0],
            &changed["recent"]["artifacts"][0],
            &changed["pins"]["artifacts"][0],
        ] {
            assert_eq!(row["library_ids"], edit["library_ids"]);
            assert_eq!(row["library_revision"], edit["library_revision"]);
            assert_eq!(
                row["updated_at"],
                legacy["recent"]["artifacts"][0]["updated_at"]
            );
        }
        let rows = &changed["libraries"]["libraries"];
        assert_eq!(
            rows,
            &host.get("/artifact-libraries?memberships=1&include_agents=false")["libraries"]
        );
        let library = |id: &str| {
            rows.as_array()
                .unwrap()
                .iter()
                .find(|r| r["library_id"] == id)
                .unwrap()
        };
        assert_eq!(library("lib-walk")["artifact_count"], count);
        assert_eq!(library("lib-trip")["artifact_count"], 1);
        assert_eq!(library("lib-trip")["branch_artifact_count"], 1);
        let still_old = host.post(SYNC, old.clone());
        assert_eq!(still_old["chat"]["known"][0]["status"], "unchanged");
        assert_eq!(still_old["libraries"]["status"], "unchanged");
    }
}

#[test]
fn artifact_sync_memberships_separate_cursors_and_hide_private_placements() {
    let place = Place::new("sync-placement-reader");
    let host = start_ready(&place, "owner");
    let author = host.new_agent("Map maker");
    let hidden = bound_agent(&host, "Private", &own_home(&place, "own"));
    for id in ["map", "guide"] {
        publish(&host, &author, id);
    }
    publish(&host, &hidden, "private");
    let req = json!({"library_id":"lib-trip","name":"Trips"});
    assert_eq!(host.ask("POST", "/artifact-libraries", Some(&req)).0, 201);
    let tools = clarp_host::tool_token("owner");
    let read = |query: &Value| {
        let (status, answer) = host.ask_as(&tools, "POST", SYNC, Some(query));
        assert_eq!(status, 200, "{answer}");
        answer
    };
    let mut query = json!({"recent":{"limit":1},"libraries":{"include_agents":false}});
    let cursor = read(&query)["recent"]["next_cursor"].clone();
    assert!(cursor.is_string());
    query["memberships"] = json!(true);
    query["recent"]["cursor"] = cursor;
    let before = read(&query);
    assert_eq!(before["recent"]["status"], "reset");
    assert_eq!(before["libraries"]["libraries"][0]["artifact_count"], 0);
    query["libraries"]["validator"] = before["libraries"]["validator"].clone();
    host.post(
        "/artifacts/private/libraries",
        json!({"action":"add","library_id":"lib-trip"}),
    );
    let after = read(&query);
    assert_eq!(after["libraries"]["status"], "unchanged", "{after}");
    assert_eq!(
        host.get("/artifact-libraries?memberships=1&include_agents=false")["libraries"][0]["artifact_count"],
        1
    );
}

#[test]
fn artifact_sync_memberships_find_an_archived_maker_through_an_extra_library() {
    let place = Place::new("sync-archived-placement");
    let host = start_ready(&place, "");
    let author = host.new_agent("Map maker");
    publish(&host, &author, "map");
    let req = json!({"library_id":"lib-trip","name":"Trips"});
    assert_eq!(host.ask("POST", "/artifact-libraries", Some(&req)).0, 201);
    let added = host.post(
        "/artifacts/map/libraries",
        json!({"action":"add","library_id":"lib-trip"}),
    );
    host.post("/agent-archive", json!({"session":author,"archived":true}));
    drop(host);
    let host = start_ready(&place, "");
    let query = json!({"memberships":true,"recent":{},"libraries":{"include_agents":false}});
    let answer = host.post(SYNC, query.clone());
    assert_eq!(
        answer["recent"]["artifacts"][0]["library_ids"], added["library_ids"],
        "{answer}"
    );
    assert_eq!(answer["libraries"]["libraries"][0]["artifact_count"], 1);
    let legacy = host.post(
        SYNC,
        json!({"recent":{},"libraries":{"include_agents":false}}),
    );
    assert_eq!(legacy["recent"]["artifacts"], json!([]));
    assert_eq!(legacy["libraries"]["libraries"][0]["artifact_count"], 0);
    host.post(
        "/artifacts/map/libraries",
        json!({"action":"remove","library_id":"lib-trip","if_revision":added["library_revision"]}),
    );
    let answer = host.post(SYNC, query);
    assert_eq!(answer["recent"]["artifacts"], json!([]));
    assert_eq!(answer["libraries"]["libraries"][0]["artifact_count"], 0);
}
