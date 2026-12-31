//! The database itself tells those whose groups or role changed. What it says has to be what the
//! rule comes to.
use super::sharing::everybody;
use super::*;
use crate::Db;
use std::collections::BTreeSet;

/// The same numbers every time.
struct Dice(u64);

impl Dice {
    fn one_of<T: Copy>(&mut self, from: &[T]) -> T {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        from[(self.0 % from.len() as u64) as usize]
    }
}

const USERS: [&str; 5] = ["alice", "bob", "carol", "dave", "erin"];
const GROUPS: [&str; 2] = ["red", "blue"];
const ROLES: [&str; 5] = [
    "org_owner",
    "org_admin",
    "group_admin",
    "member",
    "external_guest",
];
const SCOPES: [&str; 4] = ["private", "org", "group:red", "group:blue"];

/// Who may do what with each artifact, without those who may do nothing.
fn all(conn: &Connection, artifacts: &[String]) -> BTreeSet<(String, String, Access)> {
    let mut found = BTreeSet::new();
    for id in artifacts {
        let who = placed(conn, id, |artifact| everybody(conn, artifact)).unwrap();
        for (user, access) in who.unwrap() {
            found.insert((user, id.clone(), access.min(Access::Edit)));
        }
    }
    found
}

fn told(conn: &Connection, after: i64) -> Vec<(String, String, String)> {
    let mut stmt = conn
        .prepare(
            "SELECT audience_user_id, data_json ->> 'artifact_id', data_json ->> 'access'
             FROM org_events WHERE seq > ?1 AND event_type = 'artifact_access_changed'
             ORDER BY 1, 2",
        )
        .unwrap();
    let rows = stmt.query_map([after], |row| row.try_into()).unwrap();
    rows.map(Result::unwrap).collect()
}

#[test]
fn a_new_role_or_group_is_told_to_whom_it_opens_or_closes_something() {
    let db = Db::open_in_memory().unwrap();
    db.with_conn(|conn| {
        let mut dice = Dice(20_260_101);
        // Somebody has to own the organization, whatever becomes of the others.
        for user in USERS.iter().chain(&["root"]) {
            let role = if *user == "root" {
                ROLES[0]
            } else {
                dice.one_of(&ROLES)
            };
            conn.execute(
                "INSERT INTO users (id, email, display_name, role, created_at)
                 VALUES (?1, ?1 || '@example.test', ?1, ?2, 1)",
                [user, role],
            )?;
        }
        for group in GROUPS {
            conn.execute(
                "INSERT INTO groups (id, slug, name, created_at) VALUES (?1, ?1, ?1, 1)",
                [group],
            )?;
        }
        let mut artifacts = Vec::new();
        for (n, scope) in SCOPES.iter().cycle().take(24).enumerate() {
            let id = format!("art_{n:02}");
            let (role, owner) = (dice.one_of(&["view", "edit"]), dice.one_of(&USERS));
            conn.execute(
                "INSERT INTO artifacts (id, title, summary, content_type, content, sha256, scope,
                                        scope_role, owner_user_id, created_at)
                 VALUES (?1, '', '', '', '', '', ?2, ?3, ?4, 1)",
                [&id, *scope, role, owner],
            )?;
            for user in USERS.iter().filter(|user| **user != owner) {
                let role = dice.one_of(&["", "view", "edit"]);
                conn.execute(
                    "INSERT INTO artifact_grants SELECT ?1, ?2, ?3 WHERE ?3 != ''",
                    [&id, *user, role],
                )?;
            }
            artifacts.push(id);
        }

        let mut heard = 0;
        for step in 0..400 {
            let before = all(conn, &artifacts);
            let place = crate::events::last_place(conn)?;
            let user = dice.one_of(&USERS);
            let sql = match dice.one_of(&["in", "out", "role"]) {
                "in" => "INSERT OR IGNORE INTO group_members (group_id, user_id) VALUES (?2, ?1)",
                "out" => "DELETE FROM group_members WHERE group_id = ?2 AND user_id = ?1",
                _ => "UPDATE users SET role = ?2 WHERE id = ?1",
            };
            let to = match sql.contains("role") {
                true => dice.one_of(&ROLES),
                false => dice.one_of(&GROUPS),
            };
            conn.execute(sql, [user, to])?;
            let after = all(conn, &artifacts);
            let mut expected = BTreeSet::new();
            for (user, id, access) in after.difference(&before) {
                expected.insert((user.clone(), id.clone(), access.as_str().to_string()));
            }
            for (user, id, _) in before.difference(&after) {
                if !after.iter().any(|(u, i, _)| (u, i) == (user, id)) {
                    expected.insert((user.clone(), id.clone(), "none".to_string()));
                }
            }
            let told = told(conn, place);
            let expected: Vec<_> = expected.into_iter().collect();
            assert_eq!(told, expected, "step {step}: {sql} for {user} and {to}");
            heard += told.len();
        }
        assert!(heard > 500, "{heard}");
        Ok(())
    })
    .unwrap();
}
