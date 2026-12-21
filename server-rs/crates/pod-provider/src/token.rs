use crate::{Error, Result};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use ring::{
    hmac,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub(crate) struct Claims {
    pub user: String,
    pub pod: String,
    pub provider: String,
    pub epoch: String,
    pub expires: u64,
}
pub(crate) fn nonce() -> Result<String> {
    let mut raw = [0; 24];
    SystemRandom::new()
        .fill(&mut raw)
        .map_err(|_| Error::Storage)?;
    Ok(B64.encode(raw))
}
pub(crate) fn sign(key: &hmac::Key, claims: &Claims) -> Result<String> {
    let data = B64.encode(serde_json::to_vec(claims).map_err(|_| Error::Storage)?);
    let tag = hmac::sign(key, data.as_bytes());
    Ok(format!("{data}.{}", B64.encode(tag)))
}
pub(crate) fn verify(key: &hmac::Key, raw: &str, now: u64) -> Result<Claims> {
    let (data, tag) = raw.split_once('.').ok_or(Error::Unauthorized)?;
    hmac::verify(
        key,
        data.as_bytes(),
        &B64.decode(tag).map_err(|_| Error::Unauthorized)?,
    )
    .map_err(|_| Error::Unauthorized)?;
    let claims: Claims =
        serde_json::from_slice(&B64.decode(data).map_err(|_| Error::Unauthorized)?)
            .map_err(|_| Error::Unauthorized)?;
    if claims.expires <= now {
        return Err(Error::Unauthorized);
    }
    Ok(claims)
}

#[test]
fn expiration_is_exclusive() {
    let key = hmac::Key::new(hmac::HMAC_SHA256, &[9; 32]);
    let claims = Claims {
        user: "a".into(),
        pod: "b".into(),
        epoch: "c".into(),
        provider: "d".into(),
        expires: 40,
    };
    let Ok(raw) = sign(&key, &claims) else {
        panic!()
    };
    assert!(verify(&key, &raw, 39).is_ok());
    assert!(matches!(verify(&key, &raw, 40), Err(Error::Unauthorized)));
    assert!(verify(&hmac::Key::new(hmac::HMAC_SHA256, &[0; 32]), &raw, 39).is_err());
}
