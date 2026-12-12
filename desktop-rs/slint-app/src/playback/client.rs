//! Media transport state is scoped to one pairing. A library warmup reads
//! resume positions and loads the decoder library, never a media URL.

use super::{checkpoints, mpv, platform};
use std::cell::{Cell, RefCell};

pub fn prepare() {
    thread_local! { static STARTED: Cell<bool> = const { Cell::new(false) }; }
    if !super::active() {
        mpv::prewarm(&platform::runtime::handle());
    }
    if STARTED.with(|flag| flag.replace(true)) {
        return;
    }
    platform::runtime::handle().spawn_blocking(|| {
        let store = checkpoints::load();
        let _ = slint::invoke_from_event_loop(move || checkpoints::prime(store));
    });
}

pub fn release_idle() {
    mpv::release_idle(&platform::runtime::handle());
}

pub(super) fn resident_clip(path: &str, limit: usize) -> Option<Vec<std::sync::Arc<Vec<u8>>>> {
    MEDIA_CLIENT.with(|slot| {
        let borrowed = slot.borrow();
        let (base, _, api) = borrowed.as_ref()?;
        mpv::resident_clip(api, base, path, limit)
    })
}

thread_local! {
    /// Pooled HTTP/2 + TLS client reused across video/audio opens on the same
    /// Host + token so opening or replaying media skips cold handshakes.
    static MEDIA_CLIENT: RefCell<Option<(String, String, clarp_net::ApiClient)>> = const { RefCell::new(None) };
}

pub(super) fn matches(base: &str, token: &str) -> bool {
    MEDIA_CLIENT.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|(b, t, _)| b == base && t == token)
    })
}

/// Retire the old media client's caches.
pub(super) fn retire() {
    MEDIA_CLIENT.with(|slot| {
        if let Some((_, _, client)) = slot.borrow_mut().take() {
            mpv::retire_media(&platform::runtime::handle(), &client);
        }
    });
}

pub(super) fn pooled_media_client(
    base: String,
    token: &str,
    make: impl FnOnce() -> clarp_net::ApiClient,
) -> clarp_net::ApiClient {
    MEDIA_CLIENT.with(|slot| {
        let mut cached = slot.borrow_mut();
        if let Some((cached_base, cached_token, client)) = cached.as_ref()
            && *cached_base == base
            && cached_token == token
        {
            return client.clone();
        }
        if let Some((_, _, client)) = cached.take() {
            mpv::retire_media(&platform::runtime::handle(), &client);
        }
        let client = make();
        *cached = Some((base, token.to_owned(), client.clone()));
        client
    })
}
