//! The two sides of a helper message are durable independently. Exercise the
//! roster, the accepted conversation and the interrupted handoff on disk.
use super::*;
use clarp_kernel::journal::kind;
use rusqlite::{Connection, params};

fn make(host: &Host) -> (String, String) {
    let parent = host.post(
        "/agents",
        json!({"session":"parent","name":"Parent","backend":"scripted"}),
    );
    let helper = host.post("/agents", json!({
        "session":"helper","name":"Helper","backend":"scripted","parent":"parent","role":"helper"
    }));
    (
        parent["agent"]["agent_id"].as_str().unwrap().into(),
        helper["agent"]["agent_id"].as_str().unwrap().into(),
    )
}

fn send(host: &Host, to: &str, from: &str, id: &str) {
    let sent = host.post(
        "/send",
        json!({
            "session":to, "text":id, "origin":"agent", "sender":from, "client_msg_id":id
        }),
    );
    assert_eq!(sent["ok"], true);
    // A parent with newer work in progress stays in "background" even
    // though its own report turn has finished. Check the actual message.
    let key = format!("u-{id}");
    wait_for("settled helper exchange", || {
        let rows = host.turns(to);
        let count = rows.iter().filter(|row| row["role"] == "user").count();
        let completed = rows
            .iter()
            .filter(|row| row["turn"]["status"] == "completed")
            .count();
        rows.iter().filter(|row| row["id"] == key).count() == 1
            && count == completed
            && host.get("/agents/snapshot")["agents"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| {
                    row["session"] == to && row["busy"] == false && row["queued_turn_count"] == 0
                })
    });
}

fn state(host: &Host) -> Value {
    host.get("/agent-helper-state?session=helper")["helper_state"].clone()
}

fn start(place: &Place) -> Host {
    place.start_with("", &["--helpers-checked-every-ms", "3600000"])
}

#[test]
fn late_replays_cannot_reopen_a_reported_helper_or_finish_later_work() {
    let place = Place::new("handoff-replay");
    let host = start(&place);
    make(&host);
    send(&host, "helper", "parent", "first");
    send(&host, "parent", "helper", "answer");
    assert_eq!(state(&host), "reported");
    host.kill();

    let host = start(&place);
    send(&host, "helper", "parent", "first");
    assert_eq!(state(&host), "reported");
    send(&host, "helper", "parent", "second");
    assert_eq!(state(&host), "running");
    send(&host, "parent", "helper", "answer");
    assert_eq!(state(&host), "running");
    assert_eq!(host.state("parent"), "background");
    for (session, expected) in [("parent", 1), ("helper", 2)] {
        assert_eq!(
            host.turns(session)
                .iter()
                .filter(|row| row["role"] == "user")
                .count(),
            expected
        );
    }
}

fn interrupted(place: &Place) -> (String, String) {
    let host = start(place);
    let (parent, helper) = make(&host);
    send(&host, "helper", "parent", "start");
    send(&host, "parent", "helper", "report");
    assert_eq!(state(&host), "reported");
    host.kill();
    let data = place.root.join("data");
    {
        let log = Connection::open(data.join("agents").join(&parent).join("log.db")).unwrap();
        let receipt: String = log
            .query_row(
                "SELECT key FROM item WHERE kind=?1",
                [kind::HELPER_RECEIPT],
                |row| row.get(0),
            )
            .unwrap();

        // Restore the exact cut after the recipient accepted the report and
        // before the fleet changed its row. A newer prompt was only prepared.
        let fleet = Connection::open(data.join("fleet.db")).unwrap();
        let stored: Vec<u8> = fleet
            .query_row(
                "SELECT value FROM kv WHERE tbl='agent' AND key=?1",
                [&helper],
                |r| r.get(0),
            )
            .unwrap();
        let mut record: Value = serde_json::from_slice(&stored).unwrap();
        record["helper_state"] = json!("running");
        record
            .as_object_mut()
            .unwrap()
            .remove("helper_accounted_turn");
        fleet
            .execute(
                "UPDATE kv SET value=?2 WHERE tbl='agent' AND key=?1",
                params![helper, serde_json::to_vec(&record).unwrap()],
            )
            .unwrap();
        let pending = json!([
            {"parent":parent,"report":true,"key":receipt,"helper_turn":1},
            {"parent":parent,"report":false,"key":"uncommitted","helper_turn":null}
        ]);
        fleet
            .execute(
                "INSERT INTO kv(tbl,key,value) VALUES('helper-handoffs',?1,?2)",
                params![helper, serde_json::to_vec(&pending).unwrap()],
            )
            .unwrap();
    }
    (parent, helper)
}

fn backend(place: &Place, id: &str, name: &str) {
    let fleet = Connection::open(place.root.join("data/fleet.db")).unwrap();
    let stored: Vec<u8> = fleet
        .query_row(
            "SELECT value FROM kv WHERE tbl='agent' AND key=?1",
            [id],
            |r| r.get(0),
        )
        .unwrap();
    let mut record: Value = serde_json::from_slice(&stored).unwrap();
    record["backend"] = json!(name);
    fleet
        .execute(
            "UPDATE kv SET value=?2 WHERE tbl='agent' AND key=?1",
            params![id, serde_json::to_vec(&record).unwrap()],
        )
        .unwrap();
}

#[test]
fn a_manual_reopening_fences_a_previously_undeliverable_report() {
    let place = Place::new("handoff-marked");
    let (parent, _) = interrupted(&place);
    backend(&place, &parent, "no-such-tool");
    let host = start(&place);
    assert_eq!(state(&host), "running");
    for mark in ["done", "running"] {
        host.post(
            "/agent-helper-state",
            json!({"session":"helper","state":mark}),
        );
        assert_eq!(state(&host), mark);
    }
    host.kill();
    backend(&place, &parent, "scripted");
    let host = start(&place);
    assert_eq!(state(&host), "running");
}

#[test]
fn only_the_committed_report_is_recovered_before_a_new_parent_prompt() {
    let place = Place::new("handoff-recovery");
    let (parent, helper) = interrupted(&place);
    let data = place.root.join("data");
    for id in [&parent, &helper] {
        backend(&place, id, "no-such-tool");
        let host = start(&place);
        assert_eq!(host.get("/host/start")["not_run"]["no-such-tool"], 1);
        host.kill();
        backend(&place, id, "scripted");
    }
    let host = start(&place);
    assert_eq!(state(&host), "reported");
    assert_eq!(
        host.turns("parent")
            .iter()
            .filter(|row| row["role"] == "user")
            .count(),
        1
    );
    send(&host, "helper", "parent", "next");
    host.kill();
    let fleet = Connection::open(data.join("fleet.db")).unwrap();
    let pending: i64 = fleet
        .query_row(
            "SELECT count(*) FROM kv WHERE tbl='helper-handoffs'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(pending, 0);
    drop(fleet);
    let host = start(&place);
    assert_eq!(state(&host), "running");
}
