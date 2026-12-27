//! The slug of a group that an identity provider names. Access is granted by slug, so two groups
//! must not get the same one because what tells their names apart is not kept in it.
use crate::ApiError;
use crate::{bump_policy_revision_conn, get_meta_conn, record_audit, set_meta_conn, sha256_hex};
use rusqlite::{params, Connection, Transaction, TransactionBehavior};
use serde_json::json;

/// What a name without an ASCII letter or digit is called by.
const NAMELESS: &str = "group";
const HASH_LEN: usize = 12;
/// A slug with its hash stays within the 64 characters that a shared scope may have.
const BASE_LEN: usize = 48;
const DONE: &str = "group_slugs_unique";

/// The letters and digits of a name, which "C++" and "C#" have in common.
fn letters_and_digits(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.truncate(out.trim_end_matches('-').len());
    out
}

fn ends_in_hash(slug: &str) -> bool {
    slug.rsplit_once('-').is_some_and(|(_, end)| {
        end.len() == HASH_LEN
            && end
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// Names that differ in case, or in which of space, `-` and `_` parts their words, are one group.
/// Any other name carries a hash of itself, and so does one that looks as if it did.
pub fn group_slug(name: &str) -> String {
    let name = name.trim();
    let base = letters_and_digits(name);
    let plain = name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name.ends_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b' ' | b'-' | b'_'));
    if plain && !ends_in_hash(&base) {
        return base;
    }
    let hash = sha256_hex(name.to_ascii_lowercase().as_bytes());
    let base = match base.get(..BASE_LEN).unwrap_or(&base) {
        "" => NAMELESS,
        some => some.trim_end_matches('-'),
    };
    format!("{base}-{}", &hash[..HASH_LEN])
}

struct Move {
    id: String,
    name: String,
    from: String,
    to: String,
    members: i64,
}

/// The groups whose slug was made of their name and may stand for another name too. One that an
/// administrator gave its slug keeps it.
fn moves(conn: &Connection) -> Result<Vec<Move>, ApiError> {
    let mut stmt = conn.prepare(
        "SELECT id, name, slug, (SELECT COUNT(*) FROM group_members WHERE group_id = groups.id)
         FROM groups WHERE slug != name AND id NOT IN
             (SELECT resource FROM audit_log WHERE action = 'group.create')
         ORDER BY created_at, id",
    )?;
    let groups = stmt
        .query_map([], |r| {
            Ok(Move {
                id: r.get(0)?,
                name: r.get(1)?,
                from: r.get(2)?,
                to: String::new(),
                members: r.get(3)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut out = Vec::new();
    for mut group in groups {
        let made = match letters_and_digits(group.name.trim()) {
            base if base.is_empty() => NAMELESS.to_string(),
            base => base,
        };
        group.to = group_slug(&group.name);
        if group.from != made || group.from == group.to {
            continue;
        }
        let taken: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM groups WHERE slug = ?1)",
            [&group.to],
            |r| r.get(0),
        )?;
        if taken || out.iter().any(|other: &Move| other.to == group.to) {
            // A second group of the very same name: its ID tells it apart.
            group.to = group_slug(&format!("{}#{}", group.name, group.id));
        }
        out.push(group);
    }
    Ok(out)
}

/// Everything that refers to the group follows it. The usage ledger and the audit log keep what
/// they recorded.
fn rename(conn: &Connection, group: &Move) -> Result<(), ApiError> {
    let (from, to) = (&group.from, &group.to);
    for table in [
        "skills",
        "mcp_servers",
        "routing_policies",
        "artifacts",
        "skill_proposals",
        "skill_subscriptions",
    ] {
        conn.execute(
            &format!("UPDATE {table} SET scope = 'group:' || ?2 WHERE scope = 'group:' || ?1"),
            params![from, to],
        )?;
    }
    for table in ["managed_hosts", "rooms", "shared_agents"] {
        conn.execute(
            &format!("UPDATE {table} SET group_slug = ?2 WHERE group_slug = ?1"),
            params![from, to],
        )?;
    }
    for table in ["invites", "runners"] {
        conn.execute(
            &format!(
                "UPDATE {table} SET groups_json =
                     (SELECT json_group_array(CASE value WHEN ?1 THEN ?2 ELSE value END)
                      FROM json_each(groups_json))
                 WHERE CASE WHEN json_valid(groups_json)
                     THEN EXISTS(SELECT 1 FROM json_each(groups_json) WHERE value = ?1)
                     ELSE 0 END"
            ),
            params![from, to],
        )?;
    }
    conn.execute(
        "UPDATE groups SET slug = ?2 WHERE id = ?1",
        params![group.id, to],
    )?;
    // Who came in by another name of the same slug cannot be told apart here. The next sign-in
    // through the provider puts them right; the count says which groups are worth a look.
    record_audit(
        conn,
        None,
        "group.slug_change",
        &group.id,
        "success",
        &json!({"from": from, "to": to, "members": group.members}),
    )?;
    Ok(())
}

/// Once per database: groups that got their slug before names were told apart get one of their own.
pub(crate) fn migrate(conn: &Connection) -> Result<(), ApiError> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    if get_meta_conn(&tx, DONE)?.is_some() {
        return Ok(());
    }
    let moves = moves(&tx)?;
    if !moves.is_empty() {
        // These see a new slug as another group, or as other content: they revoke the credential
        // of its Host, close its desk, withdraw what it published. The group is the same one.
        let triggers = tx
            .prepare(
                "SELECT name, sql FROM sqlite_master WHERE type = 'trigger'
                 AND tbl_name IN ('groups','managed_hosts','skills','artifacts')
                 AND substr(name, 1, 8) != 'control_'",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<Vec<(String, String)>, _>>()?;
        for (name, _) in &triggers {
            tx.execute_batch(&format!("DROP TRIGGER \"{name}\""))?;
        }
        for group in &moves {
            rename(&tx, group)?;
        }
        for (_, sql) in &triggers {
            tx.execute_batch(sql)?;
        }
        bump_policy_revision_conn(&tx)?;
    }
    set_meta_conn(&tx, DONE, "1")?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
#[path = "group_slug/tests.rs"]
mod tests;
