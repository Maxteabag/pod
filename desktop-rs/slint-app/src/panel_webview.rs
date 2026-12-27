//! Lazy embedded `wry` WebView mounted inside `ArtifactSidePanel`'s preview
//! body for HTML reports, interactive HTML forms, and SVGs.
//!
//! Renderer lifecycle:
//! - Nothing (no GTK, no WebKit, no WebView2, no WKWebView) is initialized at
//!   app startup.
//! - A library offering HTML or a pending HTML read can prepare a single
//!   invisible, empty child. It receives no page, URL capability or draft.
//!   Only a visible, enabled, uncovered preview can navigate it.
//! - Switching to the Source tab or opening an overlay immediately hides the
//!   WebView so native child surfaces never z-order over Slint overlays.
//! - Closing the panel, switching to a non-HTML artifact, or disabling
//!   `inpanelwebview`
//!   drops the live page completely. Memory pressure releases the blank too.
//! - On headless/software backends or Wayland (where `wry::build_as_child` has
//!   no embeddable parent window handle), this module never panics and returns
//!   a clean fallback so the panel shows its summary and "Open in browser".

#[cfg(feature = "embedded-webview")]
use std::cell::RefCell;

#[cfg(feature = "embedded-webview")]
use slint::ComponentHandle;

use crate::AppWindow;

#[cfg(any(feature = "embedded-webview", test))]
fn player_navigation(target: &str, page: &str) -> bool {
    // The media URL is a subresource. A top-level visit may only open the
    // exact page issued to this child, with no arbitrary query or fragment.
    target == page
        && clarp_core::links::classify_webview_navigation(target, page)
            == clarp_core::links::WebViewNavigation::Allow
}

/// Logical pixel rectangle of the side panel's preview body in Slint window
/// coordinates (scaled by `window.window().scale_factor()`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PreviewBounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[allow(dead_code)]
impl PreviewBounds {
    pub fn is_usable(self) -> bool {
        self.width >= 16.0 && self.height >= 16.0
    }

    fn differs_from(self, other: Self) -> bool {
        (self.x - other.x).abs() >= 1.0
            || (self.y - other.y).abs() >= 1.0
            || (self.width - other.width).abs() >= 1.0
            || (self.height - other.height).abs() >= 1.0
    }
}

/// Physical pixel rectangle inside the native host window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PhysicalBounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl PhysicalBounds {
    pub fn is_usable(self) -> bool {
        self.width >= 16 && self.height >= 16
    }
}

/// Converts Slint logical preview bounds into exact physical pixels inside the
/// native host window, accounting for both monitor DPI and `uiScale` via
/// `scale_factor`, and clamping to the window's physical size so the child
/// surface never bleeds outside the window.
pub fn to_physical_bounds(
    bounds: PreviewBounds,
    scale_factor: f64,
    window_width: u32,
    window_height: u32,
) -> PhysicalBounds {
    if !bounds.is_usable() {
        return PhysicalBounds::default();
    }
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let edge = |position: f64, limit: u32| {
        let pixel = (position * scale).round() as u32;
        pixel.min(if limit == 0 { i32::MAX as u32 } else { limit.min(i32::MAX as u32) })
    };
    let x = edge(bounds.x, window_width);
    let y = edge(bounds.y, window_height);
    let right = edge(bounds.x + bounds.width, window_width);
    let bottom = edge(bounds.y + bounds.height, window_height);
    PhysicalBounds { x: x as i32, y: y as i32, width: right.saturating_sub(x), height: bottom.saturating_sub(y) }
}

/// Result of reconciling the embedded WebView with the current panel state.
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MountOutcome {
    /// Child WebView is live and visible over the preview body.
    Active,
    /// Panel is on Source tab, covered by an overlay, or still animating open.
    Hidden,
    /// WebView is not needed and has been completely dropped.
    TornDown,
    /// Display backend or build does not support embedded child WebViews.
    Fallback(String),
}

/// What the preview says where no web page can be embedded.
pub fn unavailable_hint() -> String {
    // i18n: Artifact panel, in place of the preview when this display can't show a web page inside the app
    clarp_core::tr!("The preview can’t be shown here. Open it in your browser.")
}

/// Clamps user artifact zoom to a sane range (`0.5`..=`3.0`).
pub fn clamp_zoom(zoom: f64) -> f64 {
    if zoom.is_finite() {
        zoom.clamp(0.5, 3.0)
    } else {
        1.0
    }
}

/// Computes the effective WebView zoom factor, compensating for XWayland
/// `force_zero_scaling` where GTK's integer scale (`gtk_scale = 1`) does not
/// reflect Slint's fractional monitor/UI scale (`slint_scale`).
pub fn effective_linux_zoom(user_zoom: f64, slint_scale: f64, gtk_scale: i32) -> f64 {
    let base = clamp_zoom(user_zoom);
    let ratio = if slint_scale.is_finite() && slint_scale > 0.0 {
        slint_scale / f64::from(gtk_scale.max(1))
    } else {
        1.0
    };
    (base * ratio).clamp(0.25, 6.0)
}

#[cfg(feature = "embedded-webview")]
#[path = "panel_webview/native.rs"]
mod imp;


#[cfg(not(feature = "embedded-webview"))]
mod imp {
    use super::*;

    pub(crate) fn prepare_when(_wanted: impl FnOnce(&crate::App, &AppWindow) -> bool + 'static) {}
    pub(crate) fn release_blank() {}

    #[cfg(feature = "e2e")]
    pub(crate) fn prepare_test_child(_window: &AppWindow) -> bool { false }
    #[cfg(feature = "e2e")]
    pub(crate) fn test_blank_ready() -> bool { false }

    pub fn is_supported(_window: &AppWindow) -> bool {
        false
    }

    pub fn displays(_url: &str) -> bool {
        false
    }

    #[cfg(feature = "e2e")]
    pub(crate) fn test_visit() -> Option<std::sync::Arc<str>> { None }

    pub fn is_alive() -> bool {
        false
    }

    pub fn reclaim_host_focus(_window: &AppWindow) {}

    pub fn teardown() {}

    pub fn window_shown(_shown: bool) {}

    pub fn set_bounds(_window: &AppWindow, _bounds: PreviewBounds) {}

    pub fn set_zoom(_window: &AppWindow, _zoom: f64) {}

    pub fn sync(
        _window: &AppWindow,
        should_exist: bool,
        visible: bool,
        url: &str,
        _bounds: PreviewBounds,
        _zoom: f64,
    ) -> MountOutcome {
        if !should_exist || url.is_empty() {
            MountOutcome::TornDown
        } else if !visible {
            MountOutcome::Hidden
        } else {
            MountOutcome::Fallback(unavailable_hint())
        }
    }
}

#[cfg(feature = "embedded-webview")]
pub(crate) use imp::{VideoChild, supports_window};

#[cfg(feature = "e2e")]
pub(crate) use imp::{prepare_test_child, test_blank_ready, test_visit};

pub(crate) use imp::{prepare_when, release_blank};
pub use imp::{displays, is_alive, is_supported, reclaim_host_focus, set_bounds, set_zoom, sync, teardown, window_shown};

/// Pure decision helper for whether an overlay/surface is covering the side
/// panel and must hide any native child WebView.
pub fn is_covered(
    overlay: &str,
    switcher_open: bool,
    surface: &str,
    video_fullscreen: bool,
    link_hints_active: bool,
) -> bool {
    let blocking_overlay = !overlay.is_empty() && overlay != "report";
    blocking_overlay || switcher_open || surface == "settings" || video_fullscreen || link_hints_active
}

#[cfg(test)]
mod tests;
