//! Media transport state is scoped to one pairing. A library warmup reads
//! resume positions and loads the decoder library, never a media URL.

use super::{checkpoints, mpv, platform};
use clarp_net::{MediaClient, SharedFiles};
use std::cell::{Cell, RefCell};
use std::sync::{Arc, Weak};

mod mask;
pub(super) use mask::{Probe, probe, remember};
#[cfg(feature = "e2e")]
pub(super) use mask::mask_bytes;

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

pub(crate) fn discard_waveform() {
    POOL.with_borrow_mut(|slot| {
        if let Some(pool) = slot {
            pool.mask = None;
        }
    });
}

pub fn release_idle() {
    discard_waveform();
    mpv::release_idle(&platform::runtime::handle());
}

struct Pool {
    session: String,
    pairing: clarp_engine::MediaPairing,
    scope: String,
    agent: String,
    base: String,
    media: Option<MediaClient>,
    mask: Option<mask::Slot>,
}

impl Drop for Pool {
    fn drop(&mut self) {
        if let Some(media) = self.media.take() {
            mpv::retire_media(&platform::runtime::handle(), &media);
        }
    }
}

/// Who keeps what is played.
pub(super) enum Keeper {
    Host { base: url::Url, token: String },
    Organization(SharedFiles),
}

impl Keeper {
    /// Part of the name that its bytes have while they are held.
    pub fn base(&self) -> &str {
        match self {
            Self::Host { base, .. } => base.as_str(),
            // The reader itself tells one artifact's files from another's.
            Self::Organization(_) => "",
        }
    }
}

thread_local! {
    // The playback connection is separate from the engine's HTTP client,
    // but both must still represent the very same pairing on a replay.
    static POOL: RefCell<Option<Pool>> = const { RefCell::new(None) };
}

pub(super) struct Clip {
    pub chunks: Vec<Arc<Vec<u8>>>,
    pub source: Option<Weak<std::time::Instant>>,
}

pub(super) fn resident_clip(path: &str, limit: usize) -> Result<Option<Clip>, mpv::CacheBusy> {
    POOL.with_borrow(|slot| {
        let Some(current) = slot else { return Ok(None) };
        let Some(media) = &current.media else { return Ok(None) };
        let clip = mpv::resident_clip(media, &current.base, path, limit)?;
        Ok(clip.map(|clip| Clip { chunks: clip.chunks, source: clip.source }))
    })
}

pub(super) fn current(app: &crate::App) -> bool {
    POOL.with(|slot| {
        let borrowed = slot.borrow();
        let Some(active) = borrowed.as_ref() else {
            return true;
        };
        let engine = app.engine.borrow();
        // For what an organization keeps, that is all there is to it.
        let host = engine.shared_keeper(&active.session).is_none();
        engine.media_pairing_for(&active.session).as_ref() == Some(&active.pairing)
            && (!host || if active.session.is_empty() {
                engine.server_id() == active.scope
            } else {
                engine.media_owner(&active.session).and_then(|o| o.verified_artifact_scope()) == Some(active.scope.as_str())
            })
            && (!host || active.session.is_empty() || engine.roster().find(&active.session).is_some_and(|a| a.agent_id == active.agent))
    })
}

pub(super) fn retire() {
    POOL.with(|slot| {
        slot.borrow_mut().take();
    });
}

pub(super) fn select(app: &crate::App, session: &str, recording: bool) -> Option<Keeper> {
    let engine = app.engine.borrow();
    let (keeper, scope, agent) = if let Some(kept) = engine.shared_keeper(session) {
        (Keeper::Organization(kept.files.clone()?), kept.scope.as_str(), "")
    } else {
        let (base, token) = engine.endpoint_for(session)?;
        let scope = if recording && session.is_empty() {
            engine.confirmed_server_id().filter(|id| !id.is_empty())?
        } else {
            engine.media_owner(session)?.verified_artifact_scope()?
        };
        // Recordings belong to the primary Host independently of any chat.
        let agent = if session.is_empty() { "" } else { engine.roster().find(session)?.agent_id.as_str() };
        (Keeper::Host { base, token }, scope, agent)
    };
    let pairing = engine.media_pairing_for(session)?;
    POOL.with(|slot| {
        let mut pool = slot.borrow_mut();
        if let Some(previous) = pool.as_mut()
            && previous.pairing == pairing
            && previous.base == keeper.base()
            && previous.scope == scope
        {
            if previous.session != session || previous.agent != agent {
                previous.mask = None;
            }
            previous.session = session.to_owned();
            agent.clone_into(&mut previous.agent);
        } else {
            *pool = Some(Pool {
                session: session.to_owned(),
                pairing,
                scope: scope.to_owned(),
                agent: agent.to_owned(),
                base: keeper.base().to_owned(),
                media: None,
                mask: None,
            });
        }
    });
    Some(keeper)
}

pub(super) fn transport(keeper: &Keeper) -> MediaClient {
    POOL.with(|slot| {
        let mut borrowed = slot.borrow_mut();
        let active = borrowed.as_mut().expect("selected media pairing");
        active
            .media
            .get_or_insert_with(|| match keeper {
                Keeper::Host { base, token } => {
                    let api = clarp_net::ApiClient::new(platform::runtime::handle(), |_| {});
                    api.set_endpoint(base.clone(), token);
                    api.into()
                }
                Keeper::Organization(files) => files.clone().into(),
            })
            .clone()
    })
}
