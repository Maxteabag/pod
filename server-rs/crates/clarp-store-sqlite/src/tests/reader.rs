//! Reading a log that nobody writes to.

use clarp_ports::log::AgentLog;

use super::*;

const WAL: &str = "log.db-wal";

/// A log with two items, and its writer.
fn written(agent_dir: &Path) -> Box<dyn AgentLog> {
    let codecs = standard_set("none").unwrap();
    let mut log = SqliteEngine.open(agent_dir, codecs).unwrap();
    let items = [b"first".to_vec(), b"second".to_vec()];
    log.append(&items.map(|body| NewItem::new(500, 1_000, body)))
        .unwrap();
    log
}

fn read(agent_dir: &Path) -> Box<dyn AgentLog> {
    let codecs = standard_set("none").unwrap();
    SqliteEngine.read_dormant(agent_dir, codecs).unwrap()
}

fn bodies(log: &dyn AgentLog) -> Vec<Vec<u8>> {
    let items = log.read_after(0, Kinds::ALL, 10).unwrap();
    items.into_iter().map(|item| item.body).collect()
}

fn files(agent_dir: &Path) -> Vec<String> {
    let files = std::fs::read_dir(agent_dir).unwrap();
    files
        .map(|file| file.unwrap().file_name().into_string().unwrap())
        .collect()
}

/// Whoever looks through thousands of them leaves nothing behind. What the folder is called means
/// nothing, whatever it would mean in an address.
#[test]
fn a_dormant_log_is_read_without_a_file_beside_it() {
    let scratch = Scratch::new("dormant");
    for name in ["a1", "50% of a b?c#d&immutable=0", "%41"] {
        let agent_dir = scratch.0.join(name);
        drop(written(&agent_dir));
        assert_eq!(files(&agent_dir), [LOG_FILE]);
        let log = read(&agent_dir);
        assert_eq!(log.last_seq().unwrap(), 2);
        assert_eq!(bodies(&*log), [&b"first"[..], b"second"]);
        assert_eq!(files(&agent_dir), [LOG_FILE], "while it is read");
        drop(log);
        assert_eq!(files(&agent_dir), [LOG_FILE], "and after that");
    }
}

/// A Host that was killed leaves what it wrote last beside the file.
#[test]
fn a_dormant_log_is_read_with_what_was_left_beside_its_file() {
    let scratch = Scratch::new("dormant-left");
    let (agent_dir, left) = (scratch.0.join("a1"), scratch.0.join("left"));
    let writer = written(&agent_dir);
    std::fs::create_dir(&left).unwrap();
    for name in [LOG_FILE, WAL] {
        std::fs::copy(agent_dir.join(name), left.join(name)).unwrap();
    }
    drop(writer);
    assert!(std::fs::metadata(left.join(WAL)).unwrap().len() > 0);
    assert_eq!(bodies(&*read(&left)), [&b"first"[..], b"second"]);
}

#[test]
fn a_dormant_log_that_this_build_cannot_read_is_refused() {
    let scratch = Scratch::new("dormant-refused");
    let codecs = standard_set("none").unwrap();
    let refused = |agent_dir: &Path| {
        let read = SqliteEngine.read_dormant(agent_dir, codecs.clone());
        read.err().unwrap().to_string()
    };
    let absent = scratch.0.join("absent");
    assert!(refused(&absent).contains("is not there"));
    assert!(!absent.exists(), "and nothing is made for it");

    let newer = scratch.0.join("newer");
    drop(written(&newer));
    let conn = Connection::open(newer.join(LOG_FILE)).unwrap();
    conn.execute_batch("PRAGMA user_version=99;").unwrap();
    drop(conn);
    assert!(refused(&newer).contains("has schema 99"));

    let broken = scratch.0.join("broken");
    std::fs::create_dir(&broken).unwrap();
    std::fs::write(broken.join(LOG_FILE), "not a log").unwrap();
    assert!(refused(&broken).contains("not a database"));
}
