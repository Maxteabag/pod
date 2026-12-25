//! What the user has listened to: one row for each stretch of audio a device played.
use std::path::Path;

use rusqlite::{Connection, OpenFlags, Row, TransactionBehavior, params};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS audio_listening_sessions (
    id INTEGER PRIMARY KEY,
    device_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    client TEXT NOT NULL,
    artifact_id TEXT NOT NULL,
    artifact_title TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    chapter_index INTEGER,
    chapter_title TEXT,
    chapter_start_ms INTEGER NOT NULL,
    chapter_duration_ms INTEGER,
    started_at_ms INTEGER NOT NULL,
    ended_at_ms INTEGER NOT NULL,
    position_start_ms INTEGER NOT NULL,
    position_end_ms INTEGER NOT NULL,
    listened_ms INTEGER NOT NULL,
    completed INTEGER NOT NULL,
    UNIQUE (device_id, session_id)
) STRICT;
CREATE INDEX IF NOT EXISTS audio_listening_started
    ON audio_listening_sessions(started_at_ms);
CREATE INDEX IF NOT EXISTS audio_listening_artifact
    ON audio_listening_sessions(artifact_id, started_at_ms);
";

/// The longest a stretch may last. It bounds how far back a window has to look for one that
/// was still going when the window began.
pub const LONGEST_MS: i64 = 24 * 60 * 60 * 1000;

/// One stretch played without a jump, inside one chapter, on one device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub device_id: String,
    /// The device's own name for the stretch: it reports a growing one again under it.
    pub session_id: String,
    pub client: String,
    pub artifact_id: String,
    pub artifact_title: String,
    pub agent_id: String,
    pub chapter_index: Option<u32>,
    pub chapter_title: Option<String>,
    /// Where the chapter begins in its media file.
    pub chapter_start_ms: i64,
    pub chapter_duration_ms: Option<i64>,
    pub started_at_ms: i64,
    pub ended_at_ms: i64,
    /// From and to where in the media file.
    pub position_start_ms: i64,
    pub position_end_ms: i64,
    /// The time spent listening, which the playback speed makes other than the audio covered.
    pub listened_ms: i64,
    pub completed: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Query {
    pub artifact_id: Option<String>,
    /// Stretches still going at this time or later.
    pub since_ms: Option<i64>,
    /// Stretches begun before this time.
    pub until_ms: Option<i64>,
}

pub struct Store {
    connection: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, String> {
        crate::perms::ensure_private_db_file(path).map_err(|error| error.to_string())?;
        let open = || -> rusqlite::Result<Connection> {
            let connection = Connection::open_with_flags(
                path,
                OpenFlags::SQLITE_OPEN_READ_WRITE
                    | OpenFlags::SQLITE_OPEN_CREATE
                    | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?;
            crate::vacuum::apply_wal_writer_pragmas(
                &connection,
                crate::vacuum::SMALL_DB_CACHE_SIZE_KIB,
            )?;
            crate::ensure_wal_mode(&connection)?;
            connection.execute_batch(SCHEMA)?;
            Ok(connection)
        };
        let connection = open().map_err(|error| error.to_string())?;
        Ok(Self { connection })
    }

    /// Keeps these stretches together or not at all. One reported again takes the place of
    /// its earlier report, and an earlier report that arrives late changes nothing.
    pub fn record(&mut self, sessions: &[Session]) -> rusqlite::Result<()> {
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut keep = tx.prepare_cached(
                "INSERT INTO audio_listening_sessions
                 (device_id, session_id, client, artifact_id, artifact_title, agent_id,
                  chapter_index, chapter_title, chapter_start_ms, chapter_duration_ms,
                  started_at_ms, ended_at_ms, position_start_ms, position_end_ms,
                  listened_ms, completed)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)
                 ON CONFLICT (device_id, session_id) DO UPDATE SET
                  client = excluded.client,
                  artifact_title = excluded.artifact_title,
                  agent_id = excluded.agent_id,
                  chapter_index = excluded.chapter_index,
                  chapter_title = excluded.chapter_title,
                  chapter_start_ms = excluded.chapter_start_ms,
                  chapter_duration_ms = excluded.chapter_duration_ms,
                  started_at_ms = excluded.started_at_ms,
                  ended_at_ms = excluded.ended_at_ms,
                  position_start_ms = excluded.position_start_ms,
                  position_end_ms = excluded.position_end_ms,
                  listened_ms = excluded.listened_ms,
                  completed = excluded.completed
                 WHERE excluded.artifact_id = artifact_id
                   AND excluded.position_end_ms >= position_end_ms
                   AND excluded.listened_ms >= listened_ms",
            )?;
            for s in sessions {
                keep.execute(params![
                    s.device_id,
                    s.session_id,
                    s.client,
                    s.artifact_id,
                    s.artifact_title,
                    s.agent_id,
                    s.chapter_index,
                    s.chapter_title,
                    s.chapter_start_ms,
                    s.chapter_duration_ms,
                    s.started_at_ms,
                    s.ended_at_ms,
                    s.position_start_ms,
                    s.position_end_ms,
                    s.listened_ms,
                    s.completed,
                ])?;
            }
        }
        tx.commit()
    }

    /// Every stretch in the window, the latest begun first.
    pub fn sessions(&self, query: &Query) -> rusqlite::Result<Vec<Session>> {
        let since = query.since_ms.unwrap_or(0);
        let until = query.until_ms.unwrap_or(i64::MAX);
        let window = "started_at_ms >= ?1 AND started_at_ms < ?2 AND ended_at_ms >= ?3";
        let of_artifact = query
            .artifact_id
            .as_ref()
            .map_or("?4 IS NULL", |_| "artifact_id = ?4");
        let mut statement = self.connection.prepare_cached(&format!(
            "SELECT device_id, session_id, client, artifact_id, artifact_title, agent_id,
                    chapter_index, chapter_title, chapter_start_ms, chapter_duration_ms,
                    started_at_ms, ended_at_ms, position_start_ms, position_end_ms,
                    listened_ms, completed
             FROM audio_listening_sessions WHERE {window} AND {of_artifact}
             ORDER BY started_at_ms DESC, id DESC"
        ))?;
        let rows = statement.query_map(
            params![
                since.saturating_sub(LONGEST_MS),
                until,
                since,
                query.artifact_id
            ],
            session,
        )?;
        rows.collect()
    }

    pub fn maintain(&mut self) -> rusqlite::Result<()> {
        crate::vacuum::maintain_wal_connection(&self.connection, true).map(|_| ())
    }
}

fn session(row: &Row<'_>) -> rusqlite::Result<Session> {
    Ok(Session {
        device_id: row.get(0)?,
        session_id: row.get(1)?,
        client: row.get(2)?,
        artifact_id: row.get(3)?,
        artifact_title: row.get(4)?,
        agent_id: row.get(5)?,
        chapter_index: row.get(6)?,
        chapter_title: row.get(7)?,
        chapter_start_ms: row.get(8)?,
        chapter_duration_ms: row.get(9)?,
        started_at_ms: row.get(10)?,
        ended_at_ms: row.get(11)?,
        position_start_ms: row.get(12)?,
        position_end_ms: row.get(13)?,
        listened_ms: row.get(14)?,
        completed: row.get(15)?,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn stretch(id: &str, artifact: &str, started: i64, lasted: i64) -> Session {
        Session {
            device_id: "phone".into(),
            session_id: id.into(),
            client: "ios".into(),
            artifact_id: artifact.into(),
            artifact_title: "Book".into(),
            agent_id: "agent".into(),
            chapter_index: Some(2),
            chapter_title: Some("Three".into()),
            chapter_start_ms: 0,
            chapter_duration_ms: Some(60_000),
            started_at_ms: started,
            ended_at_ms: started + lasted,
            position_start_ms: 1_000,
            position_end_ms: 1_000 + lasted,
            listened_ms: lasted,
            completed: false,
        }
    }

    fn ids(store: &Store, query: &Query) -> Vec<String> {
        let found = store.sessions(query).unwrap();
        found.into_iter().map(|s| s.session_id).collect()
    }

    fn opened(name: &str) -> (std::path::PathBuf, Store) {
        let path = std::env::temp_dir().join(format!("listening-{name}-{}", std::process::id()));
        for end in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{end}", path.display()));
        }
        let store = Store::open(&path).unwrap();
        (path, store)
    }

    #[test]
    fn a_growing_stretch_is_one_row_and_a_late_report_does_not_shrink_it() {
        let (path, mut store) = opened("grow");
        let short = stretch("a", "book", 1_000, 5_000);
        let long = Session {
            completed: true,
            ..stretch("a", "book", 1_000, 9_000)
        };
        store.record(std::slice::from_ref(&short)).unwrap();
        store.record(std::slice::from_ref(&long)).unwrap();
        store.record(&[short]).unwrap();
        // The same name from another device, or for another artifact, is not that stretch.
        let other = Session {
            device_id: "desk".into(),
            ..stretch("a", "book", 500, 10)
        };
        store.record(std::slice::from_ref(&other)).unwrap();
        store.record(&[stretch("a", "song", 0, 99_000)]).unwrap();
        drop(store);
        let store = Store::open(&path).unwrap();
        assert_eq!(store.sessions(&Query::default()).unwrap(), [long, other]);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn a_window_holds_what_was_playing_in_it_and_uses_an_index() {
        let (path, mut store) = opened("window");
        let day = LONGEST_MS;
        store
            .record(&[
                stretch("before", "book", day, 10),
                stretch("across", "book", 2 * day - 50, 100),
                stretch("inside", "song", 2 * day + 500, 100),
                stretch("after", "book", 3 * day, 100),
            ])
            .unwrap();
        let window = Query {
            since_ms: Some(2 * day),
            until_ms: Some(3 * day),
            artifact_id: None,
        };
        assert_eq!(ids(&store, &window), ["inside", "across"]);
        let book = Query {
            artifact_id: Some("book".into()),
            ..window
        };
        assert_eq!(ids(&store, &book), ["across"]);
        assert_eq!(ids(&store, &Query::default()).len(), 4);
        for (filter, index) in [
            ("started_at_ms >= 5", "audio_listening_started"),
            (
                "artifact_id = 'x' AND started_at_ms >= 5",
                "audio_listening_artifact",
            ),
        ] {
            let plan: String = store
                .connection
                .query_row(
                    &format!("EXPLAIN QUERY PLAN SELECT * FROM audio_listening_sessions WHERE {filter} ORDER BY started_at_ms DESC"),
                    [],
                    |row| row.get(3),
                )
                .unwrap();
            assert!(plan.contains(index), "{plan}");
        }
        let _ = std::fs::remove_file(path);
    }
}
