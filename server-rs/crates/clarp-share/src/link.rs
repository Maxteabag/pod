//! The link, and what is made from its key.
//!
//! All of it is letters and digits: a chat app takes a `-` or a `_` at the end of a link for
//! punctuation, or makes the text between two of them slanted.

use std::fmt;

use ring::rand::{SecureRandom as _, SystemRandom};
use ring::{error::Unspecified, hkdf};
use sha2::{Digest as _, Sha256};

const DIGITS: &[u8; 62] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
/// 128 bits and 256 bits, as letters and digits.
const ID_LEN: usize = 22;
const KEY_LEN: usize = 43;
/// The link as the page hands it to the app.
const IN_THE_APP: &str = "pod://share/";

/// These bytes as a number, in letters and digits, always as many.
fn written<const N: usize>(mut bytes: [u8; N], len: usize) -> String {
    let mut digits = vec![b'0'; len];
    for digit in digits.iter_mut().rev() {
        let mut rest = 0u32;
        for byte in &mut bytes {
            let now = rest * 256 + u32::from(*byte);
            *byte = u8::try_from(now / 62).unwrap_or(u8::MAX);
            rest = now % 62;
        }
        *digit = DIGITS[rest as usize];
    }
    digits.into_iter().map(char::from).collect()
}

fn random<const N: usize>() -> Result<[u8; N], Unspecified> {
    let mut bytes = [0; N];
    SystemRandom::new().fill(&mut bytes)?;
    Ok(bytes)
}

/// The SHA-256 of a token, which is all the server keeps of it.
pub fn hash(token: &str) -> String {
    format!("{:x}", Sha256::digest(token.as_bytes()))
}

/// A secret this Host makes for itself: what it ends its link with, or goes on with a download.
#[derive(Clone, PartialEq, Eq)]
pub struct Token(String);

impl Token {
    /// A new one.
    ///
    /// # Errors
    /// The system gives no random numbers.
    pub fn new() -> Result<Self, Unspecified> {
        Ok(Self(written(random::<32>()?, KEY_LEN)))
    }

    /// One that was written down.
    pub fn kept(text: &str) -> Option<Self> {
        all_digits(text, KEY_LEN).then(|| Self(text.to_owned()))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn hash(&self) -> String {
        hash(&self.0)
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(..)")
    }
}

fn all_digits(text: &str, len: usize) -> bool {
    text.len() == len && text.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

/// Why a text is no link to open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotALink {
    /// It is something else.
    Other,
    /// It is a share link of a place this Host does not ask.
    Elsewhere,
    /// It is one without the whole of its key.
    Cut,
}

/// A link to one shared artifact.
#[derive(Clone, PartialEq, Eq)]
pub struct Link {
    id: String,
    key: String,
}

impl Link {
    /// A new one, which nobody has yet.
    ///
    /// # Errors
    /// The system gives no random numbers.
    pub fn new() -> Result<Self, Unspecified> {
        Ok(Self {
            id: written(random::<16>()?, ID_LEN),
            key: written(random::<32>()?, KEY_LEN),
        })
    }

    /// The link this text is, where it is one of `origins` (`https://host`) or comes from the
    /// page. What follows the key, such as the full stop of a sentence, is not part of it.
    ///
    /// # Errors
    /// Why it is none.
    pub fn read(text: &str, origins: &[&str]) -> Result<Self, NotALink> {
        let text = text.trim();
        let ours = origins.iter().find_map(|origin| {
            text.strip_prefix(origin.trim_end_matches('/'))?
                .strip_prefix("/s/")
        });
        let rest = match ours.or_else(|| text.strip_prefix(IN_THE_APP)) {
            Some(rest) => rest,
            None => {
                let elsewhere = text
                    .strip_prefix("https://")
                    .and_then(|rest| rest.split_once("/s/"))
                    .and_then(|(_, rest)| rest.split_once('#'))
                    .is_some_and(|(id, _)| all_digits(id, ID_LEN));
                return Err(if elsewhere {
                    NotALink::Elsewhere
                } else {
                    NotALink::Other
                });
            }
        };
        let (id, key) = rest.split_once('#').unwrap_or((rest, ""));
        if !all_digits(id, ID_LEN) {
            return Err(NotALink::Other);
        }
        let end = key
            .find(|digit: char| !digit.is_ascii_alphanumeric())
            .unwrap_or(key.len());
        let key = &key[..end];
        if !all_digits(key, KEY_LEN) {
            return Err(NotALink::Cut);
        }
        Ok(Self {
            id: id.to_owned(),
            key: key.to_owned(),
        })
    }

    /// What the server knows it by. No secret: it opens and takes nothing.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The whole link, key and all, as it is sent to somebody.
    pub fn expose(&self, origin: &str) -> String {
        let origin = origin.trim_end_matches('/');
        format!("{origin}/s/{}#{}", self.id, self.key)
    }

    pub fn secrets(&self) -> Secrets {
        // The id goes in as the salt: a key is good for its own link alone.
        let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, self.id.as_bytes());
        Secrets(salt.extract(self.key.as_bytes()))
    }
}

/// Whoever prints a link prints no key.
impl fmt::Debug for Link {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Link({}#..)", self.id)
    }
}

/// What is made from the key of a link, each for one use.
pub struct Secrets(hkdf::Prk);

impl Secrets {
    fn made(&self, what: &[&[u8]]) -> Result<[u8; 32], Unspecified> {
        let mut bytes = [0; 32];
        self.0.expand(what, hkdf::HKDF_SHA256)?.fill(&mut bytes)?;
        Ok(bytes)
    }

    /// What proves to the server that the caller has the whole link.
    ///
    /// # Errors
    /// It cannot be made.
    pub fn claim(&self) -> Result<Token, Unspecified> {
        let bytes = self.made(&[b"pod share v1 claim"])?;
        Ok(Token(written(bytes, KEY_LEN)))
    }

    /// The key of one sealing. Another sealing has another salt, and so another key.
    pub(crate) fn content(&self, salt: &[u8]) -> Result<[u8; 32], Unspecified> {
        self.made(&[b"pod share v1 content", salt])
    }
}

pub(crate) fn salt() -> Result<[u8; 16], Unspecified> {
    random()
}
