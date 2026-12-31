//! The rows of `GET /agents/snapshot` are kept from one reading to the next, and one is made
//! again only when something it says has changed. After any change every row must still be the
//! one `GET /agents/{session}` makes with nothing kept, in every form of the list. A debug
//! build of the Host also holds each kept row against a new one as it uses it.

use super::*;

const EVERY: &str = "/agents/snapshot";
const ACTIVE: &str = "/agents/snapshot?include_archived=0";

fn rows(answer: &Value) -> Vec<Value> {
    answer["agents"].as_array().unwrap().clone()
}

fn row(host: &Host, session: &str) -> Value {
    let mut rows = rows(&host.get(EVERY)).into_iter();
    rows.find(|row| row["session"] == session).unwrap()
}

/// Reads the list in all its forms, the short one first so that the rows it leaves out are
/// older, and holds every row against the one made alone.
fn assert_rows_are_as_made_alone(host: &Host, limited: &str, after: &str) {
    let settled = || {
        let active = rows(&host.get(ACTIVE));
        let every = rows(&host.get(EVERY));
        let fewer = every.iter().filter(|row| row["archived_at"].is_null());
        let alone = every.iter().map(|row| {
            let session = row["session"].as_str().unwrap();
            host.get(&format!("/agents/{session}"))
        });
        let mut theirs = every.clone();
        for row in &mut theirs {
            row["cwd"] = json!("");
        }
        let (status, seen) = host.ask_as(limited, "GET", EVERY, None);
        assert_eq!(status, 200, "{seen}");
        // An agent may move on its own between two readings: then they are read again.
        active.iter().eq(fewer) && alone.eq(every.iter().cloned()) && rows(&seen) == theirs
    };
    wait_for(&format!("the rows as made alone, after {after}"), settled);
}

#[test]
fn a_kept_row_is_the_row_made_anew_after_every_change() {
    let place = Place::new("snapshot-rows");
    let host = place.start_with_token("the-administrators-token");
    let (limited, _) = pair(&host, "Phone", "limited");
    let [ada, ben, cyd] = ["Ada", "Ben", "Cyd"].map(|name| host.new_agent(name));
    for (n, session) in [&ada, &ben, &cyd].into_iter().enumerate() {
        host.send(session, "hello", &format!("first-{n}"));
        wait_for("the first turn", || host.state(session) == "done");
    }
    let helper = host.post(
        "/agents",
        json!({ "name": "Slice", "backend": "scripted", "role": "helper", "parent": ada }),
    );
    let helper = helper["session"].as_str().unwrap().to_owned();
    assert_rows_are_as_made_alone(&host, &limited, "the first turns");

    let far = 4_102_444_800_000_i64;
    let changes = [
        ("/agent-mute", json!({ "session": ben, "muted": true })),
        ("/agent-rename", json!({ "session": ben, "name": "Bea" })),
        (
            "/agent-snooze",
            json!({ "session": cyd, "snoozed_until": far }),
        ),
        (
            "/agent-llm",
            json!({ "session": cyd, "model": "another-model" }),
        ),
        (
            "/coordination-settings",
            json!({ "coordination_visibility": "show" }),
        ),
        (
            "/agent-coordination",
            json!({ "session": ada, "visibility": "hide" }),
        ),
        (
            "/agent-helper-state",
            json!({ "session": helper, "state": "done" }),
        ),
        (
            "/agent-archive",
            json!({ "session": ben, "archived": true }),
        ),
        // Changed while it is left out of the short list, and then taken back into it.
        ("/agent-rename", json!({ "session": ben, "name": "Bo" })),
        (
            "/agent-archive",
            json!({ "session": ben, "archived": false }),
        ),
        ("/chat-read", json!({ "session": ada })),
    ];
    for (path, change) in changes {
        let tag = |path: &str| {
            let answered = fetch(&host, &host.token, "GET", path, &[], b"");
            answered.header("etag").to_string()
        };
        let before = tag(EVERY);
        host.post(path, change);
        assert_rows_are_as_made_alone(&host, &limited, path);
        // Reading a chat that has been read moves nothing.
        assert!(path == "/chat-read" || tag(EVERY) != before, "{path}");
    }
    assert_eq!(row(&host, &ben)["persona"], "Bo");
    assert_eq!(row(&host, &cyd)["model"], "another-model");
    assert_eq!(row(&host, &helper)["helper_state"], "done");

    // One question more for Cyd, and one turn more of Ada.
    let asked = json!({ "session": cyd, "question": "Should we ship?" });
    let (status, asked) = host.ask("POST", "/decisions", Some(&asked));
    assert_eq!(status, 201, "{asked}");
    assert_rows_are_as_made_alone(&host, &limited, "a question");
    assert_eq!(
        row(&host, &cyd)["pending_decision_ids"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    host.send(&ada, "and again", "second");
    wait_for("the second turn", || {
        let ada = row(&host, &ada);
        ada["latest_state"] == "done" && ada.to_string().contains("and again")
    });
    assert_rows_are_as_made_alone(&host, &limited, "a turn");
}

#[test]
fn a_list_after_a_revision_has_the_one_row_that_changed() {
    let place = Place::new("snapshot-rows-after");
    let host = place.start_with("", &[]);
    let [ada, ben] = ["Ada", "Ben"].map(|name| host.new_agent(name));
    let since = |revision: &Value| host.get(&format!("{EVERY}?after_revision={revision}"));
    let first = since(&json!(0));
    assert_eq!(first["full"], true, "{first}");
    assert_eq!(rows(&first), rows(&host.get(EVERY)));

    // Its creation may still be settling.
    let mut quiet = first;
    wait_for("a reading with no row", || {
        quiet = since(&quiet["revision"]);
        rows(&quiet).is_empty()
    });
    host.post("/agent-mute", json!({ "session": ben, "muted": true }));
    let muted = since(&quiet["revision"]);
    assert_eq!(muted["delta"], true, "{muted}");
    assert_eq!(rows(&muted), [row(&host, &ben)]);
    host.post(
        "/agent-archive",
        json!({ "session": ada, "archived": true }),
    );
    let away = since(&muted["revision"]);
    assert!(rows(&away).contains(&row(&host, &ada)), "{away}");
    // The first reading's row of Ben is older than what this client holds now.
    assert!(!rows(&away).contains(&row(&host, &ben)), "{away}");
}
