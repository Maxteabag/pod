//! Keep the last complete, bounded range reads for reverse seeks. Retain references
//! to bytes already streamed to the player, never read ahead of the requested end.

use std::collections::VecDeque;
use std::sync::{Arc, PoisonError};

use axum::body::{Body, Bytes};
use futures_util::{StreamExt, stream};

use super::cache::{CachedAssetMeta, media_cache};
use super::{CHUNK, HEAD_SLAB_BYTES, TAIL_SLAB_BYTES};
use crate::gallery::Tombstones;
use crate::hub::Hub;

/// Covers the 512 KiB desktop and 1.5 MiB mobile read windows. A sequential
/// download must not evict the hot starts of every other player.
pub(super) const MAX_WINDOW: u64 = (HEAD_SLAB_BYTES + TAIL_SLAB_BYTES) as u64;
const MAX_RECENT: usize = 4;

pub(super) struct Window {
    first: u64,
    end: u64,
    blocks: Vec<Bytes>,
}

impl Window {
    pub(super) fn bytes(&self) -> usize {
        (self.end - self.first) as usize
    }

    fn slice(&self, first: u64, end: u64) -> Option<VecDeque<Bytes>> {
        if first < self.first || end > self.end || first >= end {
            return None;
        }
        let mut out = VecDeque::with_capacity(self.blocks.len());
        let mut offset = self.first;
        for block in &self.blocks {
            let next = offset + block.len() as u64;
            if next > first && offset < end {
                let lo = first.saturating_sub(offset) as usize;
                let hi = (end.min(next) - offset) as usize;
                out.push_back(block.slice(lo..hi));
            }
            offset = next;
        }
        Some(out)
    }
}

#[derive(Default)]
pub(super) struct Recent(VecDeque<Window>);

impl Recent {
    pub(super) fn bytes(&self) -> usize {
        self.0.iter().map(Window::bytes).sum()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn evict_oldest(&mut self) -> Option<usize> {
        self.0.pop_back().map(|w| w.bytes())
    }

    pub(super) fn read(&mut self, first: u64, length: u64) -> Option<VecDeque<Bytes>> {
        let end = first.checked_add(length)?;
        let i = self
            .0
            .iter()
            .position(|w| w.first <= first && end <= w.end)?;
        let window = self.0.remove(i)?;
        let hit = window.slice(first, end);
        self.0.push_front(window);
        hit
    }

    pub(super) fn insert(&mut self, window: Window) {
        if self
            .0
            .iter()
            .any(|w| w.first <= window.first && window.end <= w.end)
        {
            return;
        }
        self.0
            .retain(|w| w.first < window.first || w.end > window.end);
        self.0.push_front(window);
        self.0.truncate(MAX_RECENT);
    }
}

struct Capture {
    hub: Arc<Hub>,
    blob: String,
    total: u64,
    first: u64,
    end: u64,
    offset: u64,
    blocks: Vec<Bytes>,
}

impl Capture {
    fn take(&mut self, block: &Bytes) -> bool {
        let want = (self.end - self.offset).min(CHUNK as u64);
        if want == 0 || block.len() as u64 != want {
            return false;
        }
        self.offset += want;
        self.blocks.push(block.clone());
        if self.offset == self.end {
            let window = Window {
                first: self.first,
                end: self.end,
                blocks: std::mem::take(&mut self.blocks),
            };
            media_cache()
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .put_window(
                    &self.hub,
                    std::mem::take(&mut self.blob),
                    self.total,
                    window,
                );
            return false;
        }
        true
    }
}

pub(super) fn replay(
    mut blocks: VecDeque<Bytes>,
    tombstones: Tombstones,
    generation: u64,
    id: String,
) -> Body {
    if blocks.len() == 1
        && !tombstones.is_removed(&id, generation)
        && let Some(bytes) = blocks.pop_front()
    {
        return Body::from(bytes);
    }
    Body::from_stream(stream::iter(blocks).map(move |bytes| {
        if tombstones.is_removed(&id, generation) {
            Err(std::io::Error::other(
                clarp_kernel::gallery::Refusal::Removed(0).words(),
            ))
        } else {
            Ok(bytes)
        }
    }))
}

pub(super) async fn capture_body(
    hub: &Arc<Hub>,
    meta: CachedAssetMeta,
    id: String,
    first: u64,
    length: u64,
) -> Body {
    let mut capture = Capture {
        hub: Arc::clone(hub),
        blob: meta.blob.clone(),
        total: meta.total,
        first,
        end: first + length,
        offset: first,
        blocks: Vec::with_capacity(length.div_ceil(CHUNK as u64) as usize),
    };
    let body = super::serve::stream_parts(meta, id, first, length);
    if length <= CHUNK as u64 {
        // The reader needs one block. Send it together with the headers instead
        // of leaving the final packet waiting for a delayed acknowledgement.
        return match axum::body::to_bytes(body, CHUNK).await {
            Ok(bytes) => {
                capture.take(&bytes);
                Body::from(bytes)
            }
            Err(err) => Body::from_stream(stream::once(async move { Err::<Bytes, _>(err) })),
        };
    }
    // A dropped or short stream never installs a partial window. Larger reads
    // still deliver the first block as soon as it is available.
    let mut pending = Some(capture);
    Body::from_stream(body.into_data_stream().inspect(move |piece| {
        if let Some(fill) = pending.as_mut()
            && !piece.as_ref().is_ok_and(|block| fill.take(block))
        {
            pending = None;
        }
    }))
}
