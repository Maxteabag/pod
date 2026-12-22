//! Async authenticated image loading and explicit user-initiated audio/video
//! playback for `pod_ui_multimodal` blocks (`image`, `audio`, `video`).

use std::cell::RefCell;
use std::collections::HashMap;

use slint::{ComponentHandle, Image, SharedString};

use crate::{App, NativeBridge, playback};

const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_IMAGE_SIDE: u32 = 1600;
const MAX_CACHED_IMAGES: usize = 64;

#[derive(Clone)]
enum CachedImage {
    Loading,
    Ready(Image),
    Failed,
}

thread_local! {
    static IMAGES: RefCell<(String, HashMap<String, CachedImage>)> = RefCell::new((String::new(), HashMap::new()));
}

fn current_scope(app: &App) -> String {
    app.engine.borrow().native_scope()
}

fn cache_get(scope: &str, src: &str) -> Option<CachedImage> {
    IMAGES.with_borrow_mut(|(cached_scope, map)| {
        if *cached_scope != scope {
            *cached_scope = scope.to_owned();
            map.clear();
            return None;
        }
        map.get(src).cloned()
    })
}

fn cache_put(scope: &str, src: String, value: CachedImage) {
    IMAGES.with_borrow_mut(|(cached_scope, map)| {
        if *cached_scope != scope {
            *cached_scope = scope.to_owned();
            map.clear();
        }
        if map.len() >= MAX_CACHED_IMAGES && !map.contains_key(&src) {
            map.clear();
        }
        map.insert(src, value);
    });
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

/// Returns a cached `slint::Image` for `src`, or triggers an async fetch
/// (authenticated Host read for `/...`, public HTTPS read for `https://...`).
pub(super) fn resolve_image(src: &str) -> Option<Image> {
    let trimmed = src.trim();
    if trimmed.is_empty() {
        return None;
    }
    let app = crate::app()?;
    let scope = current_scope(&app);
    match cache_get(&scope, trimmed) {
        Some(CachedImage::Ready(img)) => return Some(img),
        Some(CachedImage::Loading | CachedImage::Failed) => return None,
        None => {}
    }

    cache_put(&scope, trimmed.to_owned(), CachedImage::Loading);
    let src_owned = trimmed.to_owned();
    let scope_owned = scope.clone();

    if trimmed.starts_with('/') && !trimmed.starts_with("//") {
        let endpoint = app.engine.borrow().endpoint_for("");
        let Some((base, token)) = endpoint else {
            cache_put(&scope_owned, src_owned, CachedImage::Failed);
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
                    Ok(buf) => cache_put(&scope_owned, src_owned, CachedImage::Ready(Image::from_rgba8(buf))),
                    Err(_) => cache_put(&scope_owned, src_owned, CachedImage::Failed),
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
                    Ok(buf) => cache_put(&scope_owned, src_owned, CachedImage::Ready(Image::from_rgba8(buf))),
                    Err(_) => cache_put(&scope_owned, src_owned, CachedImage::Failed),
                }
                refresh_visible_views();
            });
        });
    } else {
        cache_put(&scope_owned, src_owned, CachedImage::Failed);
    }
    None
}

/// Explicit user-triggered Play/Stop handler for `audio` and `video` blocks.
/// Never called automatically on render.
pub(super) fn toggle_media(kind: &str, key: &str, src: &str, title: &str, duration_ms: i32) {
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
            session: String::new(),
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
