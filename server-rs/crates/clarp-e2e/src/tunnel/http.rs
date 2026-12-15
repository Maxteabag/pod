//! Inner HTTP message layout. Headers are inside the encryption boundary.

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::MAX_PLAINTEXT;
use crate::{Error, Result};

const MAX_METADATA: usize = 8192;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub bearer: &'a str,
    pub upload_session: Option<&'a str>,
    pub upload_name: Option<&'a str>,
    pub upload_id: Option<&'a str>,
    pub content_type: Option<&'a str>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reply<'a> {
    pub status: u16,
    pub content_type: Option<&'a str>,
}

impl<'a> Request<'a> {
    pub fn encode(&self, body: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        encode(self, body)
    }

    pub fn decode(bytes: &'a [u8]) -> Result<(Self, &'a [u8])> {
        decode(bytes)
    }
}

impl<'a> Reply<'a> {
    pub fn encode(&self, body: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        encode(self, body)
    }

    pub fn decode(bytes: &'a [u8]) -> Result<(Self, &'a [u8])> {
        decode(bytes)
    }
}

fn encode(metadata: &impl Serialize, body: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    let metadata = Zeroizing::new(serde_json::to_vec(metadata).map_err(|_| Error::Format)?);
    if metadata.len() > MAX_METADATA || body.len() > MAX_PLAINTEXT - 2 - metadata.len() {
        return Err(Error::Limit);
    }
    let mut bytes = Zeroizing::new(Vec::with_capacity(2 + metadata.len() + body.len()));
    bytes.extend_from_slice(&(metadata.len() as u16).to_be_bytes());
    bytes.extend_from_slice(&metadata);
    bytes.extend_from_slice(body);
    Ok(bytes)
}

fn decode<'a, T: Deserialize<'a>>(bytes: &'a [u8]) -> Result<(T, &'a [u8])> {
    let (size, rest) = bytes.split_first_chunk::<2>().ok_or(Error::Format)?;
    let size = usize::from(u16::from_be_bytes(*size));
    if size > MAX_METADATA || bytes.len() > MAX_PLAINTEXT {
        return Err(Error::Limit);
    }
    let (metadata, body) = rest.split_at_checked(size).ok_or(Error::Format)?;
    Ok((
        serde_json::from_slice(metadata).map_err(|_| Error::Format)?,
        body,
    ))
}
