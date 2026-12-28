//! The compressors the Host ships with, behind [`clarp_ports::codec::Compressor`].
//!
//! Tags are permanent: once a log holds a body written under a tag, that tag must keep meaning
//! the same codec. Tags below 16 are fixed here; each dictionary gets its own
//! tag from the fleet's registry, because a dictionary is part of the data format.

use std::cell::RefCell;
use std::sync::Arc;

use clarp_ports::codec::{CodecError, CodecSet, CodecTag, Compressor};
use zstd::stream::raw::Operation;

pub const TAG_NONE: CodecTag = CodecTag(0);
pub const TAG_ZSTD: CodecTag = CodecTag(1);

/// The level the report's storage experiment measured: fast, and 0.53 of the size without a dictionary.
pub const DEFAULT_ZSTD_LEVEL: i32 = 3;

/// Maximum declared frame content size to pre-allocate on the single-shot bulk fast path.
/// Larger frames (or legacy frames with unknown content size) decode via the reusable streaming
/// decoder so corrupt headers cannot trigger an unbounded allocation.
const BULK_MAX_BOUND: usize = 32 * 1024 * 1024;

thread_local! {
    static ZSTD_COMPRESSOR: RefCell<Option<(i32, zstd::bulk::Compressor<'static>)>> =
        const { RefCell::new(None) };
    static ZSTD_DECOMPRESSOR: RefCell<Option<zstd::bulk::Decompressor<'static>>> =
        const { RefCell::new(None) };
    static ZSTD_STREAM_DECODER: RefCell<Option<zstd::stream::raw::Decoder<'static>>> =
        const { RefCell::new(None) };
}

fn decode_zstd_stream(stored: &[u8]) -> Result<Vec<u8>, CodecError> {
    if stored.is_empty() {
        return Ok(Vec::new());
    }
    let corrupt = |e: std::io::Error| CodecError::Corrupt(e.to_string());
    ZSTD_STREAM_DECODER.with(|cell| {
        let mut slot = cell.borrow_mut();
        let decoder = match slot.as_mut() {
            Some(decoder) => {
                decoder.reinit().map_err(corrupt)?;
                decoder
            }
            None => {
                let created = zstd::stream::raw::Decoder::new().map_err(corrupt)?;
                slot.insert(created)
            }
        };
        let mut plain = Vec::with_capacity(stored.len().saturating_mul(2).min(64 * 1024));
        let mut chunk = [0u8; 16 * 1024];
        let mut pos = 0usize;
        loop {
            let status = decoder
                .run_on_buffers(&stored[pos..], &mut chunk)
                .map_err(corrupt)?;
            pos += status.bytes_read;
            if status.bytes_written > 0 {
                plain.extend_from_slice(&chunk[..status.bytes_written]);
            }
            if status.remaining == 0 {
                if pos == stored.len() {
                    return Ok(plain);
                }
                continue;
            }
            if status.bytes_read == 0 && status.bytes_written == 0 {
                return Err(CodecError::Corrupt("truncated zstd frame".to_string()));
            }
        }
    })
}

/// Stores bodies as they are.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoneCodec;

impl Compressor for NoneCodec {
    fn name(&self) -> &str {
        "none"
    }

    fn compress(&self, plain: &[u8]) -> Result<Vec<u8>, CodecError> {
        Ok(plain.to_vec())
    }

    fn decompress(&self, stored: &[u8]) -> Result<Vec<u8>, CodecError> {
        Ok(stored.to_vec())
    }
}

/// Zstandard without a dictionary.
#[derive(Debug, Clone, Copy)]
pub struct Zstd {
    level: i32,
}

impl Zstd {
    pub fn new(level: i32) -> Self {
        Self { level }
    }
}

impl Default for Zstd {
    fn default() -> Self {
        Self::new(DEFAULT_ZSTD_LEVEL)
    }
}

impl Compressor for Zstd {
    fn name(&self) -> &str {
        "zstd"
    }

    fn compress(&self, plain: &[u8]) -> Result<Vec<u8>, CodecError> {
        let encode = |e: std::io::Error| CodecError::Encode(e.to_string());
        ZSTD_COMPRESSOR.with(|cell| {
            let mut slot = cell.borrow_mut();
            let compressor = match slot.as_mut() {
                Some((cached_level, compressor)) => {
                    if *cached_level != self.level {
                        compressor
                            .set_compression_level(self.level)
                            .map_err(encode)?;
                        *cached_level = self.level;
                    }
                    compressor
                }
                None => {
                    let created = zstd::bulk::Compressor::new(self.level).map_err(encode)?;
                    &mut slot.insert((self.level, created)).1
                }
            };
            compressor.compress(plain).map_err(encode)
        })
    }

    fn decompress(&self, stored: &[u8]) -> Result<Vec<u8>, CodecError> {
        // The size the frame declares. (`Decompressor::upper_bound` tells one only in a build with
        // zstd's experimental interface, and `None` in this one.)
        if let Ok(Some(size)) = zstd::zstd_safe::get_frame_content_size(stored)
            && let Ok(bound) = usize::try_from(size)
            && bound <= BULK_MAX_BOUND
        {
            let bulk = ZSTD_DECOMPRESSOR.with(|cell| {
                let mut slot = cell.borrow_mut();
                let decompressor = match slot.as_mut() {
                    Some(decompressor) => decompressor,
                    None => {
                        let created = zstd::bulk::Decompressor::new().ok()?;
                        slot.insert(created)
                    }
                };
                let mut plain = Vec::with_capacity(bound);
                decompressor
                    .decompress_to_buffer(stored, &mut plain)
                    .ok()
                    .map(|_| plain)
            });
            if let Some(plain) = bulk {
                return Ok(plain);
            }
        }
        decode_zstd_stream(stored)
    }
}

/// The codec a configuration value names, with its tag. Dictionary codecs are not named here:
/// they come from the fleet's registry with their dictionary.
pub fn by_name(name: &str) -> Option<(CodecTag, Arc<dyn Compressor>)> {
    match name {
        "none" => Some((TAG_NONE, Arc::new(NoneCodec))),
        "zstd" => Some((TAG_ZSTD, Arc::new(Zstd::default()))),
        _ => None,
    }
}

/// A set that reads every built-in codec and writes with the named one.
pub fn standard_set(write: &str) -> Option<CodecSet> {
    let (tag, writer) = by_name(write)?;
    let mut set = CodecSet::new(tag, writer);
    for name in ["none", "zstd"] {
        if let Some((other_tag, codec)) = by_name(name) {
            set = set.with(other_tag, codec);
        }
    }
    Some(set)
}
