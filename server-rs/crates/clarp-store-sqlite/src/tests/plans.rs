//! How SQLite finds the rows of a chat: by an index, in the order they are asked for. A read that
//! walks or sorts the log costs what the whole chat costs, however short the page.

use super::*;
use crate::{
    SQL_AFTER_CONV, SQL_AFTER_RANGE, SQL_AFTER_ROWS, SQL_AFTER_SINGLE_KIND, SQL_BEFORE_CONV,
    SQL_BEFORE_RANGE, SQL_BEFORE_ROWS, SQL_BEFORE_SINGLE_KIND, SQL_FIND_KEY, SQL_POSITION,
};

fn plan(conn: &Connection, sql: &str) -> Vec<String> {
    let mut asked = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    let given = vec![1_i64; asked.parameter_count()];
    let steps = asked
        .query_map(rusqlite::params_from_iter(given), |row| row.get(3))
        .unwrap();
    steps.map(Result::unwrap).collect()
}

#[test]
fn a_page_of_a_chat_is_found_by_an_index_and_never_sorted() {
    let scratch = Scratch::new("plans");
    // As the engine makes the log of a new agent.
    let log = SqliteEngine::new()
        .open(&scratch.0, standard_set("none").unwrap())
        .unwrap();
    drop(log);
    let conn = Connection::open(scratch.0.join(LOG_FILE)).unwrap();
    for (sql, by) in [
        (SQL_BEFORE_ROWS, "INDEX item_rows_seq (seq<?)"),
        (SQL_AFTER_ROWS, "INDEX item_rows_seq (seq>?)"),
        (SQL_BEFORE_CONV, "INDEX item_conv_seq (seq<?)"),
        (SQL_AFTER_CONV, "INDEX item_conv_seq (seq>?)"),
        (
            SQL_BEFORE_SINGLE_KIND,
            "INDEX item_kind_seq (kind=? AND seq<?)",
        ),
        (
            SQL_AFTER_SINGLE_KIND,
            "INDEX item_kind_seq (kind=? AND seq>?)",
        ),
        (SQL_BEFORE_RANGE, "INTEGER PRIMARY KEY (rowid<?)"),
        (SQL_AFTER_RANGE, "INTEGER PRIMARY KEY (rowid>?)"),
        (SQL_FIND_KEY, "INDEX item_key (key=?)"),
        // Told from the index alone: the item is not read.
        (SQL_POSITION, "COVERING INDEX item_key (key=?)"),
    ] {
        assert_eq!(
            plan(&conn, sql),
            [format!("SEARCH item USING {by}")],
            "{sql}"
        );
    }
}
