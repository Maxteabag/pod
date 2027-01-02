//! What a member decides for themselves. Everybody starts with the first word of each setting.
//! Another one is theirs to choose, on an app that may read their direct messages, and nobody
//! chooses it for them.
use crate::{hosts, now_ms, ApiError, Principal};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

/// Something that a member decides, with its words. The first one holds until they do.
pub struct Setting {
    name: &'static str,
    words: &'static [&'static str],
}

/// Whether somebody who signs in as the member reads their direct messages at once.
pub const NEW_DEVICES: Setting = Setting {
    name: "new_devices",
    words: &["ask", "open"],
};

/// Whether the Hosts that work for the member read all of their direct messages, or only those that
/// an agent was let into.
pub const AGENTS_READ_CHATS: Setting = Setting {
    name: "agents_read_chats",
    words: &["invited", "all"],
};

/// Whether something is taken out of what the member shares where it looks like a key, a password
/// or a path, or it stays as it is.
pub const BEFORE_SHARING: Setting = Setting {
    name: "before_sharing",
    words: &["clean", "keep"],
};

/// What the member leaves to their agents: to let an agent into a direct message of theirs, or take
/// one out.
pub const SEAT: Setting = Setting::of_act("seat", &["always", "asked", "never"]);
/// To ring somebody. Their app and their Host go by this one, and the server does not see it.
pub const CALL: Setting = Setting::of_act("call", &["always", "asked", "never"]);
/// To share something from a direct message with others.
pub const SHARE: Setting = Setting::of_act("share", &["always", "asked", "never"]);
/// To write a message in their name.
pub const WRITE: Setting = Setting::of_act("write", &["asked", "never", "always"]);
/// To use their app and change there what only they decide. The app goes by this one.
pub const DECIDE: Setting = Setting::of_act("decide", &["always", "asked", "never"]);

pub const ACTS: [&Setting; 5] = [&SEAT, &CALL, &SHARE, &WRITE, &DECIDE];

struct Decided {
    word: String,
    /// From when on the device read their messages on which they decided it.
    from_ms: i64,
    at: i64,
}

impl Setting {
    /// Whether an agent may do this for the member: never, when they ask it to, or also by itself.
    /// Agents can do everything from the start, and only what goes out under the member's own name
    /// waits until they ask for it.
    const fn of_act(name: &'static str, words: &'static [&'static str]) -> Self {
        Self { name, words }
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    fn decided(&self, conn: &Connection, user_id: &str) -> Result<Option<Decided>, ApiError> {
        let found = conn
            .prepare_cached(
                "SELECT word, from_ms, decided_at FROM member_settings
                 WHERE user_id = ?1 AND name = ?2",
            )?
            .query_row([user_id, self.name], |row| {
                Ok(Decided {
                    word: row.get(0)?,
                    from_ms: row.get(1)?,
                    at: row.get(2)?,
                })
            })
            .optional()?;
        Ok(found)
    }

    pub fn word(&self, conn: &Connection, user_id: &str) -> Result<String, ApiError> {
        let decided = self.decided(conn, user_id)?;
        Ok(decided.map_or_else(|| self.words[0].to_string(), |decided| decided.word))
    }

    /// What the member decided, if it is this word.
    fn opened(
        &self,
        conn: &Connection,
        user_id: &str,
        word: &str,
    ) -> Result<Option<Decided>, ApiError> {
        let decided = self.decided(conn, user_id)?;
        Ok(decided.filter(|decided| decided.word == word))
    }

    pub fn check(&self, word: &str) -> Result<(), ApiError> {
        if self.words.contains(&word) {
            return Ok(());
        }
        let words = self.words.join("' or '");
        Err(ApiError::bad_request(
            "invalid_settings",
            format!("{} is '{words}'", self.name),
        ))
    }

    /// Keeps what the member decided on this device. Tells whether that is something else than
    /// before.
    pub fn decide(
        &self,
        conn: &Connection,
        person: &Principal,
        word: &str,
    ) -> Result<bool, ApiError> {
        let before = self.word(conn, &person.user_id)?;
        // Said again on a device that reads more, it opens as much as that one reads.
        conn.execute(
            "INSERT INTO member_settings (user_id, name, word, from_ms, decided_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (user_id, name) DO UPDATE SET
                 from_ms = iif(word = excluded.word, min(from_ms, excluded.from_ms),
                               excluded.from_ms),
                 decided_at = iif(word = excluded.word, decided_at, excluded.decided_at),
                 word = excluded.word",
            params![
                person.user_id,
                self.name,
                word,
                person.private_from_ms,
                now_ms()
            ],
        )?;
        Ok(before != word)
    }
}

/// From when on a device reads the direct messages of this member that signs in now. `None`: it
/// waits until they allow it.
pub fn new_device_reads_from(conn: &Connection, user_id: &str) -> Result<Option<i64>, ApiError> {
    let opened = NEW_DEVICES.opened(conn, user_id, "open")?;
    Ok(opened.map(|opened| opened.from_ms))
}

/// From when on this Host reads the direct messages of its owner without a seat. `None`: it needs
/// one in each of them.
pub fn host_reads_from(conn: &Connection, host: &Principal) -> Result<Option<i64>, ApiError> {
    let Some(opened) = AGENTS_READ_CHATS.opened(conn, &host.user_id, "all")? else {
        return Ok(None);
    };
    let serves = hosts::serves_from(conn, host)?;
    Ok(serves.map(|from| from.max(opened.from_ms)))
}

/// A member whose agents may all read their direct messages, in the words in which the other
/// person is told of it.
#[derive(Debug, PartialEq, Eq)]
pub struct OpenToAgents {
    pub user_id: String,
    /// Since when it is as it is now.
    pub since_ms: i64,
    /// Whether the organization runs one of the Hosts that read along, for then its administrators
    /// can read what that one reads.
    pub on_managed_host: bool,
}

/// `None`: only those of their agents read a conversation that were let into it.
pub fn open_to_agents(conn: &Connection, user_id: &str) -> Result<Option<OpenToAgents>, ApiError> {
    let Some(opened) = AGENTS_READ_CHATS.opened(conn, user_id, "all")? else {
        return Ok(None);
    };
    let managed = hosts::managed_since(conn, user_id)?;
    Ok(Some(OpenToAgents {
        user_id: user_id.to_string(),
        since_ms: managed.map_or(opened.at, |since| since.max(opened.at)),
        on_managed_host: managed.is_some(),
    }))
}

/// Whether the member wants nothing taken out of what they share.
pub fn shares_as_it_is(conn: &Connection, user_id: &str) -> Result<bool, ApiError> {
    Ok(BEFORE_SHARING.opened(conn, user_id, "keep")?.is_some())
}

/// All of them, as the member is told and a Host of theirs.
pub fn described(conn: &Connection, user_id: &str) -> Result<Value, ApiError> {
    let mut acts = json!({});
    for act in ACTS {
        acts[act.name] = json!(act.word(conn, user_id)?);
    }
    Ok(json!({
        "new_devices": NEW_DEVICES.word(conn, user_id)?,
        "agents_read_chats": AGENTS_READ_CHATS.word(conn, user_id)?,
        "before_sharing": BEFORE_SHARING.word(conn, user_id)?,
        "agents_may": acts,
    }))
}
