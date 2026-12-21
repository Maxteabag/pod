//! Privacy primitives shared by the Host and paired clients.
#![forbid(unsafe_code)]

pub mod attestation;
pub mod device_key;
pub mod hosting;
pub mod provider;
pub mod skr;
pub mod tunnel;
pub mod vault;

pub use provider::PodProviderManifest;

use ring::{aead, hkdf, rand};
use std::fmt;
use zeroize::Zeroizing;

#[derive(Debug)]
pub enum Error {
    Format,
    Authentication,
    Sequence,
    Random,
    Limit,
    Policy,
    ReleaseDenied,
    Sidecar,
    Io(std::io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Format => f.write_str("invalid privacy protocol format"),
            Self::Authentication => f.write_str("privacy authentication failed"),
            Self::Sequence => f.write_str("invalid privacy frame sequence"),
            Self::Random => f.write_str("secure randomness unavailable"),
            Self::Limit => f.write_str("privacy protocol limit reached"),
            Self::Policy => f.write_str("attestation policy rejected"),
            Self::ReleaseDenied => f.write_str("secure key release denied (403)"),
            Self::Sidecar => f.write_str("secure key release sidecar failed"),
            Self::Io(error) => write!(f, "privacy storage I/O failed: {error}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

pub type Result<T> = std::result::Result<T, Error>;
type Secret = Zeroizing<[u8; 32]>;

fn random<const N: usize>() -> Result<[u8; N]> {
    rand::generate(&rand::SystemRandom::new())
        .map(rand::Random::expose)
        .map_err(|_| Error::Random)
}

fn random_secret() -> Result<Secret> {
    use rand::SecureRandom;
    let mut key = Zeroizing::new([0; 32]);
    rand::SystemRandom::new()
        .fill(key.as_mut())
        .map_err(|_| Error::Random)?;
    Ok(key)
}

struct KeyLength;

impl hkdf::KeyType for KeyLength {
    fn len(&self) -> usize {
        32
    }
}

fn derive(salt: &[u8], material: &[u8], info: &[&[u8]]) -> Result<Secret> {
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(material);
    let mut key = Zeroizing::new([0; 32]);
    prk.expand(info, KeyLength)
        .and_then(|okm| okm.fill(key.as_mut()))
        .map_err(|_| Error::Format)?;
    Ok(key)
}

fn cipher(key: &Secret) -> Result<aead::LessSafeKey> {
    aead::UnboundKey::new(&aead::CHACHA20_POLY1305, key.as_ref())
        .map(aead::LessSafeKey::new)
        .map_err(|_| Error::Format)
}

fn encrypt(key: &Secret, nonce: [u8; 12], aad: &[u8], message: &[u8]) -> Result<Vec<u8>> {
    let mut ciphertext = Zeroizing::new(message.to_vec());
    cipher(key)?
        .seal_in_place_separate_tag(
            aead::Nonce::assume_unique_for_key(nonce),
            aead::Aad::from(aad),
            ciphertext.as_mut(),
        )
        .map(|tag| {
            ciphertext.extend_from_slice(tag.as_ref());
            std::mem::take(&mut *ciphertext)
        })
        .map_err(|_| Error::Limit)
}

fn decrypt(
    key: &Secret,
    nonce: [u8; 12],
    aad: &[u8],
    ciphertext: &[u8],
) -> Result<Zeroizing<Vec<u8>>> {
    let mut plaintext = Zeroizing::new(ciphertext.to_vec());
    let size = cipher(key)?
        .open_in_place(
            aead::Nonce::assume_unique_for_key(nonce),
            aead::Aad::from(aad),
            plaintext.as_mut(),
        )
        .map_err(|_| Error::Authentication)?
        .len();
    // Zeroize owns the full allocation, including truncated capacity.
    plaintext.truncate(size);
    Ok(plaintext)
}
