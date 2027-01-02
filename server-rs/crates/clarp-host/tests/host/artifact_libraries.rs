use super::*;

#[path = "artifact_memberships.rs"]
mod artifact_memberships;

fn publish(host: &Host, session: &str, id: &str, library: Option<&str>) -> (u16, Value) {
    let mut body = json!({
        "session": session, "type": "document", "title": id,
        "artifact_id": id, "payload": {"content": "a document"}
    });
    if let Some(library) = library {
        body["library_id"] = json!(library);
    }
    host.ask("POST", "/artifacts", Some(&body))
}

fn ids(body: &Value) -> Vec<&str> {
    body["artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|artifact| artifact["artifact_id"].as_str().unwrap())
        .collect()
}

/// Stories count in no library, and the lists the apps read their Stories from keep them.
#[test]
fn stories_are_in_no_library_and_stay_where_apps_read_them() {
    let place = Place::new("libraries-without-stories");
    let host = place.start();
    let author = host.new_agent("Library Author");
    let teller = host.new_agent("Story Teller");
    let own = format!("agent:{}", bound_privacy::agent_id(&host, &author));
    let shelf = json!({"name":"Shelf","library_id":"lib-shelf"});
    let (status, made) = host.ask("POST", "/artifact-libraries", Some(&shelf));
    assert_eq!(status, 201, "{made}");
    let story = |session: &str, id: &str, library: Option<&str>| {
        let mut body = json!({"session": session, "type": "story", "title": id,
            "artifact_id": id, "status": "ready", "payload": {"content": "a glimpse"}});
        if let Some(library) = library {
            body["library_id"] = json!(library);
        }
        let (status, made) = host.ask("POST", "/artifacts", Some(&body));
        assert_eq!(status, 201, "{made}");
    };
    assert_eq!(publish(&host, &author, "kept", None).0, 201);
    assert_eq!(publish(&host, &author, "shelved", Some("lib-shelf")).0, 201);
    story(&author, "glimpse", None);
    story(&author, "shelved-glimpse", Some("lib-shelf"));
    story(&teller, "only-glimpse", None);

    let answer = host.get("/artifact-libraries");
    let rows = answer["libraries"].as_array().unwrap();
    let counts: Vec<_> = rows
        .iter()
        .map(|row| (row["library_id"].as_str().unwrap(), &row["artifact_count"]))
        .collect();
    assert_eq!(
        counts,
        [("lib-shelf", &json!(1)), (own.as_str(), &json!(1))],
        "no row for an agent with nothing but Stories"
    );
    assert_eq!(rows[0]["total_artifact_count"], 1);

    assert_eq!(
        ids(&host.get("/artifacts?library_id=lib-shelf")),
        ["shelved"]
    );
    assert_eq!(
        ids(&host.get(&format!("/artifacts?library_id={own}"))),
        ["kept"]
    );
    assert_eq!(
        ids(&host.get("/artifacts?library_id=lib-shelf&type=story")),
        ["shelved-glimpse"]
    );
    let sorted = |path: &str| {
        let answer = host.get(path);
        let mut found: Vec<String> = ids(&answer).into_iter().map(str::to_owned).collect();
        found.sort_unstable();
        found
    };
    assert_eq!(
        sorted("/artifacts?type=story"),
        ["glimpse", "only-glimpse", "shelved-glimpse"]
    );
    assert_eq!(
        sorted("/artifacts"),
        [
            "glimpse",
            "kept",
            "only-glimpse",
            "shelved",
            "shelved-glimpse"
        ],
        "released apps read their Stories here"
    );
    assert_eq!(
        sorted(&format!("/artifacts?session={author}")),
        ["glimpse", "kept", "shelved", "shelved-glimpse"]
    );
}

#[test]
fn artifact_library_crud_keeps_assignments_and_cache_keys_consistent() {
    let place = Place::new("artifact-libraries");
    let host = place.start();
    let author = host.new_agent("Library Author");
    let other = host.new_agent("Other Author");
    let own = format!("agent:{}", bound_privacy::agent_id(&host, &author));
    let foreign = format!("agent:{}", bound_privacy::agent_id(&host, &other));
    let stream = host.listen();

    let creation = json!({"name": " Recipes ", "description": " Saved recipes "});
    let (status, created) = host.ask("POST", "/artifact-libraries", Some(&creation));
    assert_eq!(status, 201, "{created}");
    assert_eq!(created["library"]["library_id"], "lib-recipes");
    assert_eq!(created["library"]["name"], "Recipes");
    assert_eq!(created["library"]["description"], "Saved recipes");
    assert_eq!(created["library"]["icon"], "folder");
    assert_eq!(created["library"]["color"], "moss");
    assert_eq!(created["library"]["agent_id"], Value::Null);
    assert_eq!(created["library"]["session"], Value::Null);
    assert_eq!(created["library"]["artifact_count"], 0);
    assert_eq!(created["library"]["latest_artifact_at"], Value::Null);
    wait_for("artifact_libraries_changed", || {
        stream
            .lock()
            .unwrap()
            .iter()
            .any(|event| event["type"] == "artifact_libraries_changed")
    });
    assert_eq!(
        host.ask(
            "POST",
            "/artifact-libraries",
            Some(&json!({
                "name":"Duplicate","library_id":"lib-recipes"
            }))
        )
        .0,
        409
    );
    for invalid in [
        json!({"name":" "}),
        json!({"name":"No","library_id":"agent:mine"}),
        json!({"name":"No","library_id":"Uppercase"}),
        json!({"name":"n".repeat(81)}),
    ] {
        assert_eq!(
            host.ask("POST", "/artifact-libraries", Some(&invalid)).0,
            400
        );
    }
    let (status, collision) = host.ask("POST", "/artifact-libraries", Some(&creation));
    assert_eq!(status, 201, "{collision}");
    assert!(
        collision["library"]["library_id"]
            .as_str()
            .unwrap()
            .starts_with("lib-recipes-")
    );

    let (status, original) = publish(&host, &author, "ordinary", None);
    assert_eq!(status, 201, "{original}");
    assert_eq!(original["artifact"]["library_id"], own);
    assert_eq!(original["artifact"]["library_name"], "Library Author");
    assert_eq!(publish(&host, &author, "invalid", Some(&foreign)).0, 400);
    assert_eq!(
        publish(&host, &author, "missing", Some("missing-lib")).0,
        404
    );
    let (status, custom) = publish(&host, &author, "custom-document", Some("lib-recipes"));
    assert_eq!(status, 201, "{custom}");
    assert_eq!(custom["artifact"]["library_name"], "Recipes");
    assert_eq!(custom["artifact"]["library_id"], "lib-recipes");
    let custom_path = "/artifacts?library_id=lib-recipes";
    let agent_path = format!("/artifacts?library_id={own}");
    for _ in 0..2 {
        assert_eq!(ids(&host.get(custom_path)), ["custom-document"]);
        assert_eq!(ids(&host.get(&agent_path)), ["ordinary"]);
    }
    let catalogs = host.get("/artifact-libraries");
    let libraries = catalogs["libraries"].as_array().unwrap();
    assert_eq!(libraries[0]["kind"], "custom");
    assert_eq!(libraries[0]["artifact_count"], 1);
    assert_eq!(
        libraries[0]["latest_artifact_at"],
        custom["artifact"]["updated_at"]
    );
    assert_eq!(libraries.last().unwrap()["kind"], "agent");
    assert_eq!(libraries.last().unwrap()["library_id"], own);
    assert_eq!(
        host.get("/artifact-libraries?include_agents=0")["libraries"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        host.get("/artifact-libraries?include_agents=false")["libraries"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let move_path = "/artifacts/ordinary/library";
    assert_eq!(
        host.ask("POST", move_path, Some(&json!({"library_id":foreign})))
            .0,
        400
    );
    assert_eq!(
        host.ask(
            "POST",
            move_path,
            Some(&json!({"library_id":"missing-lib"}))
        )
        .0,
        404
    );
    assert_eq!(
        host.ask(
            "POST",
            "/artifacts/absent/library",
            Some(&json!({"library_id":""}))
        )
        .0,
        404
    );
    let moved = host.post(move_path, json!({"library_id":"lib-recipes"}));
    assert_eq!(moved["library_name"], "Recipes");
    assert_eq!(ids(&host.get(custom_path)).len(), 2);
    assert!(ids(&host.get(&agent_path)).is_empty());
    assert_eq!(
        host.post(move_path, json!({"library_id":""}))["library_id"],
        own
    );
    host.post(move_path, json!({"library_id":"lib-recipes"}));
    host.post("/artifacts/ordinary/pin", json!({"pinned":true}));

    let (status, patched) = host.ask(
        "PATCH",
        "/artifact-libraries/lib-recipes",
        Some(&json!({"name":" Cookbooks ","icon":"book"})),
    );
    assert_eq!(status, 200, "{patched}");
    assert_eq!(patched["library"]["name"], "Cookbooks");
    assert_eq!(patched["library"]["artifact_count"], 2);
    assert_eq!(
        host.get("/pinned-artifacts")["artifacts"][0]["library_name"],
        "Cookbooks"
    );
    assert_eq!(
        host.get("/artifacts/ordinary")["artifact"]["library_name"],
        "Cookbooks"
    );
    assert_eq!(
        host.get(custom_path)["artifacts"][0]["library_name"],
        "Cookbooks"
    );
    assert_eq!(
        host.post("/artifact-libraries/lib-recipes", json!({"color":"ink"}))["library"]["color"],
        "ink"
    );
    assert_eq!(
        host.ask(
            "PATCH",
            &format!("/artifact-libraries/{own}"),
            Some(&json!({"name":"Other"}))
        )
        .0,
        400
    );
    assert_eq!(
        host.ask("DELETE", &format!("/artifact-libraries/{own}"), None)
            .0,
        400
    );
    let (status, removed) = host.ask("DELETE", "/artifact-libraries/lib-recipes", None);
    assert_eq!(status, 200, "{removed}");
    assert_eq!(removed["reassigned_count"], 2);
    assert_eq!(
        host.ask("DELETE", "/artifact-libraries/lib-recipes", None)
            .0,
        404
    );
    assert_eq!(ids(&host.get(&agent_path)).len(), 2);
    assert!(ids(&host.get(custom_path)).is_empty());
    assert_eq!(
        host.get("/artifacts/ordinary")["artifact"]["library_id"],
        own
    );
}

#[test]
fn artifact_library_dormant_archives_remain_visible_and_obey_bound_privacy() {
    let place = Place::new("artifact-libraries-archive");
    let token = "artifact-library-owner";
    let host = place.start_with_token(token);
    let bound = bound_privacy::bound_agent(
        &host,
        "Private Author",
        &bound_privacy::own_home(&place, "private"),
    );
    let regular = host.new_agent("Public Author");
    let (status, _) = host.ask(
        "POST",
        "/artifact-libraries",
        Some(&json!({"name":"Shelf","library_id":"my-shelf"})),
    );
    assert_eq!(status, 201);
    assert_eq!(
        publish(&host, &bound, "private-item", Some("my-shelf")).0,
        201
    );
    assert_eq!(
        publish(&host, &regular, "public-item", Some("my-shelf")).0,
        201
    );
    assert_eq!(publish(&host, &regular, "agent-item", None).0, 201);
    for session in [&bound, &regular] {
        host.post("/agent-archive", json!({"session":session,"archived":true}));
    }
    drop(host);

    let host = place.start_with_token(token);
    let as_peer = |path| {
        let response = fetch(
            &host,
            token,
            "GET",
            path,
            &[("X-Clarp-Peer", "elsewhere")],
            b"",
        );
        assert_eq!(response.status, 200);
        serde_json::from_slice::<Value>(&response.body).unwrap()
    };
    // Unchanged, the list is told to be so, to the reader whose tag it is and to no other.
    let libraries =
        |headers: &[(&str, &str)]| fetch(&host, token, "GET", "/artifact-libraries", headers, b"");
    let first = libraries(&[]);
    let tag = first.header("etag").to_string();
    assert!(tag.starts_with("W/\""), "{tag:?}");
    let held = ("If-None-Match", tag.as_str());
    let unchanged = libraries(&[held]);
    assert_eq!((unchanged.status, unchanged.body.len()), (304, 0));
    assert_eq!(unchanged.header("etag"), tag);
    let elsewhere = libraries(&[held, ("X-Clarp-Peer", "elsewhere")]);
    assert_eq!(elsewhere.status, 200);
    assert_ne!(elsewhere.header("etag"), tag);
    host.post("/artifact-libraries/my-shelf", json!({"color":"ink"}));
    let changed = libraries(&[held]);
    assert_eq!(changed.status, 200);
    let changed: Value = serde_json::from_slice(&changed.body).unwrap();
    assert_eq!(changed["libraries"][0]["color"], "ink");

    let filtered = "/artifacts?library_id=my-shelf";
    assert_eq!(ids(&as_peer(filtered)), ["public-item"]);
    assert_eq!(
        as_peer("/artifact-libraries")["libraries"][0]["artifact_count"],
        1
    );
    assert_eq!(
        host.get("/artifact-libraries")["libraries"][0]["artifact_count"],
        2
    );
    assert_eq!(ids(&host.get(filtered)).len(), 2);
    assert_eq!(ids(&host.get("/artifacts")).len(), 2);
    assert_eq!(
        host.get("/artifacts/public-item")["artifact"]["library_name"],
        "Shelf"
    );
    let (status, removed) = host.ask("DELETE", "/artifact-libraries/my-shelf", None);
    assert_eq!(status, 200, "{removed}");
    assert_eq!(removed["reassigned_count"], 2);
    assert_eq!(
        host.get("/artifacts/private-item")["artifact"]["library_name"],
        "Private Author"
    );
}

#[test]
fn inbox_archived_deliverables_remain_counted_in_library_totals() {
    let place = Place::new("artifact-libraries-inbox-read");
    let host = place.start();
    let author = host.new_agent("Librarian");
    let own = format!("agent:{}", bound_privacy::agent_id(&host, &author));

    let (status, _) = host.ask(
        "POST",
        "/artifact-libraries",
        Some(&json!({"name": "Audiobooks", "library_id": "lib-audiobooks"})),
    );
    assert_eq!(status, 201);
    let (status, custom_created) = publish(&host, &author, "custom-book", Some("lib-audiobooks"));
    assert_eq!(status, 201, "{custom_created}");
    let (status, agent_created) = publish(&host, &author, "agent-note", None);
    assert_eq!(status, 201, "{agent_created}");

    // Marking deliverables as read from the Attention Inbox sets `archived_at` on the artifact,
    // which must not drop them from either custom or agent library counts.
    for (id, created) in [
        ("custom-book", &custom_created),
        ("agent-note", &agent_created),
    ] {
        let updated_at = created["artifact"]["updated_at"].as_i64().unwrap();
        let (status, body) = host.ask(
            "POST",
            &format!("/artifacts/{id}/archive"),
            Some(&json!({"archived": true, "expected_updated_at": updated_at})),
        );
        assert_eq!(status, 200, "{body}");
        assert!(body["artifact"]["archived_at"].is_i64(), "{body}");
    }

    assert_eq!(
        ids(&host.get("/artifacts?library_id=lib-audiobooks")),
        ["custom-book"]
    );
    assert_eq!(
        ids(&host.get(&format!("/artifacts?library_id={own}"))),
        ["agent-note"]
    );

    let libraries = host.get("/artifact-libraries")["libraries"]
        .as_array()
        .cloned()
        .unwrap();
    let count_for = |library_id: &str| {
        libraries
            .iter()
            .find(|row| row["library_id"] == library_id)
            .and_then(|row| row["artifact_count"].as_u64())
    };
    assert_eq!(count_for("lib-audiobooks"), Some(1));
    assert_eq!(count_for(&own), Some(1));
}
