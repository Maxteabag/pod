//! New tokens for a device that shows its refresh token. The token is good for one exchange. Where the
//! answer is lost on its way, as with a phone that is put away at that moment, the device is left
//! with the old one and shows it again. Then it is given others, for as long as nobody has used
//! what was given last. Once somebody has, a token from before is in two hands.
//!
//! What was given before ends each time. So whoever asked with a copy of the token holds nothing
//! that is good once the device has asked too. A device may keep an answer that came late, and the
//! refresh token in that one is taken for the one that it was given for.
use crate::auth::issue_tokens;
use crate::crypto::now_ms;
use crate::ApiError;
use rusqlite::{params, Connection, OptionalExtension};

/// A refresh token that somebody shows.
pub struct Shown {
    hash: String,
    pub user_id: Option<String>,
    pub device_id: Option<String>,
    has_run_out: bool,
    revoked: bool,
    /// Who signed the device out, where that was not the member.
    pub ended_by: Option<String>,
    used: bool,
    /// The refresh token that it was given for, until something that was given for that is used.
    follows: Option<String>,
}

/// Makes a refresh token of what a device has waited with, now that it is let in. It shows that for
/// its first tokens, and again where it never got them.
pub fn begin_with(
    conn: &Connection,
    hash: &str,
    user_id: &str,
    device_id: &str,
    until_ms: i64,
) -> Result<(), ApiError> {
    conn.execute(
        "INSERT INTO tokens (token_hash, kind, user_id, device_id, expires_at, created_at)
         VALUES (?1, 'refresh', ?2, ?3, ?4, ?5)",
        params![hash, user_id, device_id, until_ms, now_ms()],
    )?;
    Ok(())
}

/// What there is to say to it.
pub enum Renewal {
    /// Its new tokens, and whether others had been given for it before that nobody has used.
    Tokens((String, String), bool),
    /// What was given for it has been used, so two have it.
    UsedTwice,
    /// The device was signed out, or the time of the token has run out.
    Over,
}

pub fn shown(conn: &Connection, hash: &str) -> Result<Option<Shown>, ApiError> {
    // Where the device never got what was given last, it was that one that somebody ended.
    let found = conn
        .prepare_cached(
            "SELECT user_id, device_id, expires_at <= ?2, revoked, used, follows,
                    coalesce(ended_by, (SELECT max(given.ended_by) FROM tokens given
                                        WHERE given.follows = coalesce(t.follows, t.token_hash)))
             FROM tokens t WHERE token_hash = ?1 AND kind = 'refresh'",
        )?
        .query_row(params![hash, now_ms()], |row| {
            Ok(Shown {
                hash: hash.to_string(),
                user_id: row.get(0)?,
                device_id: row.get(1)?,
                has_run_out: row.get(2)?,
                revoked: row.get(3)?,
                used: row.get(4)?,
                follows: row.get(5)?,
                ended_by: row.get(6)?,
            })
        })
        .optional()?;
    Ok(found)
}

pub fn renew(
    conn: &Connection,
    shown: &Shown,
    user_id: &str,
    device_id: &str,
) -> Result<Renewal, ApiError> {
    let again = shown.used || shown.revoked;
    let asked = match &shown.follows {
        Some(before) if again => before,
        _ => &shown.hash,
    };
    if again {
        let (given, good): (i64, i64) = conn
            .prepare_cached(
                "SELECT count(*), count(nullif(revoked, 1)) FROM tokens WHERE follows = ?1",
            )?
            .query_row([asked], |row| row.try_into())?;
        if given == 0 && shown.used {
            return Ok(Renewal::UsedTwice);
        }
        if good == 0 {
            return Ok(Renewal::Over);
        }
    }
    let is_signed_in = conn
        .prepare_cached("SELECT 1 FROM devices WHERE id = ?1 AND user_id = ?2 AND revoked = 0")?
        .exists([device_id, user_id])?;
    if shown.has_run_out || !is_signed_in {
        return Ok(Renewal::Over);
    }
    if !again {
        arrived(conn, asked)?;
    }
    conn.execute(
        "UPDATE tokens SET revoked = 1, used = used OR token_hash = ?1
         WHERE token_hash = ?1 OR follows = ?1",
        [asked],
    )?;
    let tokens = issue_tokens(conn, user_id, device_id, Some(asked))?;
    Ok(Renewal::Tokens(tokens, again))
}

/// Somebody has used this token, so the answer that it was in has arrived. The refresh tokens from
/// before, and those that were given beside it, are used up with that.
pub(crate) fn arrived(conn: &Connection, hash: &str) -> Result<(), ApiError> {
    conn.prepare_cached(
        "UPDATE tokens SET follows = NULL, used = used OR (revoked AND kind = 'refresh')
         WHERE follows = (SELECT follows FROM tokens WHERE token_hash = ?1 AND revoked = 0)",
    )?
    .execute([hash])?;
    Ok(())
}
