//! Custom Host Dashboards surface (`dashboards.slint`): sidebar picker for all
//! Host dashboards, native Slint rendering of JSON `render_spec` dashboards
//! (KPI metrics, progress bars, bar charts, list/KV rows, pills, action buttons,
//! tables, cards, dividers), live refresh, auto-refresh timer, and loopback
//! interactive HTML dashboard serving with the `window.clarpDashboard` bridge.

use crate::control::bindings::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::net::{TcpListener, TcpStream};
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use clarp_core::chat_key::Session;
use clarp_core::dashboards::{NativeActionItem, NativeDashboardAction};
use clarp_engine::Change;
use clarp_presenter::dashboards as presenter;
use serde_json::{Value, json};
use slint::ComponentHandle;

use crate::{App, AppWindow, DashboardListItem, DashboardsBridge, RowAction, model_sync, native_ui, pump_now};

thread_local! {
    /// Interactive actions indexed by `action_index` from the active native dashboard.
    static ACTIONS: RefCell<Vec<NativeActionItem>> = const { RefCell::new(Vec::new()) };
    /// The open page's own "…" menu entries; a row's id is its position here.
    static MENU: RefCell<Vec<NativeActionItem>> = const { RefCell::new(Vec::new()) };
    /// Inline delete confirmation state for the currently selected dashboard.
    static CONFIRM_DELETE: Cell<bool> = const { Cell::new(false) };
    /// True when opened directly via a pinned standalone Activity Bar item.
    static STANDALONE_MODE: Cell<bool> = const { Cell::new(false) };
    /// Active auto-refresh timer (when `refresh_interval_sec >= 5`).
    static AUTO_REFRESH: RefCell<Option<(String, u64, slint::Timer)>> = const { RefCell::new(None) };
}

fn dispatch_native_action(app: &Rc<App>, window: &AppWindow, action: &NativeDashboardAction) {
    match action.kind.as_str() {
        "refresh" => {
            app.engine.borrow_mut().refresh_active_dashboard();
        }
        "open_chat" => {
            if !action.session.is_empty() {
                crate::updates_view::open_chat(app, window, &action.session);
            }
        }
        "send_agent" => {
            if !action.session.is_empty() && !action.text.is_empty() {
                let name = app.engine.borrow().chat_name(&action.session);
                app.engine
                    .borrow_mut()
                    .send_to(&Session::new(&action.session), &action.text, true);
                app.engine
                    .borrow_mut()
                    // i18n: Dashboards, confirmation after a button sent a message; the value is the agent
                    .set_dashboards_toast(&clarp_core::tr!("Sent to {}", name));
            }
        }
        "open_url" => {
            let trimmed = action.url.trim();
            if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
                crate::view::open_link(trimmed);
            }
        }
        "drill_down" => {
            let title = if action.title.is_empty() {
                "Details"
            } else {
                action.title.as_str()
            };
            if let Some(spec) = &action.spec {
                app.engine
                    .borrow_mut()
                    .push_dashboard_drill_inline(title, (**spec).clone());
            } else if !action.id.is_empty() {
                app.engine.borrow_mut().push_dashboard_drill_action(
                    title,
                    &action.id,
                    action.payload.clone(),
                );
            }
        }
        _ => {
            let dash_id = app.engine.borrow().selected_dashboard_id().to_owned();
            let action_id = if action.id.is_empty() {
                action.kind.as_str()
            } else {
                action.id.as_str()
            };
            if !dash_id.is_empty() && !action_id.is_empty() {
                app.engine
                    .borrow_mut()
                    .run_dashboard_action(&dash_id, action_id, action.payload.clone());
            }
        }
    }
    pump_now(app);
}

/// The "…" menu's row that deletes the dashboard itself.
const DELETE: &str = "delete";

/// Runs a button or a menu entry of the open page. One that destroys something asks first.
fn run_item(app: &Rc<App>, window: &AppWindow, item: NativeActionItem) {
    if !item.is_destructive() {
        return dispatch_native_action(app, window, &item.action);
    }
    fn owner(app: &App) -> (String, String) {
        let engine = app.engine.borrow();
        (engine.selected_dashboard_id().to_owned(), engine.form_event_origin())
    }
    let asked = owner(app);
    confirm_destructive(app, window, item.label, move |app, window| {
        if owner(app) == asked {
            dispatch_native_action(app, window, &item.action);
        }
    });
}

/// The question before a page's button or menu entry that destroys something runs.
pub(super) fn confirm_destructive(
    app: &Rc<App>,
    window: &AppWindow,
    label: String,
    on_confirm: impl FnOnce(&Rc<App>, &AppWindow) + 'static,
) {
    // i18n: Dashboards, title of the question before a button or menu entry that destroys something runs; the value is its own name
    let title = clarp_core::tr!("{}?", label);
    // i18n: Dashboards, the question itself, before a button or menu entry that destroys something runs
    let message = clarp_core::tr!("This runs on your computer and may not be undoable.");
    crate::look::confirm_callback(app, window, title, message, label, true, on_confirm);
}

fn sync_auto_refresh(window: &AppWindow, selected_id: &str, interval_sec: u64) {
    if window.get_surface() != "dashboards" || selected_id.is_empty() || interval_sec < 5 {
        AUTO_REFRESH.with(|t| t.borrow_mut().take());
        return;
    }
    let unchanged = AUTO_REFRESH.with(|t| {
        t.borrow()
            .as_ref()
            .is_some_and(|(id, secs, _)| id == selected_id && *secs == interval_sec)
    });
    if unchanged {
        return;
    }
    let id_owned = selected_id.to_owned();
    let timer = slint::Timer::default();
    timer.start(
        slint::TimerMode::Repeated,
        Duration::from_secs(interval_sec),
        move || {
            let (Some(app), Some(window)) = (crate::app(), crate::window()) else {
                return;
            };
            if window.get_surface() != "dashboards" {
                AUTO_REFRESH.with(|t| t.borrow_mut().take());
                return;
            }
            let engine = app.engine.borrow();
            let should = engine.connected()
                && !engine.outage_active()
                && engine.selected_dashboard_id() == id_owned
                && !engine.dashboard_detail_loading();
            drop(engine);
            if should {
                app.engine.borrow_mut().select_dashboard(&id_owned);
                pump_now(&app);
            }
        },
    );
    AUTO_REFRESH.with(|t| *t.borrow_mut() = Some((selected_id.to_owned(), interval_sec, timer)));
}

/// Wires `DashboardsBridge` callbacks once at startup.
pub fn wire(window: &AppWindow) {
    let bridge = window.global::<DashboardsBridge>();
    bridge.bind_select(|id| {
        CONFIRM_DELETE.with(|c| c.set(false));
        if let Some(app) = crate::app() {
            app.engine.borrow_mut().select_dashboard(&id);
            pump_now(&app);
        }
    });
    bridge.bind_refresh_list(|| {
        CONFIRM_DELETE.with(|c| c.set(false));
        if let Some(app) = crate::app() {
            app.engine.borrow_mut().load_dashboards();
            pump_now(&app);
        }
    });
    bridge.bind_refresh_active(|| {
        CONFIRM_DELETE.with(|c| c.set(false));
        if let Some(app) = crate::app() {
            app.engine.borrow_mut().refresh_active_dashboard();
            pump_now(&app);
        }
    });
    bridge.bind_run_action(|index| {
        let item = ACTIONS.with(|a| {
            usize::try_from(index)
                .ok()
                .and_then(|i| a.borrow().get(i).cloned())
        });
        if let (Some(item), Some(app), Some(window)) = (item, crate::app(), crate::window()) {
            run_item(&app, &window, item);
        }
    });
    bridge.bind_open_html_browser(|| {
        if let Some(app) = crate::app() {
            let served = {
                let engine = app.engine.borrow();
                let Some(active) = engine.active_dashboard() else {
                    return;
                };
                let Some(html) = active.html.as_deref() else {
                    return;
                };
                html_bridge::serve(&active.summary.id, html, &engine.form_event_origin())
            };
            match served {
                Ok(url) => crate::platform::opener::open(&url, true),
                Err(why) => {
                    app.engine
                        .borrow_mut()
                        // i18n: Dashboards, a dashboard page could not be opened in the browser; the value is the reason
                        .set_dashboards_toast(&clarp_core::tr!("Could not open HTML dashboard: {}", why));
                    pump_now(&app);
                }
            }
        }
    });
    bridge.bind_menu_action(|id| {
        let (Some(app), Some(window)) = (crate::app(), crate::window()) else {
            return;
        };
        if id == DELETE {
            CONFIRM_DELETE.with(|c| c.set(true));
            show(&app, &window);
        } else if let Some(item) = id.parse::<usize>().ok().and_then(|i| MENU.with(|m| m.borrow().get(i).cloned())) {
            run_item(&app, &window, item);
        }
    });
    bridge.bind_cancel_delete(|| {
        CONFIRM_DELETE.with(|c| c.set(false));
        if let (Some(app), Some(window)) = (crate::app(), crate::window()) {
            show(&app, &window);
        }
    });
    bridge.bind_confirm_delete_active(|| {
        CONFIRM_DELETE.with(|c| c.set(false));
        if let Some(app) = crate::app() {
            let id = app.engine.borrow().selected_dashboard_id().to_owned();
            if !id.is_empty() {
                app.engine.borrow_mut().delete_dashboard(&id);
                pump_now(&app);
            }
        }
    });
    bridge.bind_clear_toast(|| {
        if let Some(app) = crate::app() {
            app.engine.borrow_mut().clear_dashboards_toast();
            pump_now(&app);
        }
    });
    bridge.bind_drill_back(|| {
        if let Some(app) = crate::app() {
            app.engine.borrow_mut().pop_dashboard_drill();
            pump_now(&app);
        }
    });
    bridge.bind_drill_jump(|level| {
        if let Some(app) = crate::app()
            && let Ok(idx) = usize::try_from(level)
        {
            app.engine.borrow_mut().jump_dashboard_drill(idx);
            pump_now(&app);
        }
    });
    bridge.bind_drill_retry(|| {
        if let Some(app) = crate::app() {
            app.engine.borrow_mut().retry_dashboard_drill();
            pump_now(&app);
        }
    });
}

pub fn clear_if_hidden(window: &AppWindow) {
    if window.get_surface() == "dashboards" {
        return;
    }
    AUTO_REFRESH.with(|t| t.borrow_mut().take());
    CONFIRM_DELETE.with(|c| c.set(false));
    STANDALONE_MODE.with(|s| s.set(false));
    let bridge = window.global::<DashboardsBridge>();
    bridge.set_standalone_mode(false);
    model_sync::clear_model_rc(&bridge.get_dashboards(), |m| bridge.set_dashboards(m));
    model_sync::clear_model_rc(&bridge.get_blocks(), |m| bridge.set_blocks(m));
}

pub fn show(app: &App, window: &AppWindow) {
    if window.get_surface() != "dashboards" {
        clear_if_hidden(window);
        return;
    }
    let (vm, owner) = {
        let engine = app.engine.borrow();
        (native_ui::project_dashboard(&engine, CONFIRM_DELETE.with(Cell::get)), native_ui::Owner::dashboards(&engine))
    };
    let bridge = window.global::<DashboardsBridge>();
    let list_rows: Vec<DashboardListItem> = vm
        .dashboards
        .into_iter()
        .map(|d| DashboardListItem {
            id: d.id.into(),
            title: d.title.into(),
            subtitle: d.subtitle.into(),
            kind: d.kind.into(),
            selected: d.selected,
        })
        .collect();
    model_sync::sync_model_rc(&bridge.get_dashboards(), list_rows, |m| {
        bridge.set_dashboards(m)
    });

    bridge.set_selected_id(vm.selected_id.into());
    bridge.set_standalone_mode(STANDALONE_MODE.with(Cell::get));
    bridge.set_loading(vm.loading);
    bridge.set_detail_loading(vm.detail_loading);
    bridge.set_action_running(vm.action_running);
    bridge.set_error(vm.error.into());
    bridge.set_toast(vm.toast.into());
    bridge.set_confirm_delete(vm.confirm_delete);
    bridge.set_active_title(vm.active_title.into());
    bridge.set_active_subtitle(vm.active_subtitle.into());
    bridge.set_active_kind(vm.active_kind.into());
    bridge.set_active_has_header(vm.active_has_header);
    bridge.set_active_badge(vm.active_badge.into());
    bridge.set_active_badge_tone(vm.active_badge_tone.into());
    bridge.set_active_refresh_label(vm.active_refresh_label.into());
    bridge.set_active_error(vm.active_error.into());
    bridge.set_html_has_content(vm.html_has_content);
    bridge.set_html_preview(vm.html_preview.into());
    bridge.set_html_length_label(vm.html_length_label.into());
    bridge.set_drill_depth(vm.drill_depth as i32);
    bridge.set_drill_loading(vm.drill_loading);
    bridge.set_drill_error(vm.drill_error.into());
    bridge.set_drill_can_retry(vm.drill_can_retry);
    let crumbs: Vec<slint::SharedString> = vm.breadcrumbs.into_iter().map(Into::into).collect();
    model_sync::sync_model_rc(&bridge.get_breadcrumbs(), crumbs, |m| {
        bridge.set_breadcrumbs(m)
    });

    ACTIONS.with(|a| *a.borrow_mut() = vm.actions);
    let mut menu: Vec<RowAction> = vm
        .menu
        .iter()
        .enumerate()
        .map(|(i, item)| RowAction {
            id: slint::format!("{i}"),
            label: item.label.as_str().into(),
            danger: item.is_destructive(),
            disabled: false,
        })
        .collect();
    menu.push(RowAction {
        id: DELETE.into(),
        // i18n: Dashboard library, the last entry of the open dashboard's "…" menu (verb phrase): asks, then deletes it
        label: clarp_core::tr!("Delete dashboard").into(),
        danger: true,
        disabled: false,
    });
    MENU.with(|m| *m.borrow_mut() = vm.menu);
    model_sync::sync_model_rc(&bridge.get_menu(), menu, |m| bridge.set_menu(m));
    if vm.blocks.is_empty() {
        model_sync::clear_model_rc(&bridge.get_blocks(), |m| bridge.set_blocks(m));
    } else {
        native_ui::sync_bands(&bridge.get_blocks(), vm.blocks, &owner, |m| bridge.set_blocks(m));
    }
    sync_auto_refresh(window, &vm.auto_refresh_id, vm.auto_refresh_sec);
}

pub fn refresh(app: &App, window: &AppWindow, changes: &[Change]) {
    if changes
        .iter()
        .any(|c| matches!(c, Change::Dashboards | Change::Connection))
    {
        crate::control::menu::sync(app, window);
        show(app, window);
    }
}

pub fn open(app: &App, window: &AppWindow) {
    CONFIRM_DELETE.with(|c| c.set(false));
    STANDALONE_MODE.with(|s| s.set(false));
    window.set_surface("dashboards".into());
    crate::updates_view::clear_if_hidden(window);
    crate::artifacts_library_view::clear_if_hidden(window);
    crate::intentions_view::clear_if_hidden(window);
    crate::org_view::clear_if_hidden(window);
    app.engine.borrow_mut().load_dashboards();
    show(app, window);
    crate::motion::sync(app, window);
    window.invoke_focus_dashboards();
}

/// Opens a specific Host dashboard directly inline in standalone mode (without
/// showing the Dashboards library picker sidebar).
pub fn open_standalone(app: &Rc<App>, window: &AppWindow, id: &str) {
    CONFIRM_DELETE.with(|c| c.set(false));
    STANDALONE_MODE.with(|s| s.set(true));
    window.set_surface("dashboards".into());
    crate::updates_view::clear_if_hidden(window);
    crate::artifacts_library_view::clear_if_hidden(window);
    crate::intentions_view::clear_if_hidden(window);
    crate::org_view::clear_if_hidden(window);
    {
        let mut engine = app.engine.borrow_mut();
        engine.select_dashboard(id);
        if engine.dashboards().is_empty() && !engine.dashboards_loading() {
            engine.load_dashboards();
        }
    }
    show(app, window);
    crate::motion::sync(app, window);
    window.invoke_focus_dashboards();
    pump_now(app);
}

/// Loopback HTML server for interactive HTML dashboards with the `window.clarpDashboard`
/// JS bridge (`refresh`, `action`, `openChat`, `sendToAgent`, `haptic`). Never exposes
/// the Host auth token to the browser.
mod html_bridge {
    use super::*;

    const MAX_BODY: usize = 512 * 1024;
    const MAX_SERVED_DASHBOARDS: usize = 16;

    struct Page {
        html: String,
        bridge: OnceLock<(usize, String)>,
    }

    impl Page {
        fn parts<'a>(&'a self, token: &str) -> [&'a [u8]; 3] {
            let (at, bridge) = self.bridge.get_or_init(|| presenter::dashboard_bridge(&self.html, token));
            let (prefix, rest) = self.html.as_bytes().split_at(*at);
            [prefix, bridge.as_bytes(), rest]
        }
    }

    #[cfg(test)]
    #[test]
    fn repeated_reads_keep_the_same_token_and_exact_page_bytes() {
        for html in ["", "🐚 <HEAD>📋</HEAD>", "<title>Fragment</title>", "<html><heAd>x</heAd>"] {
            let page = Page { html: html.into(), bridge: OnceLock::new() };
            let first = page.parts("bound-to-this-page");
            let expected = presenter::inject_bridge_script(html, "bound-to-this-page");
            assert_eq!(first.concat(), expected.as_bytes());
            let second = page.parts("bound-to-this-page");
            assert!(std::ptr::eq(first[1], second[1]));
            assert_eq!(first.concat(), second.concat());
        }
    }

    struct ServedDashboard {
        id: String,
        origin: String,
        page: Arc<Page>,
        last_used: u64,
    }

    fn store() -> &'static Mutex<HashMap<String, ServedDashboard>> {
        static STORE: OnceLock<Mutex<HashMap<String, ServedDashboard>>> = OnceLock::new();
        STORE.get_or_init(Mutex::default)
    }

    fn next_tick() -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static CLOCK: AtomicU64 = AtomicU64::new(1);
        CLOCK.fetch_add(1, Ordering::Relaxed)
    }

    fn port() -> Result<u16, String> {
        static PORT: OnceLock<Result<u16, String>> = OnceLock::new();
        PORT.get_or_init(|| {
            let listener = TcpListener::bind("127.0.0.1:0")
                .map_err(|e| format!("cannot bind loopback dashboard server: {e}"))?;
            let port = listener.local_addr().map_err(|e| e.to_string())?.port();
            std::thread::Builder::new()
                .name("dashboard-html-server".into())
                .spawn(move || {
                    for stream in listener.incoming().flatten() {
                        let _ = std::thread::Builder::new()
                            .name("dashboard-html-req".into())
                            .spawn(move || handle(stream, port));
                    }
                })
                .map_err(|e| format!("cannot spawn dashboard server: {e}"))?;
            Ok(port)
        })
        .clone()
    }

    pub fn serve(dashboard_id: &str, html: &str, origin: &str) -> Result<String, String> {
        let port = port()?;
        let mut map = store()
            .lock()
            .map_err(|_| "dashboard store poisoned".to_owned())?;
        if let Some((token, served)) = map.iter_mut()
            .find(|(_, d)| d.id == dashboard_id && d.origin == origin)
        {
            if served.page.html != html {
                served.page = Arc::new(Page { html: html.to_owned(), bridge: OnceLock::new() });
            }
            served.last_used = next_tick();
            return Ok(format!("http://127.0.0.1:{port}/dashboard/{token}"));
        }
        let token = uuid::Uuid::new_v4().simple().to_string();
        if map.len() >= MAX_SERVED_DASHBOARDS
            && let Some(victim) = map
                .iter()
                .min_by_key(|(_, d)| d.last_used)
                .map(|(k, _)| k.clone())
        {
            map.remove(&victim);
        }
        map.insert(
            token.clone(),
            ServedDashboard {
                id: dashboard_id.to_owned(),
                origin: origin.to_owned(),
                page: Arc::new(Page { html: html.to_owned(), bridge: OnceLock::new() }),
                last_used: next_tick(),
            },
        );
        Ok(format!("http://127.0.0.1:{port}/dashboard/{token}"))
    }

    fn respond(stream: TcpStream, status: &str, content_type: &str, body: &[u8]) {
        respond_with(stream, status, content_type, "", [b"", body, b""]);
    }

    fn respond_with(stream: TcpStream, status: &str, content_type: &str, extra: &str, body: [&[u8]; 3]) {
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\n{extra}Connection: close\r\n\r\n",
            body.iter().map(|s| s.len()).sum::<usize>()
        );
        let _ = crate::form_server::write_page(stream, &head, body);
    }

    fn handle(stream: TcpStream, port: u16) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut reader = BufReader::new(&stream);
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let mut parts = line.split_whitespace();
        let method = parts.next().unwrap_or("");
        let path = parts.next().unwrap_or("");
        let mut headers = HashMap::new();
        loop {
            let mut h = String::new();
            if reader.read_line(&mut h).unwrap_or(0) == 0 || h.trim().is_empty() {
                break;
            }
            if let Some((k, v)) = h.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
            }
        }
        // Reject missing or mismatched Host headers (DNS rebinding protection).
        if !presenter::is_allowed_loopback_host(headers.get("host").map(String::as_str), port) {
            respond(stream, "403 Forbidden", "text/plain", b"Forbidden host");
            return;
        }
        let len: usize = headers
            .get("content-length")
            .and_then(|l| l.parse().ok())
            .unwrap_or(0)
            .min(MAX_BODY);
        let mut body = vec![0u8; len];
        if len > 0 && reader.read_exact(&mut body).is_err() {
            return;
        }
        drop(reader);

        let Some(rest) = path.strip_prefix("/dashboard/") else {
            respond(stream, "404 Not Found", "text/plain", b"Not found");
            return;
        };
        let (token, sub) = rest.split_once('/').unwrap_or((rest, ""));
        let entry = store()
            .lock()
            .ok()
            .and_then(|m| m.get(token).map(|d| (d.id.clone(), d.origin.clone(), Arc::clone(&d.page))));
        let Some((dash_id, owner_origin, page)) = entry else {
            respond(stream, "404 Not Found", "text/plain", b"Unknown dashboard");
            return;
        };

        if method == "GET" && sub.is_empty() {
            let csp = format!("Content-Security-Policy: {}\r\n", presenter::DASHBOARD_CSP);
            respond_with(stream, "200 OK", "text/html; charset=utf-8", &csp, page.parts(token));
            return;
        }
        if method != "POST" {
            respond(stream, "405 Method Not Allowed", "text/plain", b"Method not allowed");
            return;
        }
        // Require exact loopback Origin, JSON Content-Type, and per-page bridge token on POST.
        if !presenter::is_allowed_loopback_origin(headers.get("origin").map(String::as_str), port)
            || !presenter::is_valid_bridge_token(headers.get("x-pod-dashboard-token").map(String::as_str), token)
        {
            respond(stream, "403 Forbidden", "text/plain", b"Forbidden origin or token");
            return;
        }
        if !presenter::is_json_content_type(headers.get("content-type").map(String::as_str)) {
            respond(stream, "415 Unsupported Media Type", "text/plain", b"Content-Type must be application/json");
            return;
        }
        let parsed: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
        match sub {
            "refresh" => {
                let id = dash_id.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(app) = crate::app()
                        && app.engine.borrow().selected_dashboard_id() == id
                        && app.engine.borrow().form_event_origin() == owner_origin
                    {
                        app.engine.borrow_mut().select_dashboard(&id);
                        pump_now(&app);
                    }
                });
                respond(stream, "200 OK", "application/json", br#"{"ok":true}"#);
            }
            "open-chat" => {
                let session = parsed["session"].as_str().unwrap_or("").to_owned();
                let id = dash_id.clone();
                if !session.is_empty() {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let (Some(app), Some(window)) = (crate::app(), crate::window())
                            && app.engine.borrow().selected_dashboard_id() == id
                            && app.engine.borrow().form_event_origin() == owner_origin
                        {
                            crate::updates_view::open_chat(&app, &window, &session);
                        }
                    });
                }
                respond(stream, "200 OK", "application/json", br#"{"ok":true}"#);
            }
            "send-agent" => {
                let session = parsed["session"].as_str().unwrap_or("").to_owned();
                let text = parsed["text"].as_str().unwrap_or("").to_owned();
                let id = dash_id.clone();
                if !session.is_empty() && !text.is_empty() {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let (Some(app), Some(window)) = (crate::app(), crate::window())
                            && app.engine.borrow().selected_dashboard_id() == id
                            && app.engine.borrow().form_event_origin() == owner_origin
                        {
                            let name = app.engine.borrow().chat_name(&session);
                            let preview: String = text.chars().take(120).collect();
                            // i18n: Dashboards, title of the question before a dashboard page sends a message; the value is the agent
                            let title = clarp_core::tr!("Send dashboard message to {}?", name);
                            // i18n: Dashboards, the question itself; {0} is the agent, {1} the start of the message
                            let msg = clarp_core::tr!("The open dashboard wants to send this message to {0}: “{1}”", name, preview);
                            // i18n: Dashboards, button that sends the message
                            let verb = clarp_core::tr!("Send");
                            crate::look::confirm_callback(&app, &window, title, msg, verb, true, move |app, _window| {
                                if app.engine.borrow().form_event_origin() != owner_origin { return; }
                                app.engine.borrow_mut().send_to(&Session::new(&session), &text, true);
                                pump_now(app);
                            });
                        }
                    });
                }
                respond(stream, "202 Accepted", "application/json", br#"{"ok":true,"pending_confirmation":true}"#);
            }
            "action" => {
                let action = parsed["action"].as_str().unwrap_or("").to_owned();
                let payload = parsed.get("payload").cloned().unwrap_or_else(|| json!({}));
                let id = dash_id.clone();
                let act_copy = action.clone();
                if !act_copy.is_empty() {
                    let _ = slint::invoke_from_event_loop(move || {
                        if let (Some(app), Some(window)) = (crate::app(), crate::window())
                            && app.engine.borrow().selected_dashboard_id() == id
                            && app.engine.borrow().form_event_origin() == owner_origin
                        {
                            // i18n: Dashboards, title of the question before a dashboard page runs an action; the value is the action's name
                            let title = clarp_core::tr!("Run dashboard action “{}”?", act_copy);
                            // i18n: Dashboards, the question itself
                            let msg = clarp_core::tr!("This dashboard wants to run an action on the computer it comes from.");
                            // i18n: Dashboards, button that runs the action
                            let verb = clarp_core::tr!("dashboard action" => "Run");
                            crate::look::confirm_callback(&app, &window, title, msg, verb, true, move |app, _window| {
                                if app.engine.borrow().form_event_origin() != owner_origin { return; }
                                app.engine.borrow_mut().run_dashboard_action(&id, &act_copy, payload);
                                pump_now(app);
                            });
                        }
                    });
                }
                let resp = json!({
                    "ok": true,
                    "action": action,
                    "pending_confirmation": true,
                });
                respond(
                    stream,
                    "202 Accepted",
                    "application/json",
                    resp.to_string().as_bytes(),
                );
            }
            _ => respond(stream, "404 Not Found", "text/plain", b"Unknown action"),
        }
    }
}
