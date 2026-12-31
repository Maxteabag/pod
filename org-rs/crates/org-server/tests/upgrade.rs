//! What an organization keeps when this server takes over from an earlier one. The database in
//! `fixtures/before-people.sql` was written by the version before member profiles, for an
//! organization in which everybody is made up.
use org_core::verify_audit_chain;
use people::{Disk, Org, Person};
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

fn before() -> Disk {
    let disk = Disk::new();
    fill(&Connection::open(disk.0.join("org.db")).unwrap());
    disk
}

fn texts(conn: &Connection, sql: &str) -> Vec<String> {
    let mut stmt = conn.prepare(sql).unwrap();
    let rows = stmt.query_map([], |row| row.get(0)).unwrap();
    rows.map(Result::unwrap).collect()
}

/// Every row of the earlier database, by table, in the columns that it had then.
fn rows(conn: &Connection, old: &Connection) -> BTreeSet<String> {
    let tables = "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'";
    let mut found = BTreeSet::new();
    for table in texts(old, tables) {
        let columns = format!("SELECT quote(name) FROM pragma_table_info('{table}')");
        let named = texts(old, &columns).into_iter().map(|name| {
            let name = name.trim_matches('\'');
            format!("'{name}=' || quote(\"{name}\")")
        });
        let named = named.collect::<Vec<_>>().join(" || ' ' || ");
        found.extend(texts(
            conn,
            &format!("SELECT '{table}: ' || {named} FROM \"{table}\""),
        ));
    }
    found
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
