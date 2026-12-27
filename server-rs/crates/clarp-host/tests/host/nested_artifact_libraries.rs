//! Libraries inside libraries (feature `nested_artifact_libraries`).

use super::*;

const LIBRARIES: &str = "/artifact-libraries";

fn publish(host: &Host, session: &str, id: &str, library: &str) {
    let body = json!({
        "session": session, "type": "document", "title": id, "artifact_id": id,
        "library_id": library, "payload": {"content": "a document"}
    });
    let (status, answer) = host.ask("POST", "/artifacts", Some(&body));
    assert_eq!(status, 201, "{answer}");
}

/// Makes a library with this id, in the one named.
fn create(host: &Host, id: &str, parent: Value) -> (u16, Value) {
    let body = json!({"name": id, "library_id": id, "parent_library_id": parent});
    host.ask("POST", LIBRARIES, Some(&body))
}

fn patch(host: &Host, id: &str, fields: Value) -> (u16, Value) {
    host.ask("PATCH", &format!("{LIBRARIES}/{id}"), Some(&fields))
}

fn row(host: &Host, id: &str) -> Value {
    let list = host.get(LIBRARIES);
    let rows = list["libraries"].as_array().unwrap();
    rows.iter()
        .find(|row| row["library_id"] == id)
        .unwrap_or_else(|| panic!("no {id} in {list}"))
        .clone()
}

/// The place and the counts of a library in the list.
fn stands(host: &Host, id: &str) -> Value {
    let row = row(host, id);
    json!([
        row.get("parent_library_id"),
        row["depth"],
        row["child_library_count"],
        row["descendant_library_count"],
        row["artifact_count"],
        row["total_artifact_count"]
    ])
}

/// The artifacts a query lists, by name.
fn ids(host: &Host, query: &str) -> Vec<String> {
    let mut found: Vec<String> = host.get(&format!("/artifacts?{query}"))["artifacts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|artifact| artifact["artifact_id"].as_str().unwrap().to_owned())
        .collect();
    found.sort();
    found
}

/// Four libraries in one another, with an artifact in the first, the second and the last.
fn shelves(host: &Host, session: &str) {
    for (id, parent) in [
        ("top", Value::Null),
        ("child", json!("top")),
        ("grandchild", json!("child")),
        ("great", json!("grandchild")),
    ] {
        let (status, answer) = create(host, id, parent);
        assert_eq!(status, 201, "{answer}");
    }
    for (id, library) in [("a", "top"), ("b", "child"), ("c", "great")] {
        publish(host, session, id, library);
    }
}

#[test]
fn libraries_nest_move_and_come_back_to_the_top() {
    let place = Place::new("nested-libraries");
    let host = place.start();
    let info = host.get("/server-info");
    assert_eq!(
        info["contract"]["features"]["nested_artifact_libraries"],
        316
    );
    let author = host.new_agent("Librarian");
    // Open before the first library is made, so that every change is heard once.
    let heard = host.listen();
    wait_for("the stream to be open", || {
        !heard.lock().unwrap().is_empty()
    });
    let changes = || {
        let heard = heard.lock().unwrap();
        heard
            .iter()
            .filter(|event| event["type"] == "artifact_libraries_changed")
            .count()
    };
    shelves(&host, &author);
    wait_for("the four libraries to be told", || changes() == 4);
    assert_eq!(stands(&host, "top"), json!([null, 0, 1, 3, 1, 3]));
    assert_eq!(stands(&host, "child"), json!(["top", 1, 1, 2, 1, 2]));
    assert_eq!(stands(&host, "great"), json!(["grandchild", 3, 0, 0, 1, 1]));
    assert!(row(&host, "top").get("parent_library_id").is_none());

    let (all, own) = (
        "library_id=top&include_sublibraries=true",
        "library_id=top&include_sublibraries=false",
    );
    // Asked twice and in turns: each answer is kept under its own key.
    for _ in 0..2 {
        assert_eq!(ids(&host, "library_id=top"), ["a"]);
        assert_eq!(ids(&host, all), ["a", "b", "c"]);
        assert_eq!(ids(&host, own), ["a"]);
    }
    assert_eq!(
        host.ask(
            "GET",
            "/artifacts?library_id=top&include_sublibraries=maybe",
            None
        )
        .0,
        400
    );

    // A move takes what is below along, and every list says so at once.
    let (status, answer) = patch(&host, "grandchild", json!({"parent_library_id": null}));
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["library"]["depth"], 0);
    assert_eq!(answer["library"]["total_artifact_count"], 1);
    assert!(answer["library"].get("parent_library_id").is_none());
    wait_for("the change to be told", || changes() == 5);
    assert_eq!(ids(&host, all), ["a", "b"]);
    assert_eq!(stands(&host, "top"), json!([null, 0, 1, 1, 1, 2]));
    assert_eq!(stands(&host, "great"), json!(["grandchild", 1, 0, 0, 1, 1]));
    let (status, answer) = patch(&host, "grandchild", json!({"parent_library_id": "top"}));
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["library"]["parent_library_id"], "top");
    assert_eq!(ids(&host, all), ["a", "b", "c"]);
    publish(&host, &author, "d", "great");
    assert_eq!(ids(&host, all), ["a", "b", "c", "d"]);
    assert_eq!(row(&host, "top")["total_artifact_count"], 4);

    // A field left out changes nothing; an empty text is the top, as null is.
    let (_, answer) = patch(&host, "grandchild", json!({"color": "ink"}));
    assert_eq!(answer["library"]["parent_library_id"], "top");
    let (_, answer) = patch(&host, "grandchild", json!({"parent_library_id": ""}));
    assert_eq!(answer["library"]["depth"], 0);

    host.kill();
    let host = place.start();
    assert_eq!(stands(&host, "child"), json!(["top", 1, 0, 0, 1, 1]));
    assert_eq!(stands(&host, "great"), json!(["grandchild", 1, 0, 0, 2, 2]));
}

#[test]
fn a_library_goes_only_where_it_can_stand() {
    let place = Place::new("nested-libraries-refused");
    let host = place.start();
    let author = host.new_agent("Librarian");
    shelves(&host, &author);
    let own = format!("agent:{}", bound_privacy::agent_id(&host, &author));
    let circle = "library cannot be nested inside itself or a sub-library";
    for (id, parent, says) in [
        ("top", "top", circle),
        ("top", "child", circle),
        ("top", "great", circle),
        ("top", "nowhere", "parent library not found"),
        ("top", own.as_str(), "must be a custom library"),
    ] {
        let (status, answer) = patch(&host, id, json!({"parent_library_id": parent}));
        assert_eq!(status, 400, "{id} in {parent}: {answer}");
        let said = answer["error"].as_str().unwrap();
        assert!(said.contains(says), "{said}");
    }
    for parent in ["nowhere", own.as_str()] {
        assert_eq!(create(&host, "new", json!(parent)).0, 400);
    }
    let (status, _) = patch(&host, &own, json!({"parent_library_id": "top"}));
    assert_eq!(status, 400);
    assert_eq!(stands(&host, "top"), json!([null, 0, 1, 3, 1, 3]));

    // Ten in one another is the most, whether one is made at the bottom or many are moved there.
    let mut parent = Value::Null;
    for level in 0..10 {
        let id = format!("level-{level}");
        assert_eq!(create(&host, &id, parent).0, 201);
        parent = json!(id);
    }
    assert_eq!(row(&host, "level-9")["depth"], 9);
    let (status, answer) = create(&host, "too-deep", parent);
    assert_eq!(status, 400, "{answer}");
    assert!(answer["error"].as_str().unwrap().contains("10"), "{answer}");
    let under = |level: u32| json!({"parent_library_id": format!("level-{level}")});
    assert_eq!(patch(&host, "top", under(6)).0, 400);
    assert_eq!(patch(&host, "top", under(5)).0, 200);
    assert_eq!(row(&host, "great")["depth"], 9);
}

#[test]
fn a_library_that_is_deleted_leaves_the_ones_in_it() {
    let place = Place::new("nested-libraries-deleted");
    let host = place.start();
    let author = host.new_agent("Librarian");
    let own = format!("agent:{}", bound_privacy::agent_id(&host, &author));
    shelves(&host, &author);
    let delete = |id: &str| {
        let (status, answer) = host.ask("DELETE", &format!("{LIBRARIES}/{id}"), None);
        assert_eq!(status, 200, "{answer}");
        answer
    };
    let gone = delete("child");
    assert_eq!(gone["promoted_library_ids"], json!(["grandchild"]));
    assert_eq!(gone["reassigned_count"], 1);
    assert_eq!(stands(&host, "grandchild"), json!(["top", 1, 1, 1, 0, 1]));
    assert_eq!(stands(&host, "top"), json!([null, 0, 1, 2, 1, 2]));
    assert_eq!(
        ids(&host, "library_id=top&include_sublibraries=1"),
        ["a", "c"]
    );
    assert_eq!(ids(&host, &format!("library_id={own}")), ["b"]);

    // From the top, what was in it stands at the top.
    let gone = delete("top");
    assert_eq!(gone["promoted_library_ids"], json!(["grandchild"]));
    assert_eq!(stands(&host, "grandchild"), json!([null, 0, 1, 1, 0, 1]));
    assert_eq!(delete("great")["promoted_library_ids"], json!([]));
    assert_eq!(ids(&host, &format!("library_id={own}")), ["a", "b", "c"]);
}

#[test]
fn what_an_archived_agent_left_in_a_sublibrary_is_listed_and_counted() {
    let place = Place::new("nested-libraries-archived");
    let host = place.start();
    let author = host.new_agent("Librarian");
    shelves(&host, &author);
    host.post(
        "/agent-archive",
        json!({"session": author, "archived": true}),
    );
    host.kill();
    // The list is the first thing asked: the archived agent's books are not open yet.
    let host = place.start();
    assert_eq!(
        ids(&host, "library_id=child&include_sublibraries=true"),
        ["b", "c"]
    );
    host.kill();
    let host = place.start();
    let (status, answer) = patch(&host, "child", json!({"color": "ink"}));
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer["library"]["total_artifact_count"], 2);
}
