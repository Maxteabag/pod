//! Keep the Settings scope menu and Host action usable as the real test Host
//! disappears and returns. Only the independent update badge is simulated.
use super::*;
use chrome_layout_checks::descendant;
use native_ui_checks::click;
use slint::platform::Key;

const MENU: &str = "settings-scope";

fn translated(words: &str) -> String {
    clarp_core::i18n::translate("", words, "", None, &[])
}

/// The menu names its scope, and a dot on its corner appears only while the
/// Host is away or has an update.
fn menu(w: &AppWindow, scope: &str, state: &str, words: &str, badge: bool) {
    let scale = w.window().scale_factor();
    let size = w.window().size().to_logical(scale);
    let Some(item) = element(MENU) else {
        return check(false, "missing the scope menu");
    };
    let frame = rect(&item);
    let name = translated(if scope == "host" {
        "Connected computer"
    } else {
        "This computer"
    });
    let notice = translated("Pod update available");
    let expected = if badge {
        format!("{words}\n{notice}")
    } else {
        words.to_owned()
    };
    check(
        item.accessible_value().as_deref() == Some(name.as_str())
            && item.accessible_description().as_deref() == Some(expected.as_str())
            && within(&frame, &(0., 0., size.width, size.height)),
        &format!("the scope menu {frame:?} reads {name:?} and announces {expected:?}"),
    );
    let palette = w.global::<Palette>();
    let away = rgb(palette.get_warning());
    let update = rgb(palette.get_accent());
    let (x, y) = (frame.0 + frame.2 - 4., frame.1 + 4.);
    let pixel = headless::frame_rgb()
        .get_pixel_checked((x * scale) as u32, (y * scale) as u32)
        .map(|p| p.0);
    let near = |color: [u8; 3]| {
        pixel.is_some_and(|p| p.into_iter().zip(color).all(|(v, w)| v.abs_diff(w) <= 3))
    };
    let correct = match (state, badge) {
        ("live", false) => !near(away) && !near(update),
        ("live", true) => near(update),
        _ => near(away),
    };
    check(
        correct,
        &format!("Host {state}, update {badge}: dot at {x},{y} is {pixel:?}"),
    );
}

/// The Host row states the connection, without the address.
fn detail(w: &AppWindow, words: &str) {
    let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let list = descendant(&tree, "settings-list").expect("Settings list");
    let shown = errorbar::label_bounds(&list, words);
    let title = area("setting-label:connection");
    check(
        shown.is_some()
            && title.is_some_and(|r| within(&r, &row_overlap_checks::rect(&list))),
        &format!("the visible Host row reads {words} at {shown:?}"),
    );
}

fn capture(
    out: &str,
    name: &'static str,
    scope: &'static str,
    state: &'static str,
    badge: bool,
) -> Stage {
    let out = out.to_owned();
    let mut ready = None;
    (
        name,
        Box::new(move |app, w, t| {
            if w.get_surface() != "settings"
                || w.get_settings_scope() != scope
                || w.get_connection() != state
                || app.engine.borrow().connection_state() != state
            {
                ready = None;
                return false;
            }
            if w.get_host_update_available() != badge {
                w.set_host_update_available(badge);
                ready = None;
                return false;
            }
            let (since, frame) = *ready.get_or_insert((t, headless::frames_drawn()));
            if t - since < Duration::from_millis(400) || headless::frames_drawn() <= frame {
                return false;
            }
            let words = translated(match state {
                "live" => "Connected",
                "reconnecting" => "Reconnecting…",
                "offline" => "Offline",
                _ => unreachable!(),
            });
            menu(w, scope, state, &words, badge);
            if scope == "host" {
                detail(w, &words);
            }
            shot(&out, name);
            true
        }),
    )
}

pub(in crate::e2e::gallery) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push((
        "open Settings",
        Box::new(|app, w, _| {
            app.engine
                .borrow_mut()
                .set_outage_grace(Duration::from_millis(250));
            w.set_nav_rail_visible(false);
            w.set_sidebar_visible(false);
            headless::press_with(&[Key::Control], ",");
            true
        }),
    ));
    stages.push(capture(out, "scope-wide", "client", "live", false));
    stages.push((
        "narrow the Settings page",
        Box::new(|_, w, _| {
            w.window().set_size(slint::LogicalSize::new(720., 800.));
            true
        }),
    ));
    stages.extend(pick_scope(true));
    stages.push(capture(out, "scope-name", "host", "live", false));
    stages.push((
        "shrink the Settings page",
        Box::new(|_, w, _| {
            w.window().set_size(slint::LogicalSize::new(290., 800.));
            true
        }),
    ));
    stages.push(capture(out, "scope-live", "host", "live", false));
    stages.extend(pick_scope(false));
    stages.push(capture(out, "scope-update", "client", "live", true));
    stages.push((
        "show the activity bar at minimum width",
        Box::new(|_, w, _| {
            w.set_nav_rail_visible(true);
            true
        }),
    ));
    stages.extend(pick_scope(true));
    stages.push(capture(out, "scope-badge", "host", "live", true));
    stages.push((
        "disconnect the fixture",
        Box::new(|_, w, _| {
            w.set_nav_rail_visible(false);
            check(
                control("/__control/outage", &serde_json::json!({"seconds":60})).is_ok(),
                "drop the stream and refuse reads",
            );
            true
        }),
    ));
    stages.push(capture(
        out,
        "scope-reconnecting",
        "host",
        "reconnecting",
        false,
    ));
    stages.extend(pick_scope(false));
    stages.push(capture(
        out,
        "scope-local-warning",
        "client",
        "reconnecting",
        true,
    ));
    stages.extend(pick_scope(true));
    stages.push(capture(out, "scope-both", "host", "reconnecting", true));
    stages.push((
        "open the connection action during the outage",
        Box::new(|_, _, _| click("setting-label:connection")),
    ));
    stages.push((
        "connection opens during the outage",
        Box::new(|_, w, t| {
            if t < Duration::from_millis(350) || w.get_overlay() != "connection" {
                return false;
            }
            let value = element("connection-status").and_then(|item| item.accessible_label());
            check(
                value.as_deref() == Some(translated("Reconnecting…").as_str()),
                &format!("Connection dialog reflects the outage {value:?}"),
            );
            click("connection-cancel")
        }),
    ));
    stages.push((
        "retry against the unavailable Host",
        Box::new(|app, w, _| {
            if !w.get_overlay().is_empty() {
                return false;
            }
            w.window().set_size(slint::LogicalSize::new(480., 800.));
            app.engine.borrow_mut().reconnect();
            crate::pump();
            true
        }),
    ));
    stages.push(capture(out, "scope-offline", "host", "offline", false));
    stages.push((
        "restore the fixture",
        Box::new(|app, _, _| {
            check(
                control("/__control/outage", &serde_json::json!({"seconds":0})).is_ok(),
                "restore the Host",
            );
            app.engine.borrow_mut().reconnect();
            crate::pump();
            true
        }),
    ));
    stages.push(capture(out, "scope-restored", "host", "live", false));
}
