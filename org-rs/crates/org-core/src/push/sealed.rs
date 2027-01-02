//! Seals what only one phone is to read: HPKE (RFC 9180) in its base mode, out of X25519,
//! HKDF-SHA256 and ChaCha20-Poly1305. iOS opens it by itself.
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305};
use ring::agreement::{agree_ephemeral, EphemeralPrivateKey, UnparsedPublicKey, X25519};
use ring::hmac;
use ring::rand::SystemRandom;
use serde_json::Value;

/// What it is sealed for, and in which form.
const INFO: &[u8] = b"pod.push/1";
/// What is sealed is so many bytes long, or twice as many, and so on. Its length says no more.
const STEP: usize = 512;
/// How the standard calls these ways: that by which both have the same key, and all of them.
const KEM: &[u8] = b"HPKE-v1KEM\x00\x20";
const SUITE: &[u8] = b"HPKE-v1HPKE\x00\x20\x00\x01\x00\x03";

/// The standard makes every key out of this: HMAC-SHA256.
fn mac(key: &[u8], text: &[&[u8]]) -> hmac::Tag {
    let key = hmac::Key::new(hmac::HMAC_SHA256, key);
    hmac::sign(&key, &text.concat())
}

/// Seals `inside` for the phone that gave this key. It opens only together with `about`, which the
/// phone has to know. `None`: that is no key.
pub fn seal(key: &str, about: &str, inside: &Value) -> Option<String> {
    let phone = UnparsedPublicKey::new(&X25519, URL_SAFE_NO_PAD.decode(key).ok()?);
    let own = EphemeralPrivateKey::generate(&X25519, &SystemRandom::new()).ok()?;
    let sent = own.compute_public_key().ok()?;
    let shared = agree_ephemeral(own, &phone, |agreed| {
        let secret = mac(b"", &[KEM, b"eae_prk", agreed]);
        let both = [sent.as_ref(), phone.as_ref()].concat();
        mac(
            secret.as_ref(),
            &[&[0, 32], KEM, b"shared_secret", &both, &[1]],
        )
    });
    let secret = mac(shared.ok()?.as_ref(), &[SUITE, b"secret"]);
    // No key that both had before, and so no name of one.
    let nobody = mac(b"", &[SUITE, b"psk_id_hash"]);
    let info = mac(b"", &[SUITE, b"info_hash", INFO]);
    let context = [[0].as_slice(), nobody.as_ref(), info.as_ref()].concat();
    let made = |name: &[u8], length: u8| {
        mac(
            secret.as_ref(),
            &[&[0, length], SUITE, name, &context, &[1]],
        )
    };
    let key = UnboundKey::new(&CHACHA20_POLY1305, made(b"key", 32).as_ref()).ok()?;
    let nonce = Nonce::try_assume_unique_for_key(&made(b"base_nonce", 12).as_ref()[..12]).ok()?;

    let mut text = inside.to_string().into_bytes();
    text.resize(text.len().next_multiple_of(STEP), b' ');
    let key = LessSafeKey::new(key);
    key.seal_in_place_append_tag(nonce, Aad::from(about), &mut text)
        .ok()?;
    Some(URL_SAFE_NO_PAD.encode([sent.as_ref(), &text].concat()))
}
