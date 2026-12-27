//! The groups an identity provider names, at a sign-in or through SCIM.
use org_core::{group_slug::group_slug, ApiError};
use rusqlite::{params, Connection, OptionalExtension};

/// The group of this name. Failing that the one with its slug, which an administrator may have
/// made under a longer name.
pub(crate) fn find(conn: &Connection, name: &str) -> Result<Option<String>, ApiError> {
    Ok(conn
        .query_row(
            "SELECT id FROM groups WHERE slug = ?1 OR LOWER(TRIM(name)) = LOWER(?2)
             ORDER BY LOWER(TRIM(name)) = LOWER(?2) DESC, slug = ?1 DESC, created_at, id LIMIT 1",
            params![group_slug(name), name.trim()],
            |r| r.get(0),
        )
        .optional()?)
}

pub(crate) fn find_or_create(conn: &Connection, name: &str, now: i64) -> Result<String, ApiError> {
    if let Some(id) = find(conn, name)? {
        return Ok(id);
    }
    let id = format!("grp_{}", uuid::Uuid::new_v4().simple());
    conn.execute(
        "INSERT INTO groups (id, slug, name, data_classification, policy_json, created_at)
         VALUES (?1, ?2, ?3, 'internal', '{}', ?4)",
        params![id, group_slug(name), name.trim(), now],
    )?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sign_in_joins_the_group_it_names_and_no_other() {
        let db = org_core::Db::open_in_memory().unwrap();
        db.with_conn(|c| {
            let join = |name: &str| find_or_create(c, name, 1).unwrap();
            let (cpp, sharp, plain) = (join("C++"), join("C#"), join("C"));
            assert!(cpp != sharp && sharp != plain && cpp != plain);
            for (name, id) in [
                ("C++", &cpp),
                (" c++ ", &cpp),
                ("C#", &sharp),
                ("c", &plain),
            ] {
                assert_eq!(&join(name), id, "{name}");
            }
            // The provider may name the slug of a group that has a longer name here,
            c.execute_batch(
                "INSERT INTO groups(id,slug,name,created_at) VALUES ('eng','eng','Engineering',1),
                     ('named','other','Ops',2), ('slugged','ops','Operations',1)",
            )?;
            assert_eq!(join("Eng"), "eng");
            // but the one of that very name comes first.
            assert_eq!(join("ops"), "named");
            Ok(())
        })
        .unwrap();
    }
}
