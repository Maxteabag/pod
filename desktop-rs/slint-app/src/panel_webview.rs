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
mod imp {
    use super::*;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use slint::winit_030::WinitWindowAccessor;
    use wry::dpi::{PhysicalPosition, PhysicalSize};
    use wry::{Rect, WebView, WebViewBuilder};

    struct LiveWebView {
        webview: WebView,
        url: String,
        allowed_url: std::sync::Arc<std::sync::Mutex<std::sync::Arc<str>>>,
        geometry: Geometry,
        zoom: f64,
        visible: bool,
        #[cfg(target_os = "linux")]
        gtk_pump: Option<slint::Timer>,
    }

    thread_local! {
        static LIVE: RefCell<Option<LiveWebView>> = const { RefCell::new(None) };
        #[cfg(target_os = "linux")]
        static GTK_READY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    struct Blank {
        parent: slint::Weak<AppWindow>,
        child: LiveWebView,
    }

    thread_local! {
        static PREPARED: RefCell<Option<Blank>> = const { RefCell::new(None) };
        static QUEUED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// The platform requires construction on the window thread. First finish
    /// the current presentation and start its HTTP request, then check that
    /// there is still a reason to initialize the renderer.
    pub(crate) fn prepare_when(wanted: impl FnOnce(&crate::App, &AppWindow) -> bool + 'static) {
        if is_alive() || PREPARED.with_borrow(Option::is_some) || QUEUED.replace(true) {
            return;
        }
        slint::Timer::single_shot(std::time::Duration::ZERO, move || {
            if !QUEUED.replace(false) { return; }
            let (Some(app), Some(window)) = (crate::app(), crate::window()) else { return };
            // Wry activates the application when constructing an AppKit
            // child, including a hidden one. Background prewarming must wait.
            #[cfg(target_os = "macos")]
            if window.window().with_winit_window(|w| w.has_focus()) != Some(true) {
                return;
            }
            if window.global::<crate::ChatLook>().get_window_shown()
                && !window.window().is_minimized()
                && clarp_core::prefs::in_panel_webview_enabled(app.engine.borrow().settings())
                && wanted(&app, &window)
                && is_supported(&window)
            {
                prepare_blank(&window);
            }
        });
    }

    pub(crate) fn release_blank() {
        QUEUED.set(false);
        let prior = PREPARED.with_borrow_mut(Option::take);
        if prior.is_some() {
            drop(prior);
            #[cfg(target_os = "linux")]
            flush_gtk();
        }
    }

    fn prepare_blank(window: &AppWindow) -> bool {
        if is_alive() || PREPARED.with_borrow(Option::is_some) { return false; }
        let bounds = PreviewBounds { x: 0.0, y: 0.0, width: 40.0, height: 40.0 };
        if !matches!(sync(window, true, true, "about:blank", bounds, 1.0), MountOutcome::Active) {
            return false;
        }
        let Some(child) = LIVE.with_borrow_mut(Option::take) else { return false };
        if child.visible || child.url != "about:blank" { return false; }
        PREPARED.set(Some(Blank { parent: window.as_weak(), child }));
        true
    }

    #[cfg(feature = "e2e")]
    pub(crate) fn prepare_test_child(window: &AppWindow) -> bool {
        prepare_blank(window)
    }

    #[cfg(feature = "e2e")]
    pub(crate) fn test_blank_ready() -> bool {
        PREPARED.with_borrow(|slot| {
            let Some(blank) = slot else { return false };
            #[cfg(target_os = "linux")]
            if blank.child.gtk_pump.is_some() { return false; }
            !blank.child.visible && blank.child.url == "about:blank"
                && blank.child.allowed_url.lock().is_ok_and(|url| url.as_ref() == "about:blank")
        })
    }

    #[derive(Clone, Copy, PartialEq)]
    struct Geometry {
        phys: PhysicalBounds,
        // Wry converts physical pixels to AppKit points using the current
        // backingScaleFactor, independently of Slint's user scale.
        #[cfg(target_os = "macos")]
        backing_scale: Option<f64>,
        #[cfg(target_os = "macos")]
        parent_height: u32,
    }

    fn geometry(window: &slint::Window, bounds: PreviewBounds) -> Geometry {
        let size = window.size();
        Geometry {
            phys: to_physical_bounds(bounds, f64::from(window.scale_factor()), size.width, size.height),
            #[cfg(target_os = "macos")]
            backing_scale: window.with_winit_window(|w| w.scale_factor()),
            #[cfg(target_os = "macos")]
            parent_height: size.height,
        }
    }

    // Wry 0.53 uses top-left physical pixels on Windows. On macOS it
    // converts them to points and flips Y for an unflipped parent NSView.
    fn to_rect(phys: PhysicalBounds) -> Rect {
        Rect {
            position: PhysicalPosition::new(phys.x, phys.y).into(),
            size: PhysicalSize::new(phys.width.max(1), phys.height.max(1)).into(),
        }
    }

    /// True when the active Slint window exposes a native parent handle that
    /// `wry::WebViewBuilder::build_as_child` can embed into.
    pub fn is_supported(window: &AppWindow) -> bool {
        supports_window(window.window())
    }

    pub(crate) fn supports_window(window: &slint::Window) -> bool {
        let raw = window.with_winit_window(|w| w.window_handle().ok().map(|h| h.as_raw()))
            .flatten();
        match raw {
            #[cfg(target_os = "macos")]
            Some(RawWindowHandle::AppKit(_)) => true,
            #[cfg(target_os = "windows")]
            Some(RawWindowHandle::Win32(_)) => true,
            #[cfg(target_os = "linux")]
            Some(RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_)) => true,
            _ => false,
        }
    }

    #[cfg(target_os = "linux")]
    fn ensure_gtk() -> Result<(), String> {
        use gtk::prelude::ObjectExt;
        if GTK_READY.with(|g| g.get()) {
            return Ok(());
        }
        // WebKitGTK's DMABUF renderer inside a foreign X11 child window on
        // Wayland/XWayland compositors (such as Hyprland) can freeze its
        // viewport at the initial width and leave the rest of the ARGB child
        // window transparent. Disable DMABUF unless explicitly overridden.
        if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
            // SAFETY: called lazily on the main thread before WebKitGTK spawns
            // its web process.
            unsafe {
                std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
            }
        }
        // Restrict GTK to X11 before initialization so a Wayland environment
        // (`GDK_BACKEND=wayland,x11,*` + `WAYLAND_DISPLAY`) can never cause
        // GTK to open a Wayland display while winit holds an X11 window.
        gtk::gdk::set_allowed_backends("x11");
        gtk::init().map_err(|e| e.to_string())?;
        let display = gtk::gdk::Display::default()
            .ok_or_else(|| "GTK initialized without a default display".to_owned())?;
        let display_type = display.type_().name();
        if !display_type.contains("X11") {
            return Err(format!("GTK display backend is {display_type}, not X11"));
        }
        GTK_READY.with(|g| g.set(true));
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn start_gtk_pump() -> slint::Timer {
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(16), || {
            while gtk::events_pending() {
                gtk::main_iteration_do(false);
            }
        });
        timer
    }

    #[cfg(target_os = "linux")]
    fn flush_gtk() {
        if GTK_READY.with(|g| g.get()) {
            while gtk::events_pending() {
                gtk::main_iteration_do(false);
            }
            if let Some(display) = gtk::gdk::Display::default() {
                display.flush();
            }
        }
    }

    /// Forces the foreign X11 container window and GTK widget hierarchy to an
    /// opaque background so an ARGB winit parent never shows desktop wallpaper
    /// through unpainted regions of the child window, and forwards bare Escape
    /// presses to close the side panel even when the webview holds focus.
    #[cfg(target_os = "linux")]
    fn configure_linux_surface(webview: &WebView) {
        use gtk::prelude::{BinExt, Cast, CssProviderExt, StyleContextExt, WidgetExt, WidgetExtManual};
        use wry::WebViewExtUnix;

        let wk = webview.webview();
        let provider = gtk::CssProvider::new();
        let _ = provider.load_from_data(b"window, box { background-color: #ffffff; background-image: none; }");
        if let Some(toplevel) = wk.toplevel().and_then(|w| w.downcast::<gtk::Window>().ok()) {
            toplevel.set_app_paintable(false);
            toplevel.style_context().add_provider(&provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
            if let Some(child) = toplevel.child() {
                child.style_context().add_provider(&provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
            }
        }
        wk.add_events(
            gtk::gdk::EventMask::SCROLL_MASK | gtk::gdk::EventMask::SMOOTH_SCROLL_MASK,
        );
        wk.connect_key_press_event(|_, event| {
            let state = event.state();
            let ctrl = state.contains(gtk::gdk::ModifierType::CONTROL_MASK);
            let other_mods = state.intersects(
                gtk::gdk::ModifierType::MOD1_MASK | gtk::gdk::ModifierType::SUPER_MASK,
            );
            if !ctrl && !other_mods && event.keyval() == gtk::gdk::keys::constants::Escape {
                let _ = slint::invoke_from_event_loop(|| {
                    if let (Some(app), Some(window)) = (crate::app(), crate::window())
                        && crate::artifact_panel::is_open(&window)
                    {
                        crate::artifact_panel::close(&app, &window);
                    }
                });
                return gtk::glib::Propagation::Stop;
            }
            if ctrl && !other_mods {
                let kv = event.keyval();
                let ch = kv.to_unicode();
                let action = if matches!(ch, Some('+') | Some('='))
                    || kv == gtk::gdk::keys::constants::KP_Add
                {
                    Some(1)
                } else if matches!(ch, Some('-') | Some('_'))
                    || kv == gtk::gdk::keys::constants::KP_Subtract
                {
                    Some(-1)
                } else if ch == Some('0') || kv == gtk::gdk::keys::constants::KP_0 {
                    Some(0)
                } else {
                    None
                };
                if let Some(dir) = action {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(window) = crate::window() {
                            match dir {
                                1 => crate::artifact_panel::zoom_in(&window),
                                -1 => crate::artifact_panel::zoom_out(&window),
                                _ => crate::artifact_panel::zoom_reset(&window),
                            }
                        }
                    });
                    return gtk::glib::Propagation::Stop;
                }
            }
            gtk::glib::Propagation::Proceed
        });
        wk.connect_scroll_event(|_, event| {
            if !event.state().contains(gtk::gdk::ModifierType::CONTROL_MASK) {
                return gtk::glib::Propagation::Proceed;
            }
            let step = match event.direction() {
                gtk::gdk::ScrollDirection::Up => Some(1),
                gtk::gdk::ScrollDirection::Down => Some(-1),
                gtk::gdk::ScrollDirection::Smooth => {
                    let (_, dy) = event.delta();
                    if dy < -0.01 {
                        Some(1)
                    } else if dy > 0.01 {
                        Some(-1)
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some(delta) = step {
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(window) = crate::window() {
                        crate::artifact_panel::step_zoom(&window, delta);
                    }
                });
                return gtk::glib::Propagation::Stop;
            }
            gtk::glib::Propagation::Proceed
        });
    }

    #[cfg(target_os = "linux")]
    fn compute_zoom(window: &AppWindow, webview: &WebView, user_zoom: f64) -> f64 {
        use gtk::prelude::WidgetExt;
        use wry::WebViewExtUnix;
        let slint_scale = f64::from(window.window().scale_factor());
        let gtk_scale = webview.webview().scale_factor();
        effective_linux_zoom(user_zoom, slint_scale, gtk_scale)
    }

    #[cfg(not(target_os = "linux"))]
    fn compute_zoom(_window: &AppWindow, _webview: &WebView, user_zoom: f64) -> f64 {
        clamp_zoom(user_zoom)
    }

    fn apply_zoom(window: &AppWindow, webview: &WebView, user_zoom: f64) -> f64 {
        let target = compute_zoom(window, webview, user_zoom);
        if let Err(error) = webview.zoom(target) {
            eprintln!("clarp-slint: webview zoom failed: {error}");
        }
        #[cfg(target_os = "linux")]
        flush_gtk();
        target
    }

    /// Synchronizes the X11 child window, GTK toplevel, container box, and
    /// WebKitWebView to `phys` in one step. `wry`'s stock X11 `set_bounds`
    /// resizes the foreign `GdkWindow` without updating `GtkWindow`'s default
    /// size or `WebKitWebView`'s size request, allowing GTK to snap the webview
    /// back to its initial width inside a larger transparent X11 window.
    #[cfg(target_os = "linux")]
    fn apply_bounds(webview: &WebView, phys: PhysicalBounds) -> Result<(), String> {
        use gtk::prelude::{BinExt, Cast, GtkWindowExt, WidgetExt};
        use wry::WebViewExtUnix;

        let wk = webview.webview();
        let gtk_scale = i32::max(1, wk.scale_factor());
        let gx = phys.x / gtk_scale;
        let gy = phys.y / gtk_scale;
        let gw = ((phys.width as i32) / gtk_scale).max(1);
        let gh = ((phys.height as i32) / gtk_scale).max(1);

        wk.set_size_request(gw, gh);
        if let Some(toplevel) = wk.toplevel().and_then(|w| w.downcast::<gtk::Window>().ok()) {
            toplevel.set_default_size(gw, gh);
            toplevel.resize(gw, gh);
            if let Some(gdk_win) = toplevel.window() {
                gdk_win.move_resize(gx, gy, gw, gh);
            }
            let alloc = gtk::Allocation::new(0, 0, gw, gh);
            toplevel.size_allocate(&alloc);
            if let Some(child) = toplevel.child() {
                child.size_allocate(&alloc);
            }
            wk.size_allocate(&alloc);
            toplevel.queue_resize();
            toplevel.queue_draw();
        } else {
            webview.set_bounds(to_rect(phys)).map_err(|e| e.to_string())?;
        }
        flush_gtk();
        Ok(())
    }

    #[cfg(not(target_os = "linux"))]
    fn apply_bounds(webview: &WebView, phys: PhysicalBounds) -> Result<(), String> {
        webview.set_bounds(to_rect(phys)).map_err(|e| e.to_string())
    }

    fn hide(webview: &WebView) {
        if let Err(error) = webview.set_visible(false) {
            eprintln!("clarp-slint: webview hide failed: {error}");
        }
        // On AppKit the first responder is independent of window activation.
        // On WebView2 this moves focus out of the hidden controller.
        #[cfg(not(target_os = "linux"))]
        let _ = webview.focus_parent();
    }

    fn build_child(
        window: &slint::Window,
        bounds: PhysicalBounds,
        url: &str,
        visible: bool,
        configure: impl for<'a> FnOnce(WebViewBuilder<'a>) -> WebViewBuilder<'a>,
    ) -> Result<WebView, String> {
        // WebView2 still needs an on-disk user-data folder in InPrivate mode.
        // Its default lives next to the executable, including in Program Files.
        #[cfg(target_os = "windows")]
        let mut context = {
            let dir = clarp_core::media::cache_dir().ok_or("No cache folder for WebView2")?.join("webview2");
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            wry::WebContext::new(Some(dir))
        };
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            window.with_winit_window(|w| {
                #[cfg(target_os = "windows")]
                let builder = WebViewBuilder::new_with_web_context(&mut context);
                #[cfg(not(target_os = "windows"))]
                let builder = WebViewBuilder::new();
                configure(builder
                    .with_incognito(true)
                    .with_url(url)
                    .with_bounds(to_rect(bounds))
                    .with_transparent(false)
                    .with_focused(false)
                    .with_visible(visible)
                    .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
                    .with_download_started_handler(|_, _| false))
                .build_as_child(w)
            })
        })).map_err(|_| "WebView panicked while mounting".to_owned())?
            .ok_or_else(unavailable_hint)?.map_err(|e| e.to_string())
    }

    #[cfg(target_os = "linux")]
    struct VideoGtk(slint::Timer);

    #[cfg(target_os = "linux")]
    impl Drop for VideoGtk {
        fn drop(&mut self) {
            self.0.stop();
            flush_gtk();
            if let Some(display) = gtk::gdk::Display::default() {
                // GTK and winit use separate X connections. Complete the
                // child's unmap and destroy before winit closes its parent.
                display.sync();
            }
        }
    }

    pub(crate) struct VideoChild {
        webview: WebView,
        geometry: Geometry,
        visible: bool,
        #[cfg(target_os = "linux")]
        _pump: VideoGtk,
    }

    impl VideoChild {
        pub fn new(
            window: &slint::Window,
            bounds: PreviewBounds,
            page: &str,
            receive: impl Fn(&str) + 'static,
        ) -> Result<Self, String> {
            #[cfg(target_os = "linux")]
            ensure_gtk()?;
            let geometry = geometry(window, bounds);
            let allowed = page.to_owned();
            let ipc_page = allowed.clone();
            let webview = build_child(window, geometry.phys, page, false, |builder| {
                builder.with_background_color((0, 0, 0, 255))
                    .with_navigation_handler(move |url| player_navigation(&url, &allowed))
                    .with_ipc_handler(move |request| {
                        if request.uri() == ipc_page.as_str() {
                            receive(request.body());
                        }
                    })
            })?;
            Ok(Self { webview, geometry, visible: false, #[cfg(target_os = "linux")] _pump: VideoGtk(start_gtk_pump()) })
        }

        pub fn update(&mut self, window: &slint::Window, bounds: PreviewBounds) -> Result<(), String> {
            let geometry = geometry(window, bounds);
            if geometry != self.geometry {
                apply_bounds(&self.webview, geometry.phys)?;
                self.geometry = geometry;
            }
            if !self.visible {
                self.webview.set_visible(true).map_err(|e| e.to_string())?;
                self.visible = true;
            }
            Ok(())
        }

        pub fn hide(&mut self) {
            if self.visible {
                hide(&self.webview);
                self.visible = false;
            }
        }

        pub fn set_zoom(&self, window: &AppWindow, zoom: f64) {
            apply_zoom(window, &self.webview, zoom);
        }

        pub fn script(&self, script: &str) {
            if let Err(error) = self.webview.evaluate_script(script) {
                eprintln!("clarp-slint: video WebView script failed: {error}");
            }
        }
    }

    impl Drop for VideoChild {
        fn drop(&mut self) {
            self.hide();
        }
    }

    pub fn displays(url: &str) -> bool {
        LIVE.with(|slot| slot.borrow().as_ref().is_some_and(|page| page.url == url))
    }

    #[cfg(feature = "e2e")]
    pub(crate) fn test_visit() -> Option<std::sync::Arc<str>> {
        LIVE.with(|slot| {
            let live = slot.borrow();
            let page = live.as_ref()?;
            let url = page.allowed_url.lock().ok()?.clone();
            Some(url)
        })
    }

    pub fn is_alive() -> bool {
        LIVE.with(|l| l.borrow().is_some())
    }

    /// Restores X11/native keyboard focus to the parent winit host window so
    /// an embedded child WebView (GTK/WebKitGTK on Linux X11/XWayland) never
    /// leaves the main Slint window unresponsive to keystrokes after clicking
    /// back into Slint or hiding/closing the WebView.
    pub fn reclaim_host_focus(window: &AppWindow) {
        #[cfg(target_os = "linux")]
        {
            flush_gtk();
        }
        window.window().with_winit_window(|w| {
            w.focus_window();
        });
    }

    pub fn teardown() {
        let was_alive = LIVE.with(|l| {
            if let Some(live) = l.borrow_mut().take() {
                if live.visible {
                    hide(&live.webview);
                }
                drop(live);
                #[cfg(target_os = "linux")]
                flush_gtk();
                true
            } else {
                false
            }
        });
        if was_alive && let Some(window) = crate::window() {
            reclaim_host_focus(&window);
        }
    }

    pub fn set_bounds(window: &AppWindow, bounds: PreviewBounds) {
        let geometry = geometry(window.window(), bounds);
        let phys = geometry.phys;
        if !phys.is_usable() {
            return;
        }
        LIVE.with(|l| {
            if let Some(live) = l.borrow_mut().as_mut()
                && geometry != live.geometry
            {
                if let Err(error) = apply_bounds(&live.webview, phys) {
                    eprintln!("clarp-slint: webview set_bounds failed: {error}");
                } else {
                    live.geometry = geometry;
                }
            }
        });
    }

    pub fn set_zoom(window: &AppWindow, zoom: f64) {
        LIVE.with(|l| {
            if let Some(live) = l.borrow_mut().as_mut() {
                let applied = apply_zoom(window, &live.webview, zoom);
                live.zoom = applied;
            }
        });
    }

    pub fn sync(
        window: &AppWindow,
        should_exist: bool,
        visible: bool,
        url: &str,
        bounds: PreviewBounds,
        zoom: f64,
    ) -> MountOutcome {
        if !should_exist || url.is_empty() {
            teardown();
            return MountOutcome::TornDown;
        }

        let geometry = geometry(window.window(), bounds);
        let phys = geometry.phys;

        // Hide without spawning when on Source tab, covered by an overlay,
        // or before the panel has measurable geometry.
        if !visible || !phys.is_usable() {
            let became_hidden = LIVE.with(|l| {
                if let Some(live) = l.borrow_mut().as_mut()
                    && live.visible
                {
                    hide(&live.webview);
                    live.visible = false;
                    #[cfg(target_os = "linux")]
                    {
                        flush_gtk();
                        live.gtk_pump = None;
                    }
                    return true;
                }
                false
            });
            if became_hidden {
                reclaim_host_focus(window);
            }
            return MountOutcome::Hidden;
        }

        if url != "about:blank" && !is_alive() {
            QUEUED.set(false);
            if let Some(blank) = PREPARED.with_borrow_mut(Option::take)
                && blank.parent.upgrade().is_some_and(|parent| std::ptr::eq(parent.window(), window.window()))
            {
                LIVE.set(Some(blank.child));
            }
        }

        // Update existing live WebView in place.
        let updated = LIVE.with(|l| {
            let mut slot = l.borrow_mut();
            let Some(live) = slot.as_mut() else {
                return false;
            };
            if live.url != url {
                if let Ok(mut guard) = live.allowed_url.lock() {
                    *guard = std::sync::Arc::from(url);
                }
                if let Err(error) = live.webview.load_url(url) {
                    eprintln!("clarp-slint: webview load_url failed: {error}");
                    // Do not keep displaying the preceding report as the new one.
                    return false;
                } else {
                    live.url = url.to_owned();
                }
            }
            let became_visible = !live.visible;
            if geometry != live.geometry || became_visible {
                if let Err(error) = apply_bounds(&live.webview, phys) {
                    eprintln!("clarp-slint: webview set_bounds failed: {error}");
                    return false;
                }
                live.geometry = geometry;
            }
            if became_visible {
                if let Err(error) = live.webview.set_visible(true) {
                    eprintln!("clarp-slint: webview show failed: {error}");
                    return false;
                }
                live.visible = true;
                #[cfg(target_os = "linux")]
                if live.gtk_pump.is_none() {
                    live.gtk_pump = Some(start_gtk_pump());
                }
            }
            let desired_zoom = compute_zoom(window, &live.webview, zoom);
            if (desired_zoom - live.zoom).abs() > 0.005 || became_visible {
                live.zoom = apply_zoom(window, &live.webview, zoom);
            }
            true
        });
        if updated {
            return MountOutcome::Active;
        }

        if is_alive() { teardown(); }

        // Lazy spawn: only reached when visible, enabled, and supported.
        if !is_supported(window) {
            return MountOutcome::Fallback(unavailable_hint());
        }

        #[cfg(target_os = "linux")]
        if let Err(error) = ensure_gtk() {
            eprintln!("clarp-slint: GTK init failed for embedded webview: {error}");
            return MountOutcome::Fallback(unavailable_hint());
        }

        let allowed_url = std::sync::Arc::new(std::sync::Mutex::new(std::sync::Arc::<str>::from(url)));
        let nav_allowed = allowed_url.clone();
        let built = build_child(window.window(), phys, url, url != "about:blank", |builder| {
                let builder = builder.with_background_color((255, 255, 255, 255))
                    .with_navigation_handler(move |target| {
                        let current = nav_allowed
                            .lock()
                            .map(|g| g.clone())
                            .unwrap_or_default();
                        match clarp_core::links::classify_webview_navigation(&target, &current) {
                            clarp_core::links::WebViewNavigation::Allow => true,
                            clarp_core::links::WebViewNavigation::OpenExternal => {
                                let _ = slint::invoke_from_event_loop(move || {
                                    // A navigation queued before a close or
                                    // A → B → A switch belongs to the old load.
                                    let active = LIVE.with(|slot| slot.borrow().as_ref().is_some_and(|live| {
                                        live.visible && live.allowed_url.lock().is_ok_and(|url| {
                                            std::sync::Arc::ptr_eq(&url, &current)
                                        })
                                    }));
                                    if active { crate::view::open_link(&target); }
                                });
                                false
                            }
                            clarp_core::links::WebViewNavigation::Deny => false,
                        }
                    });
                #[cfg(target_os = "linux")]
                let builder = if url == "about:blank" {
                    // Stop idle GTK ticks once the empty document finishes.
                    // A late callback must never stop a live or newer child.
                    let identity = std::sync::Arc::downgrade(&allowed_url);
                    builder.with_on_page_load_handler(move |stage, url| {
                        if matches!(stage, wry::PageLoadEvent::Finished) && url == "about:blank" {
                            let identity = identity.clone();
                            let _ = slint::invoke_from_event_loop(move || {
                                PREPARED.with_borrow_mut(|pending| {
                                    if let Some(blank) = pending
                                        && identity.ptr_eq(&std::sync::Arc::downgrade(&blank.child.allowed_url))
                                    {
                                        blank.child.gtk_pump = None;
                                    }
                                });
                            });
                        }
                    })
                } else {
                    builder
                };
                #[cfg(feature = "e2e")]
                let builder = if std::env::var("CLARP_TEST_PRIVATE_X11").as_deref() == Ok("1") {
                    builder.with_document_title_changed_handler(crate::e2e::web_timing::on_title)
                } else {
                    builder
                };
                builder
        });

        match built {
            Ok(webview) => {
                #[cfg(target_os = "linux")]
                configure_linux_surface(&webview);
                let _ = apply_bounds(&webview, phys);
                let applied_zoom = apply_zoom(window, &webview, zoom);
                #[cfg(target_os = "linux")]
                let gtk_pump = Some(start_gtk_pump());
                LIVE.with(|l| {
                    *l.borrow_mut() = Some(LiveWebView {
                        webview,
                        url: url.to_owned(),
                        allowed_url,
                        geometry,
                        zoom: applied_zoom,
                        visible: url != "about:blank",
                        #[cfg(target_os = "linux")]
                        gtk_pump,
                    });
                });
                MountOutcome::Active
            }
            Err(error) => {
                eprintln!("clarp-slint: embedded webview unavailable: {error}");
                MountOutcome::Fallback(unavailable_hint())
            }

        }
    }
}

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
pub use imp::{displays, is_alive, is_supported, reclaim_host_focus, set_bounds, set_zoom, sync, teardown};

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
