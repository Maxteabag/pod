//! What a Host of before artifacts had a history left behind (contract 348) is read as it was, and
//! answered as it was but for what is told besides. The fixture is what such a Host wrote about
//! one made-up agent's artifacts, and what it answered about them.

use super::artifact_versions::{history, numbers, one, restored, wav};
use super::audio_artifacts::TOKEN;
use super::*;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rusqlite::{Connection, params};

fn left() -> Value {
    serde_json::from_str(include_str!("../fixtures/artifacts-before-history.json")).unwrap()
}

/// The agent's log, the rows of the two stores and the files, as that Host had them.
fn laid_down(place: &Place, left: &Value) -> PathBuf {
    let data = place.root.join("data");
    let agent = data.join("agents").join(left["agent_id"].as_str().unwrap());
    std::fs::create_dir_all(&agent).unwrap();
    let log = Connection::open(agent.join("log.db")).unwrap();
    log.execute_batch(
        "CREATE TABLE item(seq INTEGER PRIMARY KEY, turn INTEGER, kind INTEGER NOT NULL,
             ts INTEGER NOT NULL, key TEXT, codec INTEGER NOT NULL, body BLOB NOT NULL) STRICT;
         CREATE INDEX item_key ON item(key, seq) WHERE key IS NOT NULL;
         CREATE INDEX item_kind_seq ON item(kind, seq);
         CREATE INDEX item_rows_seq ON item(seq) WHERE kind BETWEEN 100 AND 105;
         CREATE INDEX item_conv_seq ON item(seq) WHERE kind BETWEEN 100 AND 199;
         PRAGMA user_version = 2;",
    )
    .unwrap();
    for row in left["log"].as_array().unwrap() {
        log.execute(
            "INSERT INTO item(seq, turn, kind, ts, key, codec, body) VALUES (?1, NULL, ?2, ?3, ?4, 0, ?5)",
            params![
                row["seq"].as_i64(),
                row["kind"].as_i64(),
                row["ts"].as_i64(),
                row["key"].as_str(),
                row["body"].to_string().into_bytes()
            ],
        )
        .unwrap();
    }
    for store in ["fleet", "gallery"] {
        let kv = Connection::open(data.join(format!("{store}.db"))).unwrap();
        kv.execute_batch(
            "CREATE TABLE kv(tbl TEXT NOT NULL, key TEXT NOT NULL, value BLOB NOT NULL,
                 PRIMARY KEY(tbl, key)) STRICT, WITHOUT ROWID;
             PRAGMA user_version = 1;",
        )
        .unwrap();
        for row in left[store].as_array().unwrap() {
            let value = match &row[2] {
                Value::Null => Vec::new(),
                said => said.to_string().into_bytes(),
            };
            let (table, key) = (row[0].as_str(), row[1].as_str());
            kv.execute(
                "INSERT INTO kv VALUES (?1, ?2, ?3)",
                params![table, key, value],
            )
            .unwrap();
        }
    }
    for (path, file) in left["files"].as_object().unwrap() {
        let bytes = match (&file["text"], &file["base64"]) {
            (Value::String(text), _) => text.clone().into_bytes(),
            (_, Value::String(coded)) => STANDARD.decode(coded).unwrap(),
            _ => {
                let part = |name: &str| u32::try_from(file[name].as_u64().unwrap()).unwrap();
                wav(part("seconds"), u8::try_from(part("tone")).unwrap())
            }
        };
        let path = data.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }
    agent.join("log.db")
}

/// Everything that was said is said, in the order it was said in. What is said besides is left out.
fn but_for_what_is_new(was: &Value, now: &Value) -> Value {
    match (was, now) {
        (Value::Object(was), Value::Object(now)) => {
            let old = now
                .iter()
                .filter_map(|(name, now)| Some((name, was.get(name)?, now)));
            old.map(|(name, was, now)| (name.clone(), but_for_what_is_new(was, now)))
                .collect()
        }
        (Value::Array(was), Value::Array(now)) if was.len() == now.len() => was
            .iter()
            .zip(now)
            .map(|(was, now)| but_for_what_is_new(was, now))
            .collect(),
        _ => now.clone(),
    }
}

/// The Host answers what the one before it answered, to the byte.
fn answers_as_before(host: &Host, left: &Value) {
    for asked in left["answers"].as_array().unwrap() {
        let path = asked["path"].as_str().unwrap();
        let (status, now) = host.ask("GET", path, None);
        assert_eq!(status, 200, "{path}: {now}");
        // Only reports had versions then. The history of the other kinds was no path at all.
        if asked["status"] == 200 {
            let same = but_for_what_is_new(&asked["body"], &now);
            assert_eq!(same.to_string(), asked["body"].to_string(), "{path}");
        }
    }
}

fn rows_of(log: &std::path::Path) -> Vec<(i64, i64)> {
    let log = Connection::open_with_flags(log, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut rows = log
        .prepare("SELECT seq, kind FROM item ORDER BY seq")
        .unwrap();
    let rows = rows
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap();
    rows.map(Result::unwrap).collect()
}

#[test]
fn what_an_older_host_left_is_answered_as_it_was_and_gets_a_history_when_it_is_changed() {
    let place = Place::new("artifacts-before");
    let left = left();
    let log = laid_down(&place, &left);
    let before = rows_of(&log);
    let host = place.start_with_token(TOKEN);
    answers_as_before(&host, &left);

    // Nobody knows who wrote what was there, or what it was before it was last changed. A report's
    // versions were kept, and are its revisions.
    let plan = history(&host, "doc-plan");
    assert_eq!(
        (numbers(&plan), &plan[0]["author"]),
        (vec![1], &json!("unknown"))
    );
    let report = history(&host, "report-weekly");
    assert_eq!(numbers(&report), [3, 2, 1]);
    assert!(
        report.iter().all(|row| row["author"] == "unknown"),
        "{report:?}"
    );
    drop(host);
    assert_eq!(
        rows_of(&log),
        before,
        "to start and to read writes nothing about them"
    );

    // The first change keeps what stood there, once for each.
    let host = place.start_with_token(TOKEN);
    let changes = [
        ("doc-plan", json!({ "payload": { "content": "Four.\n" } })),
        (
            "report-weekly",
            json!({ "payload": { "content": "<p>Week 4</p>", "version": "4", "read_only": true },
                                   "expected_revision": 3 }),
        ),
        ("audio-talk", json!({ "title": "The long talk" })),
    ];
    for (id, change) in &changes {
        let (status, answer) = host.ask("PATCH", &format!("/artifacts/{id}"), Some(change));
        assert_eq!(status, 200, "{id}: {answer}");
    }
    let expected = [
        ("doc-plan", vec![2, 1]),
        ("report-weekly", vec![4, 3, 2, 1]),
        ("audio-talk", vec![2, 1]),
    ];
    let told = |host: &Host| {
        for (id, expected) in &expected {
            assert_eq!(&numbers(&history(host, id)), expected, "{id}");
        }
        assert_eq!(
            one(host, "doc-plan", 1)["payload"]["content"],
            "One.\n\nThree.\n"
        );
        for week in 1..=3 {
            let page = format!("<!doctype html><title>Weekly</title><p>Week {week}</p>");
            assert_eq!(one(host, "report-weekly", week)["payload"]["content"], page);
        }
        assert_eq!(one(host, "audio-talk", 1)["title"], "The talk");
    };
    told(&host);
    drop(host);

    // All of it is there after a restart, and what stood there comes back.
    let host = place.start_with_token(TOKEN);
    told(&host);
    let back = restored(&host, "report-weekly", 1);
    let page = "<!doctype html><title>Weekly</title><p>Week 1</p>";
    assert_eq!(back["artifact"]["payload"]["content"], page, "{back}");
    let back = restored(&host, "doc-plan", 1);
    assert_eq!(
        back["artifact"]["payload"]["content"], "One.\n\nThree.\n",
        "{back}"
    );
}
