//! Who the members are to each other: a name, a few words and a picture. They choose these
//! themselves; what the organization decides of them, their role and their groups, is beside it.
use crate::{ApiError, Principal, Role};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde_json::{json, Value};

/// Told to every member and to no guest. `people.sql` writes it.
pub const MEMBER_UPDATED: &str = "member_updated";

const NAME_CHARS: usize = 80;
pub const BIO_CHARS: usize = 2000;

/// What is not seen, or turns around what is beside it. One name could pass for another by it.
pub fn is_hidden(ch: char) -> bool {
    ch.is_control()
        || matches!(ch, '\u{061C}' | '\u{200B}' | '\u{200E}' | '\u{200F}'
            | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}' | '\u{E0000}'..='\u{E007F}')
}

/// A name that a member chose.
pub fn chosen_name(raw: &str) -> Result<String, ApiError> {
    let name = raw.trim();
    if name.is_empty() || name.chars().count() > NAME_CHARS || name.contains(is_hidden) {
        return Err(ApiError::bad_request(
            "invalid_display_name",
            "a name has 1 to 80 visible characters",
        ));
    }
    Ok(name.to_string())
}

/// What a Host calls one of its agents.
pub fn agent_name(raw: &str) -> Result<String, ApiError> {
    chosen_name(raw).map_err(|_| {
        ApiError::bad_request(
            "invalid_agent_name",
            "the name of an agent has 1 to 80 visible characters",
        )
    })
}

/// The words that a member chose, in lines if they like.
pub fn chosen_bio(raw: &str) -> Result<String, ApiError> {
    let bio = raw.replace("\r\n", "\n").trim().to_string();
    let hidden = |ch| is_hidden(ch) && !matches!(ch, '\n' | '\t');
    if bio.chars().count() > BIO_CHARS || bio.contains(hidden) {
        return Err(ApiError::bad_request(
            "invalid_bio",
            format!("a bio has at most {BIO_CHARS} characters, and no hidden ones"),
        ));
    }
    Ok(bio)
}

/// A name that an administrator, a directory or an identity provider gave, made fit to show.
/// Nobody is there to be asked for a better one, so the address stands in where nothing is left.
pub fn given_name(raw: &str, email: &str) -> String {
    let visible = |text: &str| -> String {
        let seen: String = text.chars().filter(|ch| !is_hidden(*ch)).collect();
        let cut: String = seen.trim().chars().take(NAME_CHARS).collect();
        cut.trim_end().to_string()
    };
    let names = [visible(raw), visible(email)];
    let name = names.into_iter().find(|name| !name.is_empty());
    name.unwrap_or_else(|| "member".to_string())
}

/// Takes over the name that a directory has, unless the member chose one. The name that stands is
/// the answer.
pub fn rename(conn: &Connection, user_id: &str, given: &str) -> Result<String, ApiError> {
    conn.execute(
        "UPDATE users SET display_name = ?2, profile_revision = profile_revision + 1
         WHERE id = ?1 AND display_name_own = 0 AND display_name != ?2",
        [user_id, given],
    )?;
    let name = conn.query_row(
        "SELECT display_name FROM users WHERE id = ?1",
        [user_id],
        |row| row.get(0),
    )?;
    Ok(name)
}

/// A member as the others see them.
#[derive(Debug, Clone)]
pub struct Profile {
    pub user_id: String,
    pub display_name: String,
    pub bio: String,
    pub role: String,
    pub active: bool,
    pub groups: Vec<String>,
    pub avatar_media_id: Option<String>,
    pub revision: u64,
}

/// The columns of a [`Profile`], of `users u`.
const COLUMNS: &str = "u.id, u.display_name, u.bio, u.role, u.active, u.avatar_media_id,
    u.profile_revision,
    (SELECT json_group_array(g.slug ORDER BY g.slug) FROM group_members m
     JOIN groups g ON g.id = m.group_id WHERE m.user_id = u.id)";

impl Profile {
    fn from_row(row: &Row<'_>) -> rusqlite::Result<Self> {
        let groups: String = row.get(7)?;
        Ok(Self {
            user_id: row.get(0)?,
            display_name: row.get(1)?,
            bio: row.get(2)?,
            role: row.get(3)?,
            active: row.get(4)?,
            avatar_media_id: row.get(5)?,
            revision: row.get(6)?,
            groups: serde_json::from_str(&groups).unwrap_or_default(),
        })
    }

    pub fn load(conn: &Connection, user_id: &str) -> Result<Option<Self>, ApiError> {
        let sql = format!("SELECT {COLUMNS} FROM users u WHERE u.id = ?1");
        let found = conn.prepare_cached(&sql)?;
        let mut found = found;
        Ok(found.query_row([user_id], Self::from_row).optional()?)
    }

    pub fn status(&self) -> &'static str {
        if self.active {
            "active"
        } else {
            "inactive"
        }
    }

    /// Where the picture is, from the address of the organization on. Another picture has another
    /// address, so that nobody shows the old one from their cache.
    pub fn avatar_url(&self) -> Option<String> {
        let media = self.avatar_media_id.as_deref()?;
        let id = media.strip_prefix("med_").unwrap_or(media);
        let version = id.get(..8).unwrap_or(id);
        Some(format!("/v1/members/{}/avatar?v={version}", self.user_id))
    }

    pub fn described(&self) -> Value {
        json!({
            "user_id": self.user_id,
            "kind": "human",
            "display_name": self.display_name,
            "bio": self.bio,
            "role": self.role,
            "status": self.status(),
            "groups": self.groups,
            "avatar_media_id": self.avatar_media_id,
            "avatar_url": self.avatar_url(),
            "profile_revision": self.revision,
        })
    }
}

/// The active members after `after`, a name and an ID, whose name has `q` in it. Guests are not
/// among them.
pub fn page(
    conn: &Connection,
    q: Option<&str>,
    after: Option<&(String, String)>,
    limit: usize,
) -> Result<Vec<Profile>, ApiError> {
    let q = q.map(str::to_lowercase);
    let (name, id) = after.map(|(name, id)| (name.as_str(), id.as_str())).unzip();
    let sql = format!(
        "SELECT {COLUMNS} FROM users u
         WHERE u.active != 0 AND u.role != ?1 AND (?2 IS NULL
             OR u.display_name > ?2 COLLATE NOCASE
             OR (u.display_name = ?2 COLLATE NOCASE AND u.id > ?3))
         ORDER BY u.display_name COLLATE NOCASE, u.id"
    );
    let mut stmt = conn.prepare_cached(&sql)?;
    let mut rows = stmt.query(params![Role::ExternalGuest.as_str(), name, id])?;
    let mut found = Vec::new();
    while let Some(row) = rows.next()? {
        let profile = Profile::from_row(row)?;
        let named = |q: &String| profile.display_name.to_lowercase().contains(q);
        if q.as_ref().is_none_or(named) {
            found.push(profile);
        }
        if found.len() == limit {
            break;
        }
    }
    Ok(found)
}

/// Whether the caller may know of this member. A guest knows those it shares a room with: who is
/// in it, who comes in by their group, and who has written there.
pub fn may_know(conn: &Connection, reader: &Principal, user_id: &str) -> Result<bool, ApiError> {
    if !reader.is_external_guest() || reader.user_id == user_id {
        return Ok(true);
    }
    let shared = conn
        .prepare_cached(
            "SELECT 1 FROM room_members guest JOIN rooms r ON r.id = guest.room_id
             WHERE guest.user_id = ?1 AND (
                 EXISTS (SELECT 1 FROM room_members m WHERE m.room_id = r.id AND m.user_id = ?2)
                 OR EXISTS (SELECT 1 FROM group_members m JOIN groups g ON g.id = m.group_id
                            WHERE g.slug = r.group_slug AND m.user_id = ?2)
                 OR EXISTS (SELECT 1 FROM room_messages said
                            WHERE said.room_id = r.id AND said.from_user_id = ?2))",
        )?
        .exists([&reader.user_id, user_id])?;
    Ok(shared)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_given_name_is_cut_to_what_can_be_shown() {
        let email = "alice@example.test";
        for (given, shown) in [
            ("  alice b ", "alice b"),
            ("\u{202e}ecila\u{0}", "ecila"),
            ("\u{200b}", email),
            ("", email),
        ] {
            assert_eq!(given_name(given, email), shown);
        }
        let long = format!("{} b", "a".repeat(79));
        assert_eq!(given_name(&long, email), "a".repeat(79));
        assert_eq!(given_name("", "\u{200b}"), "member");
        // Whatever is made fit is one that a member could have chosen.
        for given in ["\u{202e}ecila\u{0}", &long, "å".repeat(200).as_str()] {
            chosen_name(&given_name(given, email)).unwrap();
        }
    }
}
