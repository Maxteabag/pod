//! Lists that are read part by part.
use crate::ApiError;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use serde::de::DeserializeOwned;
use serde::Serialize;

/// From so many bytes on nothing more is added to an answer. A Host reads 16 MiB of one and knows
/// nothing of what is larger, and the largest thing there is fits in between.
pub const FULL: usize = 4 * 1024 * 1024;
/// The same of a piece of an answer that has no such end. Each of them is read by itself, and the
/// next one only when the one before is on its way.
pub const PIECE: usize = 512 * 1024;

/// How long this is in an answer.
pub fn length(row: &impl Serialize) -> Result<usize, ApiError> {
    Ok(serde_json::to_vec(row)?.len())
}

/// A part of a list. It ends after so many rows, and earlier where they are large: whoever writes
/// a lot does not keep others from reading what comes after it.
#[derive(Debug)]
pub struct Page<T> {
    pub rows: Vec<T>,
    /// Whether there is anything after the last of them.
    pub has_more: bool,
    most: usize,
    full: usize,
    bytes: usize,
}

impl<T: Serialize> Page<T> {
    /// At most so many rows, one or more.
    pub fn new(most: usize) -> Self {
        Self {
            rows: Vec::new(),
            has_more: false,
            most,
            full: FULL,
            bytes: 0,
        }
    }

    /// One of the pieces in which somebody is sent the whole list.
    pub fn piece() -> Self {
        Self {
            full: PIECE,
            ..Self::new(usize::MAX)
        }
    }

    /// Takes the next row of the list, unless the page has ended before it.
    pub fn take(&mut self, row: T) -> Result<bool, ApiError> {
        if self.rows.len() >= self.most || self.bytes >= self.full {
            self.has_more = true;
            return Ok(false);
        }
        self.bytes += length(&row)?;
        self.rows.push(row);
        Ok(true)
    }
}

/// The place where a page ended, as a client sends it back to read on.
pub fn mark(place: &impl Serialize) -> Result<String, ApiError> {
    Ok(URL_SAFE_NO_PAD.encode(serde_json::to_vec(place)?))
}

/// The place that was marked, which the client sent as this `field`.
pub fn place<T: DeserializeOwned>(mark: &str, field: &str) -> Result<T, ApiError> {
    let invalid = || {
        let message = format!("{field} is not from this list");
        ApiError::bad_request("invalid_paging", message)
    };
    let place = URL_SAFE_NO_PAD.decode(mark).map_err(|_| invalid())?;
    serde_json::from_slice(&place).map_err(|_| invalid())
}
