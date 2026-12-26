//! Async authenticated image loading and explicit user-initiated audio/video
//! playback for `pod_ui_multimodal` blocks (`image`, `audio`, `video`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use slint::{ComponentHandle, Image, SharedString};

use crate::{NativeBridge, playback};

const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_IMAGE_SIDE: u32 = 1600;
/// Pictures kept that nothing on screen asked for lately.
const KEPT_BYTES: usize = 128 * 1024 * 1024;
/// A picture asked for this recently is on a page that is open.
const IN_USE: Duration = Duration::from_secs(30);
/// A page that is drawn again asks again for a picture that failed.
const RETRY: Duration = Duration::from_secs(10);

/// Whose page a block is on: its Host's pictures and sound are read from
/// that Host. The dashboards are the primary Host's (no chat).
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Owner {
    pub session: String,
    pub scope: String,
}

impl Owner {
    pub fn dashboards(engine: &clarp_engine::Engine) -> Self {
        Self { session: String::new(), scope: engine.native_scope() }
    }

    pub fn canvas(engine: &clarp_engine::Engine) -> Option<Self> {
        engine.native_canvas().map(|c| Self { session: c.session.clone(), scope: c.scope.clone() })
    }
}

#[derive(Clone)]
enum CachedImage {
    Loading,
    Ready(Image),
    Failed(Instant),
}

struct Kept {
    image: CachedImage,
    used: Instant,
}

#[derive(Default)]
struct Pictures(HashMap<(Owner, String), Kept>);

impl Pictures {
    /// What is known of a picture; `None` when it must be fetched.
    fn get(&mut self, key: &(Owner, String), now: Instant) -> Option<CachedImage> {
        let kept = self.0.get_mut(key)?;
        kept.used = now;
        match kept.image {
            CachedImage::Failed(at) if now.duration_since(at) >= RETRY => None,
            _ => Some(kept.image.clone()),
        }
    }

    /// Keeps `image`, and lets go of the longest unused ones beyond
    /// `KEPT_BYTES`. One being fetched or on an open page stays: dropping it
    /// would only fetch it again at the next draw, without end.
    fn put(&mut self, key: (Owner, String), image: CachedImage, now: Instant) {
        self.0.insert(key, Kept { image, used: now });
        let bytes = |kept: &Kept| match &kept.image {
            CachedImage::Ready(image) => image.size().width as usize * image.size().height as usize * 4,
            // Its address and its place.
            _ => 256,
        };
        let mut total: usize = self.0.values().map(bytes).sum();
        while total > KEPT_BYTES {
            let oldest = self
                .0
                .iter()
                .filter(|(_, kept)| !matches!(kept.image, CachedImage::Loading) && now.duration_since(kept.used) > IN_USE)
                .min_by_key(|(_, kept)| kept.used)
                .map(|(key, _)| key.clone());
            let Some(gone) = oldest.and_then(|key| self.0.remove(&key)) else { break };
            total -= bytes(&gone);
        }
    }
}

thread_local! {
    static IMAGES: RefCell<Pictures> = RefCell::default();
}

fn cache_put(owner: &Owner, src: String, value: CachedImage) {
    IMAGES.with_borrow_mut(|pictures| pictures.put((owner.clone(), src), value, Instant::now()));
}

fn decode_rgba(bytes: &[u8]) -> Result<slint::SharedPixelBuffer<slint::Rgba8Pixel>, String> {
    let decoded = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    let resized = if decoded.width().max(decoded.height()) > MAX_IMAGE_SIDE {
        decoded.thumbnail(MAX_IMAGE_SIDE, MAX_IMAGE_SIDE)
    } else {
        decoded
    };
    let rgba = resized.into_rgba8();
    Ok(slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
        rgba.as_raw(),
        rgba.width(),
        rgba.height(),
    ))
}

fn refresh_visible_views() {
    let (Some(app), Some(window)) = (crate::app(), crate::window()) else {
        return;
    };
    if window.get_surface() == "dashboards" {
        crate::dashboards_view::show(&app, &window);
    }
    let panel = window.global::<crate::ArtifactPanelBridge>();
    if panel.get_open() && panel.get_mode() == "native_ui" {
        super::invalidate_projection();
        super::show(&app, &window);
    }
}

/// Returns a cached `slint::Image` for `src` on `owner`'s page, or triggers an async fetch
/// (authenticated Host read for `/...`, public HTTPS read for `https://...`).
pub(super) fn resolve_image(owner: &Owner, src: &str) -> Option<Image> {
    let trimmed = src.trim();
    if trimmed.is_empty() {
        return None;
    }
    let app = crate::app()?;
    let key = (owner.clone(), trimmed.to_owned());
    match IMAGES.with_borrow_mut(|pictures| pictures.get(&key, Instant::now())) {
        Some(CachedImage::Ready(img)) => return Some(img),
        Some(CachedImage::Loading | CachedImage::Failed(_)) => return None,
        None => {}
    }

    cache_put(owner, trimmed.to_owned(), CachedImage::Loading);
    let src_owned = trimmed.to_owned();
    let owner = owner.clone();

    if trimmed.starts_with('/') && !trimmed.starts_with("//") {
        let endpoint = app.engine.borrow().endpoint_for(&owner.session);
        let Some((base, token)) = endpoint else {
            cache_put(&owner, src_owned, CachedImage::Failed(Instant::now()));
            return None;
        };
        let (tx, rx) = tokio::sync::oneshot::channel::<Result<Vec<u8>, String>>();
        let tx = std::sync::Mutex::new(Some(tx));
        let handle = crate::platform::runtime::handle();
        let api = clarp_net::ApiClient::new(handle.clone(), move |reply| {
            let result = match reply {
                clarp_net::ApiReply::Bytes { bytes, .. } => Ok(bytes),
                clarp_net::ApiReply::Failed { message, .. } => Err(message),
                _ => return,
            };
            if let Some(sender) = tx.lock().ok().and_then(|mut s| s.take()) {
                let _ = sender.send(result);
            }
        });
        api.set_endpoint(base, &token);
        api.get_bytes("dashboard-media-img", &src_owned);
        handle.spawn(async move {
            let _keep_alive = api;
            let fetched = match tokio::time::timeout(std::time::Duration::from_secs(15), rx).await {
                Ok(Ok(Ok(bytes))) if bytes.len() <= MAX_IMAGE_BYTES => Ok(bytes),
                Ok(Ok(Ok(_))) => Err("image exceeds size limit".to_owned()),
                Ok(Ok(Err(err))) => Err(err),
                _ => Err("image request timed out".to_owned()),
            };
            let decoded = match fetched {
                Ok(bytes) => tokio::task::spawn_blocking(move || decode_rgba(&bytes))
                    .await
                    .unwrap_or_else(|e| Err(e.to_string())),
                Err(err) => Err(err),
            };
            let _ = slint::invoke_from_event_loop(move || {
                match decoded {
                    Ok(buf) => cache_put(&owner, src_owned, CachedImage::Ready(Image::from_rgba8(buf))),
                    Err(_) => cache_put(&owner, src_owned, CachedImage::Failed(Instant::now())),
                }
                refresh_visible_views();
            });
        });
    } else if trimmed.starts_with("https://") {
        let handle = crate::platform::runtime::handle();
        handle.spawn(async move {
            let fetched = clarp_net::fetch_public_https_bytes(&src_owned, MAX_IMAGE_BYTES).await;
            let decoded = match fetched {
                Ok(bytes) => tokio::task::spawn_blocking(move || decode_rgba(&bytes))
                    .await
                    .unwrap_or_else(|e| Err(e.to_string())),
                Err(err) => Err(err),
            };
            let _ = slint::invoke_from_event_loop(move || {
                match decoded {
                    Ok(buf) => cache_put(&owner, src_owned, CachedImage::Ready(Image::from_rgba8(buf))),
                    Err(_) => cache_put(&owner, src_owned, CachedImage::Failed(Instant::now())),
                }
                refresh_visible_views();
            });
        });
    } else {
        cache_put(&owner, src_owned, CachedImage::Failed(Instant::now()));
    }
    None
}

/// Explicit user-triggered Play/Stop handler for `audio` and `video` blocks.
/// Never called automatically on render.
pub(super) fn toggle_media(artifact: bool, kind: &str, key: &str, src: &str, title: &str, duration_ms: i32) {
    let (Some(app), Some(window)) = (crate::app(), crate::window()) else {
        return;
    };
    let trimmed = src.trim();
    if trimmed.is_empty() {
        return;
    }
    let bridge = window.global::<NativeBridge>();
    let current_key = bridge.get_active_media_key();
    if kind == "audio" && current_key.as_str() == key && playback::active() {
        playback::close();
        bridge.set_active_media_key(SharedString::new());
        return;
    }
    if trimmed.starts_with("https://") {
        crate::view::open_link(trimmed);
        return;
    }
    if !trimmed.starts_with('/') || trimmed.starts_with("//") {
        return;
    }
    let owner = {
        let engine = app.engine.borrow();
        if artifact { Owner::canvas(&engine) } else { Some(Owner::dashboards(&engine)) }
    };
    let Some(owner) = owner else { return };
    let media_kind = if kind == "video" {
        playback::Kind::Video
    } else {
        playback::Kind::Audio
    };
    let filename = trimmed
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(if kind == "video" { "video.mp4" } else { "audio.mp3" })
        .to_owned();
    let display_title = if title.trim().is_empty() {
        filename.clone()
    } else {
        title.to_owned()
    };
    playback::open(
        &app,
        playback::Request {
            key: format!("dashboard:{key}"),
            session: owner.session,
            kind: media_kind,
            path: trimmed.to_owned(),
            title: display_title,
            filename,
            poster: None,
            duration_ms: i64::from(duration_ms.max(0)),
            autoplay: true,
        },
    );
    bridge.set_active_media_key(key.into());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(session: &str, src: &str) -> (Owner, String) {
        (Owner { session: session.into(), scope: session.into() }, src.into())
    }

    fn picture(side: u32) -> CachedImage {
        CachedImage::Ready(Image::from_rgba8(slint::SharedPixelBuffer::new(side, side)))
    }

    #[test]
    fn pictures_on_an_open_page_are_never_dropped_and_old_ones_are() {
        let start = Instant::now();
        let mut pictures = Pictures::default();
        // 200 pictures of 1 MB each: more than is kept, all on one page.
        for at in 0..200 {
            pictures.put(key("", &format!("/p{at}")), picture(512), start);
        }
        assert!((0..200).all(|at| pictures.get(&key("", &format!("/p{at}")), start).is_some()));

        // Another page, later: the first page's go, the newest stays.
        let later = start + IN_USE * 2;
        pictures.put(key("", "/new"), picture(512), later);
        assert!(pictures.get(&key("", "/new"), later).is_some());
        assert_eq!(pictures.0.len(), KEPT_BYTES / (512 * 512 * 4));

        // One still being fetched is never dropped.
        pictures.put(key("", "/slow"), CachedImage::Loading, later);
        pictures.put(key("", "/big"), picture(4096), later + IN_USE * 2);
        assert!(matches!(pictures.get(&key("", "/slow"), later + IN_USE * 2), Some(CachedImage::Loading)));
    }

    #[test]
    fn a_failed_picture_is_tried_again_and_each_host_has_its_own() {
        let start = Instant::now();
        let mut pictures = Pictures::default();
        pictures.put(key("", "/media/a.png"), CachedImage::Failed(start), start);
        assert!(matches!(pictures.get(&key("", "/media/a.png"), start), Some(CachedImage::Failed(_))));
        assert!(pictures.get(&key("", "/media/a.png"), start + RETRY).is_none());
        assert!(pictures.get(&key("@peer/chat", "/media/a.png"), start).is_none());
    }
}
