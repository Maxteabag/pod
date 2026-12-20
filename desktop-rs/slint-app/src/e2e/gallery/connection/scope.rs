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
            (screen.2 < 719. || long.is_some())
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
        // At 720px the English caption and at least part of the
        // machine name fit together even in the large terminal face.
        // Look past the separator, checking several rows so an ellipsis
        // alone cannot substitute for the name.
        if (screen.2 - 720.).abs() <= 0.5 && translated(full) == full {
            let name = format!("· {}", w.get_settings_host_label());
            let unit = w.global::<crate::Look>().get_unit();
            let px = |v: f32| (v * scale).round() as u32;
            let first = px(caption.0 + caption.2 + 6. + 14. * unit);
            let last = px(frame.0 + frame.2 - 6.);
            let accent = rgb(palette.get_accent());
            let ink = image
                .get_pixel_checked(px(caption.0 + caption.2 + 2.), px(y))
                .is_some_and(|paper| {
                    (px(frame.1 + 2.)..px(frame.1 + frame.3 - 2.))
                        .filter(|&row| {
                            (first..last).any(|col| {
                                image
                                    .get_pixel_checked(col, row)
                                    .is_some_and(|p| status_ink(p.0, paper.0, accent))
                            })
                        })
                        .nth(4)
                        .is_some()
                });
            check(
                !w.get_settings_host_label().is_empty()
                    && options::text_size(&item, &name).is_some()
                    && ink,
                &format!(
                    "the optional machine name {name:?} paints after the full Host caption at {first}..{last}"
                ),
            );
        }
    }
}

fn detail(w: &AppWindow, words: &str) {
    let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let list = descendant(&tree, "settings-list").expect("Settings list");
    let url = w.global::<ConnectionBridge>().get_base_url();
    let inline = format!("{words}  ·  {url}");
    let split = format!("{words}\n{url}");
    // An inline separator may not wrap to an otherwise empty line.
    let single = errorbar::label_bounds(&list, &inline)
        .filter(|b| options::text_size(&list, &inline).is_some_and(|size| size.0 <= b.2 + 1.));
    let shown = single.or_else(|| errorbar::label_bounds(&list, &split));
    let title = area("setting-label:connection");
    // Inspect the leading letters of the state. The URL on the next
    // line and the chevron on the right cannot supply these pixels.
    let ink = shown.is_some_and(|(x, y, width, height)| {
        let frame = headless::frame_rgb();
        let scale = w.window().scale_factor();
        let px = |at: f32| (at * scale).round() as u32;
        let bottom = if single.is_some() {
            y + height
        } else {
            y + (height / 2.).min(30.)
        };
        let Some(paper) = frame.get_pixel_checked(px(x - 2.), px(y)) else {
            return false;
        };
        let text = rgb(w.global::<Palette>().get_chrome_text());
        (px(y)..px(bottom))
            .filter(|&line| {
                (px(x)..px(x + width.min(30.))).any(|col| {
                    frame
                        .get_pixel_checked(col, line)
                        .is_some_and(|p| status_ink(p.0, paper.0, text))
                })
            })
            .nth(2)
            .is_some()
    });
    check(
        !url.is_empty()
            && ink
            && title.is_some_and(|r| within(&r, &row_overlap_checks::rect(&list))),
        &format!(
            "visible Host action starts with {words} and includes its address at {shown:?}, inline {}, ink {ink}",
            single.is_some()
        ),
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
            let note = translated(if scope == "host" {
                "Synced on the connected Host across all devices"
            } else {
                "Saved locally on this computer"
            });
            let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
            let text = descendant(&tree, "settings-scope-note")
                .and_then(|item| errorbar::label_bounds(&item, &note));
            check(in_window(w, text), &format!("scope note {note:?} fits at {text:?}"));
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
            w.window().set_size(slint::LogicalSize::new(720., 800.));
            true
        }),
    ));
    stages.push(capture(out, "scope-name", "host", "live", false));
    stages.push((
        "shrink the Settings page",
        Box::new(|_, w, _| {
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
        "select local while reconnecting",
        Box::new(|_, _, _| click(LOCAL)),
    ));
    stages.push(capture(
        out,
        "scope-local-warning",
        "client",
        "reconnecting",
        true,
    ));
    stages.push((
        "select Host while reconnecting",
        Box::new(|_, _, _| click(HOST)),
    ));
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
