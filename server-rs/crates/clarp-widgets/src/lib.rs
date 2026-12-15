//! Widget DSL v1, deterministic state bindings, and Host-local widget storage.

mod model;
mod runner;
mod state;
mod store;
mod validate;

pub use model::*;
pub use state::StateAction;
pub use store::{Slot, Stored, Widgets};

pub const MAX_SPEC_BYTES: usize = 256 * 1024;
pub const MAX_DEPTH: usize = 12;
pub const MAX_NODES: usize = 200;

#[derive(Debug)]
pub enum Error {
    Invalid(&'static str),
    TooLarge,
    Missing,
    Storage(std::io::Error),
    Command(&'static str),
}

impl From<std::io::Error> for Error {
    fn from(why: std::io::Error) -> Self {
        Self::Storage(why)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(why) | Self::Command(why) => f.write_str(why),
            Self::TooLarge => f.write_str("widget spec exceeds 256 KB"),
            Self::Missing => f.write_str("widget not found"),
            Self::Storage(why) => write!(f, "widget storage: {why}"),
        }
    }
}

impl std::error::Error for Error {}

pub fn valid_id(id: &str) -> bool {
    let initial = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    (1..=64).contains(&id.len())
        && id.bytes().next().is_some_and(initial)
        && id.bytes().all(|b| initial(b) || matches!(b, b'-' | b'_'))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
