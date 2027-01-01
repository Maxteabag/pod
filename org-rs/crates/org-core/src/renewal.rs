//! New tokens for a device that shows its refresh token. The token is good for one exchange. Where the
//! answer is lost on its way, as with a phone that is put away at that moment, the device is left
//! with the old one and shows it again. Then it is given the same answer, for as long as nobody has
//! used what was in it. Once somebody has, a token that is shown again is in two hands.
use crate::auth::{store_device_tokens, ACCESS_TOKEN_TTL_MS, REFRESH_TOKEN_TTL_MS};
use crate::crypto::{hex_encode, now_ms, random_token_hex, sha256_hex};
use crate::ApiError;
use ring::hmac;
use rusqlite::{params, Connection};

/// What a refresh token is exchanged for. The new tokens are made from it and from a seed. So they
/// can be given again although they are written down nowhere: the server keeps the seed, and only
/// the device has the token.
fn following(refresh_token: &str, seed: &str) -> (String, String) {
    let key = hmac::Key::new(hmac::HMAC_SHA256, refresh_token.as_bytes());
    let made = |prefix: &str, digits: usize| {
        let made = hmac::sign(&key, format!("{prefix}{seed}").as_bytes());
        format!("{prefix}{}", &hex_encode(made.as_ref())[..digits])
    };
    (made("pod_at_", 48), made("pod_rt_", 64))
}

/// Exchanges a token that is good for it.
pub fn exchange(
    conn: &Connection,
    refresh_token: &str,
    user_id: &str,
    device_id: &str,
) -> Result<(String, String), ApiError> {
    let shown = sha256_hex(refresh_token.as_bytes());
    arrived(conn, &shown)?;
    let seed = random_token_hex(32);
    conn.execute(
        "UPDATE tokens SET used = 1, revoked = 1, seed = ?2 WHERE token_hash = ?1",
        [&shown, &seed],
    )?;
    let tokens = following(refresh_token, &seed);
    store_device_tokens(conn, &tokens, user_id, device_id, Some(&shown))?;
    Ok(tokens)
}

/// What the token was exchanged for, once more, and with its time begun anew. `None`: the device was
/// signed out meanwhile.
pub fn once_more(
    conn: &Connection,
    refresh_token: &str,
    seed: &str,
) -> Result<Option<(String, String)>, ApiError> {
    let tokens = following(refresh_token, seed);
    let now = now_ms();
    for (token, ttl) in [
        (&tokens.0, ACCESS_TOKEN_TTL_MS),
        (&tokens.1, REFRESH_TOKEN_TTL_MS),
    ] {
        let renewed = conn.execute(
            "UPDATE tokens SET expires_at = ?2 WHERE token_hash = ?1 AND revoked = 0",
            params![sha256_hex(token.as_bytes()), now + ttl],
        )?;
        if renewed != 1 {
            return Ok(None);
        }
    }
    Ok(Some(tokens))
}

/// Somebody has used this token, so the answer that it was in has arrived. The one before it is
/// good for nothing from now on, and without the seed nobody finds from it what came after.
pub(crate) fn arrived(conn: &Connection, token_hash: &str) -> Result<(), ApiError> {
    conn.prepare_cached(
        "UPDATE tokens SET seed = NULL
         WHERE token_hash = (SELECT follows FROM tokens WHERE token_hash = ?1)",
    )?
    .execute([token_hash])?;
    conn.prepare_cached("UPDATE tokens SET follows = NULL WHERE token_hash = ?1")?
        .execute([token_hash])?;
    Ok(())
}
