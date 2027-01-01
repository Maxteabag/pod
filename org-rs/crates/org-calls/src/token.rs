//! What the media server and this server know each other by: signed words that hold for a minute.
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use org_core::calls::Key;
use org_core::crypto::{compact_token, constant_time_eq};
use org_core::ApiError;
use ring::{digest, hmac};
use serde::Deserialize;
use serde_json::{json, Value};

/// How long somebody has to use a way into a call. It says nothing about how long they stay.
pub const TOKEN_MS: i64 = 60_000;
/// How far the clocks of the two servers may be apart.
const SKEW_S: i64 = 60;

fn key(key: &Key) -> hmac::Key {
    hmac::Key::new(hmac::HMAC_SHA256, key.secret.as_bytes())
}

fn sign(with: &Key, claims: &Value) -> Result<String, ApiError> {
    let head = json!({"alg": "HS256", "typ": "JWT"});
    let secret = key(with);
    compact_token(&head, claims, |said| {
        Ok(hmac::sign(&secret, said).as_ref().to_vec())
    })
}

/// What one of the two is called at the media server. Nobody else is ever called this.
pub fn identity(user_id: &str, device_id: &str) -> String {
    format!("{user_id}:{device_id}")
}

/// What a run of the transcriber is called there.
pub fn scribe_identity(call_id: &str, run: &str) -> String {
    format!("scribe:{call_id}:{run}")
}

/// A way into this one call for this one device.
pub fn join(with: &Key, call_id: &str, identity: &str, now: i64) -> Result<String, ApiError> {
    let sources = ["camera", "microphone", "screen_share", "screen_share_audio"];
    let claims = json!({
        "iss": with.id,
        "sub": identity,
        "nbf": now / 1000 - SKEW_S,
        "exp": (now + TOKEN_MS) / 1000,
        "video": {
            "room": call_id,
            "roomJoin": true,
            "canPublish": true,
            "canPublishSources": sources,
            "canSubscribe": true,
            // The two talk to each other in their chat. The media server has no words of theirs.
            "canPublishData": false,
            "canUpdateOwnMetadata": false,
        },
    });
    sign(with, &claims)
}

/// A way in for the transcriber, which hears and is seen to be there, and says nothing.
pub fn join_as_scribe(
    with: &Key,
    call_id: &str,
    identity: &str,
    now: i64,
) -> Result<String, ApiError> {
    let claims = json!({
        "iss": with.id,
        "sub": identity,
        "name": "Pod transcription",
        "nbf": now / 1000 - SKEW_S,
        "exp": (now + TOKEN_MS) / 1000,
        "video": {
            "room": call_id,
            "roomJoin": true,
            "canPublish": false,
            "canSubscribe": true,
            "canPublishData": false,
            "canUpdateOwnMetadata": false,
            "hidden": false,
        },
    });
    sign(with, &claims)
}

/// Leave for this server to tell the media server something.
pub(crate) fn admin(with: &Key, room: Option<&str>, now: i64) -> Result<String, ApiError> {
    let video = match room {
        Some(room) => json!({"roomAdmin": true, "room": room}),
        None => json!({"roomCreate": true, "roomList": true}),
    };
    let claims = json!({
        "iss": with.id,
        "nbf": now / 1000 - SKEW_S,
        "exp": (now + TOKEN_MS) / 1000,
        "video": video,
    });
    sign(with, &claims)
}

#[derive(Deserialize)]
struct Claims {
    iss: String,
    exp: i64,
    #[serde(default)]
    nbf: i64,
    sha256: String,
}

/// Whether the media server itself said this, and said it just now. What it signed is the hash of
/// the very bytes that came.
pub fn is_from_server(with: &Key, token: &str, body: &[u8], now: i64) -> bool {
    let Some((said, signature)) = token.trim().rsplit_once('.') else {
        return false;
    };
    let Some((head, claims)) = said.split_once('.') else {
        return false;
    };
    let part = |text: &str| URL_SAFE_NO_PAD.decode(text).ok();
    let (Some(head), Some(claims), Some(signature)) = (part(head), part(claims), part(signature))
    else {
        return false;
    };
    // It is this kind of signature whatever the token says it is, and another kind is not read.
    let head: Value = serde_json::from_slice(&head).unwrap_or_default();
    if head["alg"] != "HS256" || hmac::verify(&key(with), said.as_bytes(), &signature).is_err() {
        return false;
    }
    let Ok(claims) = serde_json::from_slice::<Claims>(&claims) else {
        return false;
    };
    let hash = STANDARD.encode(digest::digest(&digest::SHA256, body));
    let now = now / 1000;
    claims.iss == with.id
        && now <= claims.exp + SKEW_S
        && now >= claims.nbf - SKEW_S
        && constant_time_eq(hash.as_bytes(), claims.sha256.as_bytes())
}
