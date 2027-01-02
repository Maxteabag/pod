//! What an organization keeps when this server takes over from an earlier one. The database in
//! `fixtures/before-people.sql` was written by the version before member profiles, for an
//! organization in which everybody is made up.
use org_core::{sha256_hex, verify_audit_chain};
use people::{rows, Disk, Org, Person};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::collections::BTreeSet;

#[path = "people/org.rs"]
mod people;

const BEFORE: &str = include_str!("fixtures/before-people.sql");

/// Fills an empty database with what the earlier version had written.
fn fill(conn: &Connection) {
    // A table may come before the one it refers to.
    conn.execute_batch("PRAGMA foreign_keys = OFF").unwrap();
    conn.execute_batch(BEFORE).unwrap();
}

/// The only file that anybody had sent.
const FILE: &str = "Ship it on Friday\n";

fn before() -> Disk {
    let disk = Disk::new();
    fill(&Connection::open(disk.0.join("org.db")).unwrap());
    let hash = sha256_hex(FILE.as_bytes());
    let dir = disk.0.join("media").join(&hash[..2]);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(hash), FILE).unwrap();
    disk
}

/// Somebody who was signed in before. Their tokens are known words.
fn signed_in(org: &Org, name: &str) -> Person {
    let mail = name.trim_end_matches("-desktop");
    let id = org.look(&format!(
        "SELECT id FROM users WHERE email = '{mail}@example.test'"
    ));
    Person {
        id: people::text(&id),
        token: format!("token-{name}"),
        ..Person::nobody()
    }
}

/// Everybody has the app that says what it is.
fn with_apps(disk: &Disk) -> Org {
    let org = disk.open();
    org.sql("UPDATE devices SET kind = 'app'");
    org
}

/// The one room of the earlier database that is called this.
fn room(org: &Org, name: &str) -> String {
    let id = org.look(&format!("SELECT id FROM rooms WHERE name = '{name}'"));
    people::text(&id)
}

fn artifact(org: &Org, title: &str) -> String {
    let id = org.look(&format!("SELECT id FROM artifacts WHERE title = '{title}'"));
    format!("/v1/artifacts/{}", people::text(&id))
}

fn devices(answer: &Value) -> Vec<Value> {
    let devices = answer["devices"].as_array().unwrap().iter();
    let told = devices.map(|d| json!([d["name"], d["kind"], d["private_from_ms"]]));
    told.collect()
}

#[tokio::test]
async fn an_organization_from_before_keeps_everything_however_often_it_is_opened() {
    let old = Connection::open_in_memory().unwrap();
    fill(&old);
    let kept = rows(&old, &old);
    assert!(kept.len() > 100, "{}", kept.len());
    let disk = before();
    let pair = room(&disk.open(), "Pair in a group");
    let scope = format!("scope='room:{pair}'");
    let source = format!("source_room_id='{pair}'");
    // A direct message belongs to no group, and what was made in one is seen there alone. Agents may
    // answer each other more often than was usual.
    let kept = kept.into_iter().map(|row| match row.split(':').next() {
        Some("rooms") => {
            let row = row.replace("max_hops=2", "max_hops=20");
            if row.contains("kind='dm'") {
                row.replace("group_slug='engineering'", "group_slug=NULL")
            } else {
                row
            }
        }
        Some("artifacts") if row.contains(&source) => row.replace("scope='org'", &scope),
        _ => row,
    });
    let kept: BTreeSet<_> = kept.collect();
    for time in 1..=2 {
        let org = disk.open();
        let now = org.state.db.with_conn(|conn| {
            assert!(matches!(verify_audit_chain(conn)?, (true, 34..)));
            Ok(rows(conn, &old))
        });
        let lost: Vec<_> = kept.difference(&now.unwrap()).cloned().collect();
        assert!(lost.is_empty(), "opened {time} times: {lost:#?}");
    }
}

#[tokio::test]
async fn a_room_keeps_the_number_of_answers_that_somebody_chose_for_it() {
    let disk = before();
    let org = disk.open();
    let alice = signed_in(&org, "alice");
    let quiet = json!({"name":"Quiet","max_hops":2});
    let quiet = org.post("/v1/rooms", &alice, quiet).await.is(201)["room_id"].clone();
    drop(org);
    let org = disk.open();
    let told = org.look(&format!(
        "SELECT max_hops FROM rooms WHERE id = '{}'",
        people::text(&quiet)
    ));
    assert_eq!(told, 2);
}

#[tokio::test]
async fn a_device_that_an_administrator_let_in_before_waits_until_its_member_allows_it() {
    let disk = before();
    let org = disk.open();
    let phone = signed_in(&org, "frank");
    let told = org.get(people::DEVICES, &phone).await;
    // None of the apps from before has said what it is, and only one of them waits.
    let waiting = json!(["frank desktop", "unknown", null]);
    let told_before = [json!(["frank phone", "unknown", 0]), waiting];
    assert_eq!(devices(&told), told_before);
    let own = org.get(people::DEVICES, &signed_in(&org, "alice")).await;
    assert_eq!(devices(&own), [json!(["alice phone", "unknown", 0])]);

    org.sql("UPDATE devices SET kind = 'app' WHERE name = 'frank phone'");
    let desktop = Person {
        device: people::text(&told["devices"][1]["device_id"]),
        ..Person::nobody()
    };
    org.approve(&phone, &desktop).await.is(200);
    let again = disk.open();
    let told = again.get(people::DEVICES, &phone).await;
    assert_eq!(devices(&told)[1], json!(["frank desktop", "unknown", 0]));
}

#[tokio::test]
async fn the_newest_room_of_two_members_from_before_is_theirs() {
    let disk = before();
    let org = with_apps(&disk);
    let who = |name: &str| signed_in(&org, name);
    let (alice, bob, carol, frank) = (who("alice"), who("bob"), who("carol"), who("frank"));
    let theirs = room(&org, "Pair in a group");
    for (one, other, name) in [
        (&alice, &bob, "Pair in a group"),
        (&bob, &alice, "Pair in a group"),
        (&frank, &carol, "With an administrator"),
    ] {
        let opened = org.post("/v1/dms", one, json!({"user_id":other.id})).await;
        assert_eq!(opened.is(200)["room_id"], room(&org, name));
    }
    let said = json!({"body":"we go on here"});
    let path = format!("/v1/rooms/{theirs}/messages");
    org.post(&path, &bob, said).await.is(201);
    // Neither the group that it was in nor the administrator gets in any more.
    let history = format!("/v1/rooms/{theirs}/history");
    let read = org.read(&history, &carol).await;
    read.refused(403, "room_forbidden");
    // Opened once more, it is not looked for again.
    let again = disk.open();
    let opened = again
        .post("/v1/dms", &alice, json!({"user_id":bob.id}))
        .await;
    assert_eq!(opened.is(200)["room_id"], theirs.as_str());
}

#[tokio::test]
async fn any_other_direct_room_from_before_can_be_read_by_those_in_it_and_no_more() {
    let disk = before();
    let org = with_apps(&disk);
    for (name, inside, outside) in [
        (
            "First pair",
            vec!["alice", "bob"],
            vec!["carol", "frank", "dave"],
        ),
        (
            "Three of them",
            vec!["alice", "bob", "carol"],
            vec!["frank", "dave"],
        ),
        ("With a guest", vec!["alice", "dave"], vec!["bob", "carol"]),
        (
            "With somebody who left",
            vec!["bob"],
            vec!["alice", "carol"],
        ),
        ("Alone", vec!["alice"], vec!["bob", "carol"]),
    ] {
        let id = room(&org, name);
        let path = format!("/v1/rooms/{id}");
        let said = json!({"body":"one more"});
        for person in inside {
            let person = signed_in(&org, person);
            let history = org.get(&format!("{path}/history"), &person).await;
            assert!(history["messages"].is_array());
            let posted = org
                .post(&format!("{path}/messages"), &person, said.clone())
                .await;
            posted.refused(409, "room_read_only");
        }
        for person in outside {
            let person = signed_in(&org, person);
            let read = org.read(&format!("{path}/history"), &person).await;
            read.refused(403, "room_forbidden");
        }
        let frank = signed_in(&org, "frank").id;
        let added = format!("INSERT OR IGNORE INTO room_members VALUES ('{id}', '{frank}', 0)");
        assert!(org.refuses(&added).contains("dm_members_fixed"), "{name}");
    }
}

/// A room from before that is not between two people is in no list, and so nobody in it would be
/// told who reads along.
#[tokio::test]
async fn all_agents_of_a_member_read_only_what_is_between_two_people() {
    let disk = before();
    let org = with_apps(&disk);
    let alice = signed_in(&org, "alice");
    let host = org.host(&alice).await;
    let all = json!({"agents_read_chats":"all"});
    let all = org.ask("PATCH", "/v1/me/settings", &alice).json(all);
    all.await.is(200);
    for (name, status) in [("Pair in a group", 200), ("Three of them", 403)] {
        let path = format!("/v1/rooms/{}/history", room(&org, name));
        assert_eq!(org.read(&path, &alice).await.status, 200, "{name}");
        assert_eq!(org.read(&path, &host).await.status, status, "{name}");
    }
}

#[tokio::test]
async fn what_was_made_in_a_direct_room_before_is_closed_to_everybody_else() {
    let disk = before();
    let org = with_apps(&disk);
    let (notes, draft) = (
        artifact(&org, "Marigold notes"),
        artifact(&org, "Private draft"),
    );
    let file = org.look("SELECT media_id FROM artifacts WHERE title = 'Marigold notes'");
    let file = format!("/v1/media/{}", people::text(&file));
    // It had been marked for the whole organization, and dave had been given it.
    for (name, notes_open, draft_open) in [
        ("alice", true, false),
        ("bob", true, true),
        ("carol", false, false),
        ("dave", false, false),
        ("frank", false, false),
    ] {
        let person = signed_in(&org, name);
        for (path, open) in [(&notes, notes_open), (&draft, draft_open)] {
            let read = org.read(path, &person).await;
            assert_eq!(read.status, if open { 200 } else { 403 }, "{name}: {path}");
        }
        let sent = org.look(&format!(
            "SELECT count(*) FROM media_uploads WHERE user_id = '{}'",
            person.id
        ));
        let read = org.read(&file, &person).await;
        let status = if notes_open || sent == 1 { 200 } else { 404 };
        assert_eq!(read.status, status, "{name}: {file}");
        assert_eq!(read.body == FILE, status == 200, "{name}");
        let found = org.get("/v1/artifacts?q=marigold", &person).await;
        assert_eq!(found, json!({"artifacts":[]}), "{name}");
    }
    let launch = artifact(&org, "Launch plan");
    let carol = signed_in(&org, "carol");
    org.read(&launch, &carol).await.is(200);
}

/// Who reads the notes that alice had made in a direct room, by whom they had been marked for.
/// Nobody is let in by being in that room alone.
#[tokio::test]
async fn nobody_in_a_direct_room_is_given_what_they_could_not_read_before() {
    let to_group = "UPDATE artifacts SET scope = 'group:engineering'".to_string();
    let without_bob = format!(
        "{to_group}; DELETE FROM group_members
         WHERE user_id = (SELECT id FROM users WHERE email = 'bob@example.test')"
    );
    // They are for the organization, and dave is in the room as its guest.
    let with_a_guest = "UPDATE artifacts SET source_room_id =
         (SELECT id FROM rooms WHERE name = 'With a guest') WHERE title = 'Marigold notes'";
    for (change, name, may) in [
        (to_group.as_str(), "bob", Some("edit")),
        (&without_bob, "bob", None),
        (with_a_guest, "dave", None),
    ] {
        let disk = before();
        let old = Connection::open(disk.0.join("org.db")).unwrap();
        old.execute_batch(change).unwrap();
        drop(old);
        let org = with_apps(&disk);
        let notes = artifact(&org, "Marigold notes");
        let file = org.look("SELECT media_id FROM artifacts WHERE title = 'Marigold notes'");
        let file = format!("/v1/media/{}", people::text(&file));
        let revision = format!("{notes}/revisions/1");

        let reader = signed_in(&org, name);
        let read = org.read(&notes, &reader).await;
        match may {
            Some(role) => assert_eq!(read.is(200)["sharing"]["my_role"], role, "{change}"),
            None => read.refused(403, "forbidden"),
        }
        for (path, closed) in [(&revision, 403), (&file, 404)] {
            let read = org.read(path, &reader).await.status;
            let expected = if may.is_some() { 200 } else { closed };
            assert_eq!(read, expected, "{change}: {path}");
        }
        // Whoever made them has them in any case, and nobody outside of the room does.
        let own = org.get(&notes, &signed_in(&org, "alice")).await;
        assert_eq!(own["sharing"]["my_role"], "owner", "{change}");
        let outside = org.read(&notes, &signed_in(&org, "carol")).await;
        outside.refused(403, "room_forbidden");
    }
}

#[tokio::test]
async fn what_was_shared_before_is_shared_with_the_same_people_and_no_more() {
    let disk = before();
    let old = Connection::open(disk.0.join("org.db")).unwrap();
    let given = "INSERT INTO artifact_grants SELECT a.id, u.id FROM artifacts a, users u
                 WHERE a.title = 'Launch plan' AND u.email = 'dave@example.test'";
    old.execute(given, []).unwrap();
    drop(old);
    let once = disk.open().rows();
    assert_eq!(disk.open().rows(), once);

    let org = with_apps(&disk);
    let launch = artifact(&org, "Launch plan");
    let mut revision = 2;
    for (name, role) in [
        ("alice", "owner"),
        ("bob", "edit"),
        ("carol", "edit"),
        ("frank", "edit"),
        ("dave", "view"),
    ] {
        let person = signed_in(&org, name);
        let sharing = org.get(&format!("{launch}/sharing"), &person).await;
        assert_eq!(sharing["my_role"], role, "{name}");
        assert_eq!(
            (&sharing["scope"], &sharing["scope_role"]),
            (&json!("org"), &json!("edit"))
        );
        let change = json!({"content":name,"expected_revision":revision});
        let changed = org.ask("PUT", &launch, &person).json(change).await;
        if role == "view" {
            changed.refused(403, "forbidden");
        } else {
            revision += 1;
            assert_eq!(changed.is(200)["revision"], revision, "{name}");
        }
    }
    let shown = "SELECT json_group_array(shown) FROM media_blobs";
    assert_eq!(org.look(shown), json!([1]));
}

#[tokio::test]
async fn an_invitation_from_before_lets_nobody_into_a_direct_message() {
    let disk = before();
    let org = with_apps(&disk);
    let grace = org.redeem("code-grace", "grace phone", "app").await.is(200);
    let grace = people::signed_in(&grace);
    let rooms = org.get("/v1/rooms", &grace).await;
    let names: Vec<_> = rooms["rooms"].as_array().unwrap().iter().collect();
    assert_eq!(names.len(), 1, "{rooms}");
    assert_eq!(names[0]["name"], "Launch");
    let path = format!("/v1/rooms/{}/history", room(&org, "Pair in a group"));
    org.read(&path, &grace).await.refused(403, "room_forbidden");
}

/// Nobody could say before how far they had read in a group.
#[tokio::test]
async fn what_was_said_in_a_group_before_counts_as_read_and_what_comes_after_does_not() {
    let reading = async |org: &Org, who: &Person, room: &str| {
        let rooms = org.get("/v1/rooms", who).await;
        let mut rooms = rooms["rooms"].as_array().unwrap().iter();
        let room = rooms.find(|listed| listed["room_id"] == room).unwrap();
        json!([room["last_read_seq"], room["unread"]])
    };
    let disk = before();
    let org = with_apps(&disk);
    let [alice, bob, carol] = ["alice", "bob", "carol"].map(|name| signed_in(&org, name));
    // alice and bob are in the room itself, and carol is there by its group.
    let launch = room(&org, "Launch");
    for who in [&alice, &bob, &carol] {
        assert_eq!(reading(&org, who, &launch).await, json!([2, 0]));
    }
    let quiet = json!({"name":"Quiet","member_user_ids":[bob.id]});
    let quiet = org.post("/v1/rooms", &alice, quiet).await.is(201);
    let quiet = people::text(&quiet["room_id"]);
    for room in [&launch, &quiet] {
        let path = format!("/v1/rooms/{room}/messages");
        let new = org.post(&path, &alice, json!({"body":"new"})).await;
        new.is(201);
    }
    // It is done once, and not at each start.
    drop(org);
    let org = disk.open();
    for (room, read) in [(&launch, 2), (&quiet, 0)] {
        assert_eq!(reading(&org, &bob, room).await, json!([read, 1]));
    }
}

#[tokio::test]
async fn an_app_from_before_keeps_everything_but_direct_messages() {
    let disk = before();
    let org = disk.open();
    let alice = signed_in(&org, "alice");
    let path = |name: &str| format!("/v1/rooms/{}/history", room(&org, name));
    let read = org.read(&path("Pair in a group"), &alice).await;
    read.refused(403, "app_update_required");
    org.read("/v1/dms", &alice)
        .await
        .refused(403, "app_update_required");
    let group = org.get(&path("Launch"), &alice).await;
    assert!(!group["messages"].as_array().unwrap().is_empty());
    let rooms = org.get("/v1/rooms", &alice).await;
    let kinds = rooms["rooms"]
        .as_array()
        .unwrap()
        .iter()
        .map(|room| &room["kind"]);
    assert_eq!(kinds.collect::<Vec<_>>(), ["group"]);
}
