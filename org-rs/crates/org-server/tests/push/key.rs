//! The key of a phone, and what an app makes of a push that is sealed with it. It is HPKE (RFC
//! 9180) from the other end, and nothing of it is taken from the server.
#![allow(dead_code)] // No test program needs all of it.
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, CHACHA20_POLY1305};
use ring::agreement::{agree_ephemeral, EphemeralPrivateKey, UnparsedPublicKey, X25519};
use ring::hmac;
use serde_json::{json, Value};

/// The private half, which never leaves the phone.
pub struct Key(pub [u8; 32]);

fn mac(key: &[u8], text: &[&[u8]]) -> Vec<u8> {
    let key = hmac::Key::new(hmac::HMAC_SHA256, key);
    hmac::sign(&key, &text.concat()).as_ref().to_vec()
}

/// `LabeledExtract` of the standard, for the suite with this name.
fn extract(suite: &[u8], salt: &[u8], label: &str, from: &[u8]) -> Vec<u8> {
    mac(salt, &[b"HPKE-v1", suite, label.as_bytes(), from])
}

/// `LabeledExpand`, which here never needs more than one block.
fn expand(suite: &[u8], secret: &[u8], label: &str, info: &[u8], length: u8) -> Vec<u8> {
    let name = [[0, length].as_slice(), b"HPKE-v1", suite, label.as_bytes()].concat();
    let mut made = mac(secret, &[&name, info, &[1]]);
    made.truncate(length.into());
    made
}

impl Key {
    pub fn read(private: &str) -> Self {
        let private = URL_SAFE_NO_PAD.decode(private).unwrap();
        Self(private.try_into().unwrap())
    }

    fn pair(&self) -> EphemeralPrivateKey {
        // There is no other way to have it take a key that is there already.
        #[allow(deprecated)]
        let same = ring::test::rand::FixedSliceRandom { bytes: &self.0 };
        EphemeralPrivateKey::generate(&X25519, &same).unwrap()
    }

    /// What the app tells the server.
    pub fn public(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.pair().compute_public_key().unwrap())
    }

    fn open(&self, sealed: &str, about: &str) -> Value {
        let sealed = URL_SAFE_NO_PAD.decode(sealed).unwrap();
        let (sent, text) = sealed.split_at(32);
        let (own, kem) = (self.pair(), b"KEM\x00\x20");
        let both = [sent, own.compute_public_key().unwrap().as_ref()].concat();
        let agreed = agree_ephemeral(own, &UnparsedPublicKey::new(&X25519, sent), <[u8]>::to_vec);
        let shared = extract(kem, b"", "eae_prk", &agreed.unwrap());
        let shared = expand(kem, &shared, "shared_secret", &both, 32);

        let suite = b"HPKE\x00\x20\x00\x01\x00\x03";
        let nobody = extract(suite, b"", "psk_id_hash", b"");
        let info = extract(suite, b"", "info_hash", b"pod.push/1");
        let context = [[0].as_slice(), &nobody, &info].concat();
        let secret = extract(suite, &shared, "secret", b"");
        let key = expand(suite, &secret, "key", &context, 32);
        let nonce = expand(suite, &secret, "base_nonce", &context, 12);

        let key = LessSafeKey::new(UnboundKey::new(&CHACHA20_POLY1305, &key).unwrap());
        let nonce = Nonce::try_assume_unique_for_key(&nonce).unwrap();
        let mut text = text.to_vec();
        let opened = key.open_in_place(nonce, Aad::from(about), &mut text);
        serde_json::from_slice(opened.expect("sealed for this phone and this push")).unwrap()
    }

    /// Opens a push and puts everything in its place. It is then what a phone without a key gets.
    pub fn opens(&self, push: &Value) -> Value {
        let what = match push["kind"].as_str().unwrap() {
            "org-message" => "seq",
            "org-attention" => "id",
            _ => "call_id",
        };
        let about = ["kind", "org_id", "device_id", what].map(|name| match &push[name] {
            Value::Null => String::new(),
            Value::String(text) => text.clone(),
            other => other.to_string(),
        });
        let inside = self.open(push["sealed"].as_str().unwrap(), &about.join("\n"));
        let mut push = push.clone();
        let fields = push.as_object_mut().unwrap();
        fields.remove("sealed");
        // These only stood in for what was inside.
        fields.remove("body_loc_key");
        if let Some(aps) = fields.get_mut("aps") {
            aps["alert"] = json!({});
        }
        for (name, value) in inside.as_object().unwrap() {
            let shown = matches!(name.as_str(), "title" | "body");
            let place = if shown {
                &mut push["aps"]["alert"][name]
            } else {
                &mut push[name]
            };
            *place = value.clone();
        }
        push
    }
}
