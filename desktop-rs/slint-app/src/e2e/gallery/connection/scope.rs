//! Keep the Settings tabs and Host action usable as the real test Host
//! disappears and returns. Only the independent update badge is simulated.
use super::*;
use chrome_layout_checks::descendant;
use native_ui_checks::click;
use slint::platform::Key;

const LOCAL: &str = "settings-this-computer";
const HOST: &str = "settings-connected-host";

fn translated(words: &str) -> String {
    clarp_core::i18n::translate("", words, "", None, &[])
}

fn tabs(w: &AppWindow, state: &str, words: &str, badge: bool) {
    let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let size = w.window().size().to_logical(w.window().scale_factor());
    let screen = (0., 0., size.width, size.height);
    let mut previous = 0.;
    for (id, full, short) in [
        (LOCAL, "This Computer", "Local"),
        (HOST, "Connected Host", "Host"),
    ] {
        let Some(tab) = element(id) else {
            return check(false, &format!("missing {id}"));
        };
        let frame = rect(&tab);
        check(
            tab.accessible_label().as_deref() == Some(translated(full).as_str())
                && frame.0 >= previous + 3.5
                && frame.2 >= 24.
                && frame.3 >= 24.
                && within(&frame, &screen),
            &format!("{full} retains its full name and separate target {frame:?}"),
        );
        previous = frame.0 + frame.2;
        let item = descendant(&root, id).expect("mounted scope tab");
        let long = errorbar::label_bounds(&item, &translated(full));
        let short = errorbar::label_bounds(&item, &translated(short));
        let Some(caption) = long.or(short) else {
            return check(
                false,
                &format!("{id} needs a complete visible caption in {frame:?}"),
            );
        };
        check(
            (screen.2 < 1000. || long.is_some())
                && caption.0 - frame.0 >= 3.5
                && frame.0 + frame.2 - caption.0 - caption.2 >= 3.5,
            &format!("scope caption {caption:?} clears both edges of {frame:?}"),
        );
        if id != HOST {
            continue;
        }
        let notice = tab.accessible_value().unwrap_or_default();
        check(
            tab.accessible_description().as_deref() == Some(words)
                && if badge {
                    notice == translated("Host update available").as_str()
                } else {
                    notice.is_empty()
                },
            &format!("Host reports {words} independently of update {notice:?}"),
        );
        if badge {
            check(
                errorbar::label_bounds(&item, "1").is_some(),
                "the update count fits beside the Host caption",
            );
        }

        // A list or label can announce a state even if the dot is gone.
        let palette = w.global::<Palette>();
        let expected = rgb(if state == "live" {
            palette.get_success()
        } else {
            palette.get_warning()
        });
        let scale = w.window().scale_factor();
        let (x, y) = (caption.0 - 9., frame.1 + frame.3 / 2.);
        let image = headless::frame_rgb();
        let pixel = image
            .get_pixel_checked((x * scale) as u32, (y * scale) as u32)
            .map(|p| p.0);
        check(
            within(&(x - 3., y - 3., 6., 6.), &frame)
                && pixel
                    .is_some_and(|p| p.into_iter().zip(expected).all(|(v, w)| v.abs_diff(w) <= 3)),
            &format!(
                "Host {state} dot inside the tab at {x},{y} is {pixel:?}, expected {expected:?}"
            ),
        );
    }
}

fn detail(w: &AppWindow, words: &str) {
    let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let list = descendant(&tree, "settings-list").expect("Settings list");
    let url = w.global::<ConnectionBridge>().get_base_url();
    let inline = format!("{words}  ·  {url}");
    let split = format!("{words}\n{url}");
    // An inline separator may not wrap to an otherwise empty line.
    let shown = errorbar::label_bounds(&list, &inline)
        .filter(|b| options::text_size(&list, &inline).is_some_and(|size| size.0 <= b.2 + 1.))
        .or_else(|| errorbar::label_bounds(&list, &split));
    let title = area("setting-label:connection");
    check(
        !url.is_empty()
            && shown.is_some()
            && title.is_some_and(|r| within(&r, &row_overlap_checks::rect(&list))),
        &format!("visible Host action starts with {words} and includes its address at {shown:?}"),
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
            tabs(w, state, &words, badge);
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
        "open Host from its tab",
        Box::new(|_, w, _| {
            check(click(HOST), "Host tab accepts a pointer");
            w.window().set_size(slint::LogicalSize::new(290., 800.));
            true
        }),
    ));
    stages.push(capture(out, "scope-live", "host", "live", false));
    stages.push((
        "select local at minimum width",
        Box::new(|_, _, _| click(LOCAL)),
    ));
    stages.push(capture(out, "scope-update", "client", "live", true));
    stages.push((
        "select Host at minimum width",
        Box::new(|_, w, _| {
            let selected = click(HOST);
            w.set_nav_rail_visible(true);
            selected
        }),
    ));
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
    stages.push((
        "retry against the unavailable Host",
        Box::new(|app, w, _| {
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
