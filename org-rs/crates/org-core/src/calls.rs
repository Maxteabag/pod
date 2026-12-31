//! What calls need of the world outside: a server that passes on the media, and an engine that
//! makes text of what was said. The operator of the organization names both. How a call goes is in
//! the crate `org-calls`.
use crate::crypto::constant_time_eq;
use crate::{sha256_hex, ApiError};
use reqwest::Url;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

/// Where what somebody says is made into text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Locality {
    /// On machines of the organization.
    Local,
    /// At a service outside.
    Hosted,
}

impl Locality {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Hosted => "hosted",
        }
    }

    pub fn parse(word: &str) -> Option<Self> {
        match word {
            "local" => Some(Self::Local),
            "hosted" => Some(Self::Hosted),
            _ => None,
        }
    }
}

/// The engine that makes text of speech.
#[derive(Debug, Clone)]
pub struct Speech {
    pub url: Url,
    pub model: String,
    pub locality: Locality,
}

/// A name and a secret that the media server knows this server by. The secret is in no answer, no
/// log and no event, and so it is not printed either.
#[derive(Clone)]
pub struct Key {
    pub id: String,
    pub secret: String,
}

/// Why the media server did not do something.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unreachable(pub String);

pub type Asked<'a, T> = Pin<Box<dyn Future<Output = Result<T, Unreachable>> + Send + 'a>>;

/// A server that passes on the media of a call to those who are in it. It has a room for each
/// call, of the same name, and lets in whoever has a token for it.
pub trait MediaServer: Send + Sync {
    /// Makes the room, or finds the one that is there.
    fn open<'a>(&'a self, room: &'a str) -> Asked<'a, ()>;
    /// Ends the room for everybody in it. One that is not there is as good as ended.
    fn close<'a>(&'a self, room: &'a str) -> Asked<'a, ()>;
    /// Who is in it, by what their tokens call them. `None`: there is no such room.
    fn present<'a>(&'a self, room: &'a str) -> Asked<'a, Option<Vec<String>>>;
    fn remove<'a>(&'a self, room: &'a str, identity: &'a str) -> Asked<'a, ()>;
}

/// What an organization has calls with.
pub struct Calls {
    /// Where the apps connect to.
    pub url: String,
    pub key: Key,
    pub server: Arc<dyn MediaServer>,
    /// `None`: no call is transcribed.
    pub scribe: Option<Transcription>,
}

/// What it takes to transcribe a call.
pub struct Transcription {
    pub speech: Speech,
    /// The hash of what the transcriber signs in with.
    credential: String,
}

impl Transcription {
    pub fn new(speech: Speech, credential: &str) -> Result<Self, ApiError> {
        let credential = credential.trim();
        if credential.len() < 32 {
            return Err(ApiError::internal(
                "the credential of the transcriber has at least 32 characters",
            ));
        }
        Ok(Self {
            speech,
            credential: sha256_hex(credential.as_bytes()),
        })
    }

    pub fn is_scribe(&self, credential: &str) -> bool {
        let given = sha256_hex(credential.as_bytes());
        constant_time_eq(given.as_bytes(), self.credential.as_bytes())
    }
}

/// Where the transcriber keeps what was said until it is text: with the data of this server, or
/// where the operator says that both of them reach it.
pub(crate) fn audio_dir(data_dir: Option<&Path>) -> Option<PathBuf> {
    let set = std::env::var_os("POD_ORG_CALLS_AUDIO").filter(|dir| !dir.is_empty());
    set.map(PathBuf::from)
        .or_else(|| data_dir.map(|dir| dir.join("calls")))
}
