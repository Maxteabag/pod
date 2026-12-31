//! Offscreen pages never receive a live URL, grants, drafts or a form bridge.
//! Only a visible card requests rendering. It looks up the finished image by
//! revision so a late worker cannot overwrite a different row or a new theme.

use crate::org_view::cards as page;
use crate::people_view::things;
use crate::{ArtifactBridge, control::bindings::*, model_sync::LruCache};
use clarp_core::artifact_summary as summary;
use clarp_core::chat_key::names_shared;
use clarp_engine::Engine;
use serde_json::Value;
use slint::{ComponentHandle, Image, SharedString};
use std::cell::{Cell, RefCell};
use std::hash::{Hash, Hasher};

#[cfg(target_os = "linux")]
mod sandbox;

type Pixels = slint::SharedPixelBuffer<slint::Rgba8Pixel>;
type Key = (SharedString, bool);

// At most ten 1280 x 960 RGBA frames (~47 MiB), plus one worker. Waiting
// cards request again only while visible. No HTML backlogs on fast scroll.
thread_local! {
    static CACHE: RefCell<LruCache<Key, Option<Image>>> = RefCell::new(LruCache::new(10));
    static BUSY: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn trim() {
    CACHE.with_borrow_mut(LruCache::clear);
    refresh();
}

fn refresh() {
    if let Some(window) = crate::window() {
        let bridge = window.global::<ArtifactBridge>();
        bridge.set_preview_epoch(bridge.get_preview_epoch().wrapping_add(1));
    }
}

fn available() -> bool {
    #[cfg(target_os = "linux")]
    {
        sandbox::browser().is_some()
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

fn revision(row: &Value) -> Option<String> {
    if !matches!(row["type"].as_str(), Some("html_form" | "html_report"))
        || !row["deleted_at"].is_null()
    {
        return None;
    }
    let marker = summary::content_marker(row);
    let content = row["content"].as_str();
    if content.is_none()
        && !(row["type"] == "html_form"
            && marker
                .as_ref()?
                .bytes
                .is_some_and(|bytes| (1..=clarp_engine::EVENT_ITEM_BYTES).contains(&bytes)))
    {
        return None;
    }
    if content.is_some_and(|html| html.trim().is_empty()) {
        return None;
    }
    // Keep the same key while the Host's verified body arrives. Old Hosts
    // can replace an unversioned body in place.
    let digest = marker.and_then(|m| m.sha256).or_else(|| {
        (row["version"].is_null() && row["revision"].is_null())
            .then(|| content.map(summary::sha256_hex))
            .flatten()
    });
    serde_json::to_string(&(
        &row["type"],
        &row["artifact_id"],
        &row["version"],
        &row["revision"],
        &row["updated_at"],
        &row["content_omitted"],
        digest,
    ))
    .ok()
}

fn scoped_key(engine: &Engine, session: &str, row: &Value) -> Option<String> {
    let revision = revision(row)?;
    let mut hash = std::hash::DefaultHasher::new();
    engine.media_pairing_for(session)?.hash(&mut hash);
    let source = (
        engine.artifact_host_scope(session)?,
        hash.finish(),
        session,
        revision,
    );
    Some(summary::sha256_hex(&serde_json::to_string(&source).ok()?))
}

pub(super) fn key(engine: &Engine, row: &Value) -> Option<String> {
    if !matches!(row["type"].as_str(), Some("html_form" | "html_report")) || !available() {
        return None;
    }
    scoped_key(engine, row["session"].as_str()?, row)
}

pub(super) fn bind(bridge: &ArtifactBridge<'_>) {
    bridge.on_html_image(|id, light, _| {
        CACHE
            .with_borrow_mut(|c| c.get_cloned(&(id, light)))
            .flatten()
            .unwrap_or_default()
    });
    bridge.on_html_settled(|id, light, _| CACHE.with_borrow(|c| c.contains_key(&(id, light))));
    bridge.bind_html_action(action);
}

fn action(pane: SharedString, id: SharedString, stamp: SharedString, open: bool) {
    let (Some(app), Some(window)) = (crate::app(), crate::window()) else {
        return;
    };
    let key = (stamp, window.global::<crate::Palette>().get_light());
    if !open && (BUSY.get() || CACHE.with_borrow(|cache| cache.contains_key(&key))) {
        return;
    }
    let shared = names_shared(&id);
    let session = if pane == page::PLACE {
        page::drawn(&app, &window, &id).map(|card| card.id.to_string())
    } else {
        let panes = app.pane_state.borrow();
        let pane = panes.iter().find(|p| p.id == pane.as_str() && p.is_shown());
        pane.map(|p| if shared { id.to_string() } else { p.session.to_string() })
    };
    let Some(session) = session else { return };
    let mut engine = app.engine.borrow_mut();
    let Some((row, state, _)) = engine.selected_report_row(&session, &id) else {
        return;
    };
    if scoped_key(&engine, &session, row).as_deref() != Some(key.0.as_str()) {
        return;
    }
    if open {
        let kind = super::text(row, "type");
        drop(engine);
        if shared {
            return super::open(&app, &window, &id);
        }
        super::cancel_pending_open(&app);
        super::browser::open_card(&app, &window, &id, Some((&session, &kind)));
        return;
    }
    let Some(html) = row["content"].as_str() else {
        match state {
            clarp_engine::Hydration::Omitted => engine.preview_html_body(&session, &id),
            clarp_engine::Hydration::Loading if shared => {
                drop(engine);
                things::read_for_card(&app, &id);
            }
            clarp_engine::Hydration::Loading => {}
            _ => finish(key, None),
        }
        return;
    };
    let html = html.to_owned();
    drop(engine);
    BUSY.set(true);
    if shared {
        things::card_has_it(&app, &id);
    }
    crate::platform::runtime::handle().spawn_blocking(move || {
        let pixels = std::panic::catch_unwind(|| render(&html, key.1))
            .ok()
            .flatten();
        let _ = slint::invoke_from_event_loop(move || {
            BUSY.set(false);
            finish(key, pixels);
        });
    });
}

fn finish(key: Key, pixels: Option<Pixels>) {
    CACHE.with_borrow_mut(|cache| cache.insert(key, pixels.map(Image::from_rgba8)));
    refresh();
}

fn render(html: &str, light: bool) -> Option<Pixels> {
    #[cfg(target_os = "linux")]
    {
        sandbox::render(html, light)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (html, light);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cache_tracks_revisions_and_legacy_unversioned_bodies() {
        let mut row = json!({"type":"html_report","artifact_id":"a","content":"<p>one</p>"});
        let first = revision(&row);
        assert!(first.is_some());
        row["content"] = "<p>two</p>".into();
        assert_ne!(revision(&row), first);
        row["version"] = 1.into();
        let old = revision(&row);
        row["version"] = 2.into();
        assert_ne!(revision(&row), old);
        row["type"] = "document".into();
        assert_eq!(revision(&row), None);
    }

    #[test]
    fn omitted_bodies_respect_the_host_read_budget() {
        let mut row = json!({"type":"html_form","artifact_id":"a","version":1,
            "content_omitted":{"reason":"summary","bytes":100}});
        let marker = revision(&row);
        assert!(marker.is_some());
        row["content"] = "<p>one</p>".into();
        assert_eq!(revision(&row), marker);
        row["content"] = Value::Null;
        row["content_omitted"]["bytes"] = 2_000_000.into();
        assert_eq!(revision(&row), None);
    }
}
