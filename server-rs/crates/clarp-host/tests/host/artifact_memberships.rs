//! Multiple library memberships as seen by old and new clients of the same disposable Host.
//! Child of tests/host/artifact_libraries.rs, sharing its real publish and ids helpers.
use super::*;
use std::sync::Barrier;

const EDIT: &str = "/artifacts/atlas/libraries";
const DETAIL: &str = "/artifacts/atlas?memberships=1";
const CATALOG: &str = "/artifact-libraries?memberships=1";
const BRANCH: &str = "/artifacts?memberships=1&library_id=lib-a&include_sublibraries=true";

fn make(host: &Host, id: &str, parent: Option<&str>) {
    let request = json!({"library_id":id, "name":id, "parent_library_id":parent});
    let (status, answer) = host.ask("POST", "/artifact-libraries", Some(&request));
    assert_eq!(status, 201, "{answer}");
}

fn setup(host: &Host) -> String {
    let author = host.new_agent("Map maker");
    make(host, "lib-a", None);
    make(host, "lib-b", Some("lib-a"));
    make(host, "lib-c", None);
    assert_eq!(publish(host, &author, "atlas", Some("lib-a")).0, 201);
    author
}

fn detail(host: &Host) -> Value {
    host.get(DETAIL)["artifact"].clone()
}

fn revision(row: &Value) -> &str {
    row["library_revision"]
        .as_str()
        .filter(|r| !r.is_empty())
        .expect("membership revision")
}

fn catalog_row(host: &Host, path: &str, id: &str) -> Value {
    let catalog = host.get(path);
    catalog["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["library_id"] == id)
        .unwrap_or_else(|| panic!("{id} missing in {catalog}"))
        .clone()
}

fn add(host: &Host, library: &str) -> Value {
    host.post(EDIT, json!({"action":"add","library_id":library}))
}

/// The two requests use independent HTTP connections. Neither carries a revision.
fn together(host: &Host, left: &str, right: &str) -> (Value, Value) {
    let (first, _) = pair(host, "First device", "full");
    let (second, _) = pair(host, "Second device", "full");
    let request = |token: &str, library: &str| {
        let body = json!({"action":"add","library_id":library});
        let (status, answer) = host.ask_as(token, "POST", EDIT, Some(&body));
        assert_eq!(status, 200, "{answer}");
        answer
    };
    let barrier = Barrier::new(2);
    std::thread::scope(|scope| {
        let a = scope.spawn(|| {
            barrier.wait();
            request(&first, left)
        });
        barrier.wait();
        let b = request(&second, right);
        (a.join().unwrap(), b)
    })
}

#[test]
fn concurrent_adds_union_the_latest_memberships_without_revising_content() {
    let place = Place::new("memberships-union");
    let host = place.start_with_token("owner");
    setup(&host);
    let before = detail(&host);
    let (left, right) = together(&host, "lib-c", "lib-b");
    for (reply, target) in [(&left, "lib-c"), (&right, "lib-b")] {
        assert_eq!(reply["artifact_id"], "atlas");
        assert_eq!(reply["library_id"], "lib-a");
        assert!(
            reply["library_ids"]
                .as_array()
                .unwrap()
                .iter()
                .any(|id| id == target)
        );
        assert_ne!(revision(reply), revision(&before));
    }
    let after = detail(&host);
    assert!(before["history_revision"].is_number());
    assert_eq!(after["library_ids"], json!(["lib-a", "lib-b", "lib-c"]));
    assert_eq!(after["history_revision"], before["history_revision"]);
    assert_eq!(after["updated_at"], before["updated_at"]);
    assert_eq!(after["payload"]["content"], "a document");
    assert_eq!(revision(&add(&host, "lib-a")), revision(&after));
    assert_eq!(revision(&add(&host, "lib-c")), revision(&after));
    let retried = host.post(
        EDIT,
        json!({"action":"add","library_id":"lib-b","if_revision":revision(&before)}),
    );
    assert_eq!(revision(&retried), revision(&after));
    drop(host);
    let again = place.start_with_token("owner");
    assert_eq!(detail(&again)["library_ids"], after["library_ids"]);
    assert_eq!(revision(&detail(&again)), revision(&after));
    assert_eq!(
        ids(&again.get("/artifacts?library_id=lib-b&memberships=1")),
        ["atlas"]
    );
}

#[test]
fn duplicates_share_one_revision_and_emit_one_invalidation_per_kind() {
    let place = Place::new("memberships-same");
    let host = place.start_with_token("owner");
    let events = host.listen_at("/events?token=owner");
    wait_for("connected to event stream", || {
        !events.lock().unwrap().is_empty()
    });
    setup(&host);
    wait_for("initial publication has reached the stream", || {
        events
            .lock()
            .unwrap()
            .iter()
            .any(|row| row["type"] == "artifact-updated" && row["artifact_id"] == "atlas")
    });
    let changes = || {
        let events = events.lock().unwrap();
        let count = |event: &str| events.iter().filter(|row| row["type"] == event).count();
        (
            count("artifact_libraries_changed"),
            count("artifact-updated"),
        )
    };
    let before = changes();
    let (a, b) = together(&host, "lib-b", "lib-b");
    assert_eq!(revision(&a), revision(&b));
    assert_eq!(detail(&host)["library_ids"], json!(["lib-a", "lib-b"]));
    // A later distinct edit is a stream barrier for the two completed adds.
    add(&host, "lib-c");
    wait_for("both committed changes", || {
        let seen = changes();
        seen.0 >= before.0 + 2 && seen.1 >= before.1 + 2
    });
    assert_eq!(changes(), (before.0 + 2, before.1 + 2));
}

#[test]
fn stale_or_unconditional_destructive_changes_cannot_drop_a_concurrent_add() {
    let place = Place::new("memberships-conflict");
    let host = place.start();
    setup(&host);
    let initial = add(&host, "lib-b");
    let latest = add(&host, "lib-c");
    for action in ["move", "remove"] {
        let mut body = json!({"action": action, "library_id":"lib-b"});
        assert_eq!(host.ask("POST", EDIT, Some(&body)).0, 400);
        body["if_revision"] = json!(17);
        assert_eq!(host.ask("POST", EDIT, Some(&body)).0, 400);
        body["if_revision"] = json!("malformed");
        assert_eq!(host.ask("POST", EDIT, Some(&body)).0, 400);
        body["if_revision"] = json!(revision(&initial));
        let (status, why) = host.ask("POST", EDIT, Some(&body));
        assert_eq!(status, 409, "{why}");
        assert_eq!(why["code"], "library_membership_changed");
        assert_eq!(why["current"]["library_ids"], latest["library_ids"]);
        assert_eq!(revision(&why["current"]), revision(&latest));
        assert_eq!(detail(&host)["library_ids"], latest["library_ids"]);
        assert_eq!(revision(&detail(&host)), revision(&latest));
    }
    let own = json!({"action":"remove","library_id":"lib-a","if_revision":revision(&latest)});
    let (status, why) = host.ask("POST", EDIT, Some(&own));
    assert_eq!(status, 409, "{why}");
    assert_eq!(why["code"], "primary_library");
    let moved = host.post(
        EDIT,
        json!({"action":"move","library_id":"lib-c","if_revision":revision(&latest)}),
    );
    assert_eq!(moved["library_ids"], json!(["lib-c", "lib-b"]));
    let removed = host.post(
        EDIT,
        json!({"action":"remove","library_id":"lib-b","if_revision":revision(&moved)}),
    );
    assert_eq!(removed["library_ids"], json!(["lib-c"]));
    let noop = host.post(
        EDIT,
        json!({"action":"remove","library_id":"lib-b","if_revision":revision(&removed)}),
    );
    assert_eq!(revision(&noop), revision(&removed));
}

#[test]
fn old_primary_move_and_library_deletion_preserve_other_edges() {
    let place = Place::new("memberships-legacy");
    let host = place.start();
    let session = setup(&host);
    let home = format!("agent:{}", bound_privacy::agent_id(&host, &session));
    add(&host, "lib-b");
    let old = add(&host, "lib-c");
    let legacy = host.get("/artifacts/atlas");
    assert_eq!(legacy["artifact"]["library_id"], "lib-a");
    for field in ["library_ids", "library_revision"] {
        assert!(legacy["artifact"].get(field).is_none());
    }
    assert!(ids(&host.get("/artifacts?library_id=lib-b")).is_empty());
    assert_eq!(
        catalog_row(&host, "/artifact-libraries", "lib-b")["artifact_count"],
        0
    );
    let moved = host.post("/artifacts/atlas/library", json!({"library_id":"lib-b"}));
    assert_eq!(moved["library_id"], "lib-b");
    let now = detail(&host);
    assert_ne!(revision(&now), revision(&old));
    assert_eq!(now["library_ids"], json!(["lib-b", "lib-c"]));
    assert_eq!(ids(&host.get("/artifacts?library_id=lib-b")), ["atlas"]);
    assert_eq!(host.ask("DELETE", "/artifact-libraries/lib-b", None).0, 200);
    let fallback = detail(&host);
    assert_eq!(fallback["library_ids"], json!([home, "lib-c"]));
    assert_ne!(revision(&fallback), revision(&now));
    assert_eq!(host.ask("DELETE", "/artifact-libraries/lib-c", None).0, 200);
    assert_eq!(detail(&host)["library_ids"], json!([home]));
    make(&host, "lib-c", None);
    assert!(ids(&host.get("/artifacts?memberships=1&library_id=lib-c")).is_empty());
}

#[test]
fn union_precedes_search_paging_and_counts_and_never_duplicates_a_pin() {
    let place = Place::new("memberships-pages");
    let host = place.start();
    let author = setup(&host);
    let info = host.get("/server-info");
    let contract = &info["contract"];
    let advertised = contract["features"]["artifact_library_memberships"].as_u64();
    assert!(
        advertised.is_some_and(|version| version > 0 && Some(version) <= contract["host"].as_u64())
    );
    assert_eq!(publish(&host, &author, "forest", Some("lib-b")).0, 201);
    host.post("/artifacts/atlas/pin", json!({"pinned":true}));
    add(&host, "lib-b");
    assert_eq!(catalog_row(&host, CATALOG, "lib-a")["artifact_count"], 1);
    assert_eq!(catalog_row(&host, CATALOG, "lib-b")["artifact_count"], 2);
    assert_eq!(
        catalog_row(&host, CATALOG, "lib-a")["branch_artifact_count"],
        2
    );
    let mut pages = Vec::new();
    for offset in 0..3 {
        let page = host.get(&format!("{BRANCH}&limit=1&offset={offset}"));
        let rows = ids(&page);
        assert_eq!(rows.len(), usize::from(offset < 2));
        pages.extend(rows.into_iter().map(str::to_owned));
    }
    pages.sort();
    assert_eq!(pages, ["atlas", "forest"]);
    for path in [
        "/artifacts?memberships=1",
        "/pinned-artifacts",
        "/artifacts",
    ] {
        assert_eq!(
            ids(&host.get(path))
                .iter()
                .filter(|id| **id == "atlas")
                .count(),
            1
        );
    }
    for mode in ["", "&representation=flat-v1", "&representation=summary-v1"] {
        let filtered = host.get(&format!(
            "/artifacts?library_id=lib-b&memberships=1&search=atlas&type=document{mode}"
        ));
        assert_eq!(ids(&filtered), ["atlas"]);
        assert_eq!(
            filtered["artifacts"][0]["library_ids"],
            json!(["lib-a", "lib-b"])
        );
    }
}

#[test]
fn validators_do_not_cross_projections_and_change_on_secondary_edits() {
    let place = Place::new("memberships-etag");
    let host = place.start_with_token("owner");
    setup(&host);
    let read =
        |path: &str, headers: &[(&str, &str)]| fetch(&host, "owner", "GET", path, headers, b"");
    let old = read("/artifact-libraries", &[]);
    let first = read(CATALOG, &[("If-None-Match", old.header("etag"))]);
    assert_eq!(first.status, 200);
    let validator = first.header("etag");
    assert!(!validator.is_empty());
    assert_eq!(read(CATALOG, &[("If-None-Match", validator)]).status, 304);
    add(&host, "lib-b");
    let changed = read(CATALOG, &[("If-None-Match", validator)]);
    assert_eq!(changed.status, 200);
    assert_ne!(changed.header("etag"), validator);
    let body: Value = serde_json::from_slice(&changed.body).unwrap();
    let row = body["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["library_id"] == "lib-b")
        .unwrap();
    assert_eq!(row["artifact_count"], 1);
}

#[test]
fn deletion_racing_add_cannot_resurrect_an_edge_or_its_artifact() {
    let place = Place::new("memberships-delete");
    let host = place.start();
    setup(&host);
    let gate = Barrier::new(2);
    std::thread::scope(|scope| {
        let adding = scope.spawn(|| {
            gate.wait();
            host.ask(
                "POST",
                EDIT,
                Some(&json!({"action":"add","library_id":"lib-b"})),
            )
        });
        gate.wait();
        assert_eq!(host.ask("DELETE", "/artifact-libraries/lib-b", None).0, 200);
        let (status, answer) = adding.join().unwrap();
        assert!(matches!(status, 200 | 404), "{status} {answer}");
    });
    assert_eq!(detail(&host)["library_ids"], json!(["lib-a"]));
    make(&host, "lib-b", None);
    assert!(ids(&host.get("/artifacts?memberships=1&library_id=lib-b")).is_empty());
    add(&host, "lib-b");
    let discard = json!({"expected_updated_at":detail(&host)["updated_at"]});
    host.post("/artifacts/atlas/discard", discard);
    assert_eq!(catalog_row(&host, CATALOG, "lib-b")["artifact_count"], 0);
    assert!(ids(&host.get(BRANCH)).is_empty());
    assert_ne!(
        host.ask(
            "POST",
            EDIT,
            Some(&json!({"action":"add","library_id":"lib-c"}))
        )
        .0,
        200
    );
}

#[test]
fn secondary_memberships_obey_reader_privacy_and_never_cross_computers() {
    let place = Place::new("memberships-private");
    let host = place.start_with_token("owner");
    let private = bound_privacy::bound_agent(
        &host,
        "Private Maker",
        &bound_privacy::own_home(&place, "private"),
    );
    make(&host, "lib-a", None);
    make(&host, "lib-b", None);
    assert_eq!(publish(&host, &private, "atlas", Some("lib-a")).0, 201);
    add(&host, "lib-b");
    let path = "/artifacts?memberships=1&library_id=lib-b";
    assert_eq!(ids(&host.get(path)), ["atlas"]);
    let peer = fetch(
        &host,
        "owner",
        "GET",
        path,
        &[("X-Clarp-Peer", "elsewhere")],
        b"",
    );
    assert_eq!(peer.status, 200);
    let peer_rows: Value = serde_json::from_slice(&peer.body).unwrap();
    assert!(ids(&peer_rows).is_empty());
    let other = Place::new("memberships-other");
    let separate = other.start();
    setup(&separate);
    assert!(ids(&separate.get(path)).is_empty());
    assert_eq!(detail(&separate)["library_ids"], json!(["lib-a"]));
    assert_eq!(
        host.ask_as(
            "",
            "POST",
            EDIT,
            Some(&json!({"action":"add","library_id":"lib-a"}))
        )
        .0,
        401
    );
}

#[test]
fn invalid_add_cannot_create_an_edge_or_revise_the_artifact() {
    let place = Place::new("memberships-bad-add");
    let host = place.start();
    setup(&host);
    let other = host.new_agent("Other Author");
    let foreign = format!("agent:{}", bound_privacy::agent_id(&host, &other));
    let before = detail(&host);
    for (body, expected) in [
        (json!({"action":"add","library_id":foreign}), 400),
        (json!({"action":"add","library_id":"lib-missing"}), 404),
        (json!({"action":"add","library_id":"received"}), 409),
        (json!({"action":"add","library_id":""}), 400),
        (json!({"action":"add","library_id":true}), 400),
        (json!({"action":"unknown","library_id":"lib-c"}), 400),
    ] {
        let (status, answer) = host.ask("POST", EDIT, Some(&body));
        assert_eq!(status, expected, "{body} returned {answer}");
        assert_eq!(detail(&host)["library_ids"], before["library_ids"]);
        assert_eq!(revision(&detail(&host)), revision(&before));
    }
}

#[test]
fn competing_remove_and_move_cannot_both_commit_against_one_revision() {
    let place = Place::new("memberships-cas");
    let host = place.start();
    setup(&host);
    let old = add(&host, "lib-b");
    let remove = json!({"action":"remove","library_id":"lib-b","if_revision":revision(&old)});
    let promote = json!({"action":"move","library_id":"lib-b","if_revision":revision(&old)});
    let gate = Barrier::new(2);
    let (a, b) = std::thread::scope(|scope| {
        let first = scope.spawn(|| {
            gate.wait();
            host.ask("POST", EDIT, Some(&remove))
        });
        gate.wait();
        let second = host.ask("POST", EDIT, Some(&promote));
        (first.join().unwrap(), second)
    });
    let ((_, winner), (_, loser), expected) = match (a.0, b.0) {
        (200, 409) => (a, b, "lib-a"),
        (409, 200) => (b, a, "lib-b"),
        _ => panic!("expected exactly one winner, got {a:?} and {b:?}"),
    };
    assert_eq!(loser["code"], "library_membership_changed");
    assert_eq!(winner["library_ids"], json!([expected]));
    let after = detail(&host);
    assert_eq!(after["library_ids"], winner["library_ids"]);
    assert_eq!(revision(&after), revision(&winner));
}

#[test]
fn dormant_author_can_be_found_through_a_secondary_only_and_removed_from_it() {
    let place = Place::new("memberships-dormant");
    let host = place.start();
    let author = host.new_agent("Book Author");
    make(&host, "lib-field", None);
    assert_eq!(publish(&host, &author, "atlas", None).0, 201);
    let saved = add(&host, "lib-field");
    host.post("/agent-archive", json!({"session":author,"archived":true}));
    drop(host);
    let host = place.start();
    let list = "/artifacts?library_id=lib-field&memberships=1";
    assert_eq!(ids(&host.get(list)), ["atlas"]);
    assert!(ids(&host.get("/artifacts?library_id=lib-field")).is_empty());
    assert_eq!(
        catalog_row(&host, CATALOG, "lib-field")["artifact_count"],
        1
    );
    host.post(
        EDIT,
        json!({"action":"remove","library_id":"lib-field","if_revision":revision(&saved)}),
    );
    assert!(ids(&host.get(list)).is_empty());
    assert_eq!(
        catalog_row(&host, CATALOG, "lib-field")["artifact_count"],
        0
    );
}

#[test]
fn a_membership_is_not_a_second_playhead_or_listening_session() {
    let place = Place::new("memberships-audio");
    let host = place.start_with_token(audio_artifacts::TOKEN);
    let author = host.new_agent("Lake");
    audio_playback_progress::published(&host, &author);
    make(&host, "lib-road", None);
    make(&host, "lib-trip", None);
    let book = "/artifacts/book";
    let progress = "/artifacts/book/playback-progress";
    let history = "/artifacts/playback-history?artifact_id=book";
    let report =
        json!({"position_sec": 312.5,"duration_sec":600,"chapter_index":1,"updated_at_ms":1000});
    assert_eq!(host.ask("PUT", progress, Some(&report)).0, 200);
    let played = json!({"sessions":[{"session_id":"one","chapter_index":0,"started_at_ms":1700000000000_i64,
        "ended_at_ms":1700000060000_i64,"position_start_ms":0,"position_end_ms":60000,"listened_ms":60000}]});
    assert_eq!(
        host.ask("PUT", "/artifacts/book/playback-history", Some(&played))
            .0,
        200
    );
    let before = host.get(progress);
    let listened = host.get(history);
    assert_eq!(listened["sessions"].as_array().unwrap().len(), 1);
    for id in ["lib-road", "lib-trip"] {
        host.post(
            "/artifacts/book/libraries",
            json!({"action":"add","library_id":id}),
        );
        let path = format!("/artifacts?memberships=1&library_id={id}");
        let answer = host.get(&path);
        assert_eq!(ids(&answer), ["book"]);
        assert_eq!(
            answer["artifacts"][0]["playback_progress"],
            before["playback_progress"]
        );
    }
    host.post("/artifacts/book/library", json!({"library_id":"lib-trip"}));
    assert_eq!(
        host.ask("DELETE", "/artifact-libraries/lib-road", None).0,
        200
    );
    assert_eq!(host.get(book)["artifact"]["library_id"], "lib-trip");
    assert_eq!(host.get(progress), before);
    assert_eq!(host.get(history), listened);
}

#[test]
fn limited_device_cannot_add_remove_or_promote_even_with_current_revision() {
    let place = Place::new("memberships-limited");
    let host = place.start_with_token("owner");
    setup(&host);
    let known = add(&host, "lib-b");
    let (limited, _) = pair(&host, "Guest", "limited");
    for body in [
        json!({"action":"add","library_id":"lib-c"}),
        json!({"action":"remove","library_id":"lib-b","if_revision":revision(&known)}),
        json!({"action":"move","library_id":"lib-b","if_revision":revision(&known)}),
    ] {
        assert_eq!(host.ask_as(&limited, "POST", EDIT, Some(&body)).0, 403);
    }
    let after = detail(&host);
    assert_eq!(after["library_ids"], known["library_ids"]);
    assert_eq!(revision(&after), revision(&known));
}

#[test]
fn one_checklist_edit_promotes_a_remaining_choice_and_clearing_it_goes_home() {
    let place = Place::new("memberships-set");
    let host = place.start();
    let session = setup(&host);
    let home = format!("agent:{}", bound_privacy::agent_id(&host, &session));
    let row = detail(&host);
    let set = |before: &Value, ids: &[&str]| {
        let body = json!({"action":"set","library_ids":ids,"if_revision":revision(before)});
        host.ask("POST", EDIT, Some(&body))
    };
    for id in ["lib-absent", "agent:other", "received", "", &home] {
        assert_ne!(set(&row, &["lib-b", id]).0, 200);
        assert_eq!(revision(&detail(&host)), revision(&row));
    }
    for invalid in [
        json!({"action":"set","library_ids":[]}),
        json!({"action":"set","if_revision":revision(&row)}),
        json!({"action":"set","if_revision":revision(&row),"library_ids":[1]}),
    ] {
        assert_eq!(host.ask("POST", EDIT, Some(&invalid)).0, 400);
    }
    let (status, two) = set(&row, &["lib-c", "lib-b", "lib-c"]);
    assert_eq!(status, 200, "{two}");
    assert_eq!(two["library_ids"], json!(["lib-b", "lib-c"]));
    assert_eq!(
        host.get("/artifacts/atlas")["artifact"]["library_id"],
        "lib-b"
    );
    assert_eq!(revision(&set(&two, &["lib-b", "lib-c"]).1), revision(&two));
    let (status, conflict) = set(&row, &[]);
    assert_eq!(status, 409);
    assert_eq!(revision(&conflict["current"]), revision(&two));
    let three = set(&two, &["lib-a", "lib-c", "lib-b"]).1;
    assert_eq!(three["library_ids"], json!(["lib-b", "lib-a", "lib-c"]));
    let back = set(&three, &[]).1;
    assert_eq!(back["library_ids"], json!([home]));
    let again = set(&back, &["lib-c", "lib-a"]).1;
    assert_eq!(again["library_ids"], json!(["lib-a", "lib-c"]));
    let end = detail(&host);
    assert_eq!(end["updated_at"], row["updated_at"]);
    assert_eq!(end["history_revision"], row["history_revision"]);
}

#[test]
fn version_three_parked_rows_cannot_hide_placements_kept_in_the_log() {
    for version in [1, 2, 3] {
        check_parked_rows(version);
    }
}

fn check_parked_rows(version: u64) {
    let place = Place::new(&format!("memberships-boot-{version}"));
    let start = || place.start_in("owner", &[], &[("CLARP_ACTIVE_IDLE_RETIRE_SECS", "1")]);
    let host = start();
    let session = setup(&host);
    let path = place
        .root
        .join("data/agents")
        .join(bound_privacy::agent_id(&host, &session))
        .join("boot-view.json");
    let added = add(&host, "lib-b");
    let read = || {
        std::fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
    };
    wait_for("parked view contains the extra library", || {
        read().is_some_and(|view| {
            view["artifacts"].as_array().is_some_and(|rows| {
                rows.iter()
                    .any(|a| a["artifact_id"] == "atlas" && a["memberships"].is_object())
            })
        })
    });
    drop(host);
    let mut old = read().unwrap();
    // Match the actual closed database. An invalid stamp would force replay even
    // without the migration, so such a test could pass for the wrong reason.
    let signature = |file: &std::path::Path| {
        let meta = std::fs::metadata(file).unwrap();
        let nanos = meta
            .modified()
            .unwrap()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        json!({"len":meta.len(),"mtime_ns":nanos})
    };
    let wal = path.with_file_name("log.db-wal");
    let wal_sig = std::fs::metadata(&wal)
        .ok()
        .filter(|m| m.len() > 0)
        .map(|_| signature(&wal));
    old["stamp"] = json!({"log":signature(&path.with_file_name("log.db")),"wal":wal_sig});
    old["version"] = json!(version);
    if version < 3 {
        old.as_object_mut().unwrap().remove("revisions");
    }
    for item in old["artifacts"].as_array_mut().unwrap() {
        item.as_object_mut().unwrap().remove("memberships");
    }
    std::fs::write(&path, old.to_string()).unwrap();
    let again = start();
    assert_eq!(
        ids(&again.get("/artifacts?library_id=lib-b&memberships=1")),
        ["atlas"]
    );
    assert_eq!(catalog_row(&again, CATALOG, "lib-b")["artifact_count"], 1);
    assert_eq!(revision(&detail(&again)), revision(&added));
    if version == 2 {
        assert_eq!(read().unwrap(), old);
    } else {
        assert_eq!(read().unwrap()["version"], 4);
    }
    assert_eq!(
        again.ask("DELETE", "/artifact-libraries/lib-b", None).0,
        200
    );
    assert_eq!(detail(&again)["library_ids"], json!(["lib-a"]));
}
