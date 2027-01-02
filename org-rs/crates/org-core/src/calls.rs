//! What calls need of the world outside: a server that passes on the media, and a recorder that keeps
//! what was said in them. The operator of the organization sets up both. How a call goes is in the
//! crate `org-calls`.
use crate::crypto::constant_time_eq;
use crate::{sha256_hex, ApiError};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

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
    /// `None`: no call is recorded.
    pub recorder: Option<Recorder>,
}

/// The program that records calls. This server knows the hash of what it signs in with.
pub struct Recorder(String);

impl Recorder {
    pub fn new(credential: &str) -> Result<Self, ApiError> {
        let credential = credential.trim();
        if credential.len() < 32 {
            return Err(ApiError::internal(
                "the credential of the recorder has at least 32 characters",
            ));
        }
        Ok(Self(sha256_hex(credential.as_bytes())))
    }

    pub fn has(&self, credential: &str) -> bool {
        let given = sha256_hex(credential.as_bytes());
        constant_time_eq(given.as_bytes(), self.0.as_bytes())
    }
}

/// Where the recorder keeps what was said: with the data of this server, or where the operator says
/// that both of them reach it.
pub fn audio_dir(data_dir: Option<&Path>) -> Option<PathBuf> {
    let set = std::env::var_os("POD_ORG_CALLS_AUDIO").filter(|dir| !dir.is_empty());
    set.map(PathBuf::from)
        .or_else(|| data_dir.map(|dir| dir.join("calls")))
}
