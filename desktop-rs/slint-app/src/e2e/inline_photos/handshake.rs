//! Both owners call the chat rachel. Hold each first event stream until
//! both transcripts have loaded, then reverse the upload offers twice.
use super::{
    App, AppWindow, ArtifactBridge, Duration, ReportBridge, Stage, check, control, enlarged,
    requests, run_stages, shot, width,
};
use crate::e2e::{
    all_hosts_checks::{peer_control, peer_requests, peer_url},
    chrome_layout_checks::descendant,
    gallery, native_ui_checks,
    row_overlap_checks::{id_of, rect, visit},
    within,
};
use i_slint_core::{item_tree::ItemRc, items::TouchArea, window::WindowInner};
use serde_json::json;
use slint::{ComponentHandle, Model};

const LOCAL: &str = "rachel";
const PEER: &str = "@fake-host-2/rachel";
const ID: &str = "same-image";
const PATH: &str = "/upload-image/rachel/u-0123456789abcdef01234567-desktop.png";

fn gets(path: &str) -> [usize; 2] {
    [
        requests("GET", path).len(),
        peer_requests("GET", path).len(),
    ]
}

fn record(scene: &str) {
    println!(
        "upload {scene} primary/peer events {:?} server-info {:?} image {:?}",
        gets("/events"),
        gets("/server-info"),
        gets(PATH)
    );
}

fn both(path: &str, body: serde_json::Value) {
    check(
        control(path, &body).is_ok() && peer_control(path, &body).is_ok(),
        &format!("both fixtures accepted {path}"),
    );
}

fn switch_offers(primary: bool) {
    check(
        control("/__control/upload-preview", &json!({"on":primary})).is_ok()
            && peer_control("/__control/upload-preview", &json!({"on":!primary})).is_ok(),
        "opposite image offers on the two Hosts",
    );
    both(
        "/__control/chat-read-feature",
        json!({"enabled":true,"hold":true}),
    );
}

fn release() {
    both("/__control/chat-read-feature", json!({"enabled":true}));
}

fn row(app: &App, session: &str) -> Option<(String, crate::MessageRow)> {
    let panes = app.pane_state.borrow();
    let pane = panes
        .iter()
        .find(|p| p.is_shown() && p.session == session)?;
    let message = pane.messages.iter().find(|r| r.id == ID)?;
    Some((pane.id.clone(), message))
}

fn label(app: &App, window: &AppWindow, session: &str) -> bool {
    let Some((pane, msg)) = row(app, session) else {
        return false;
    };
    let root = ItemRc::new_root(WindowInner::from_pub(window.window()).component());
    let Some(chat) = descendant(&root, &format!("chat:{pane}")) else {
        return false;
    };
    let Some(bubble) = descendant(&chat, &format!("row:{ID}")) else {
        return false;
    };
    let Some(file) = descendant(&bubble, "upload-name:desktop.png") else {
        return false;
    };
    let r = rect(&bubble);
    let f = rect(&file);
    let caption = if session == LOCAL {
        "Primary drawing"
    } else {
        "Peer drawing"
    };
    msg.blocks.row_count() == 2
        && msg.blocks.row_data(0).is_some_and(|b| b.text == caption)
        && msg.blocks.row_data(1).is_some_and(|b| {
            b.kind == "attachment"
                && b.text == "desktop.png"
                && b.key.is_empty()
                && b.images.row_count() == 0
                && b.image_paths.row_count() == 0
        })
        && gallery::errorbar::label_bounds(&bubble, "desktop.png").is_some()
        && file.is_visible()
        && f.2 >= 56.
        && f.3 >= 10.
        && r.3 < 120.
        && within(&f, &r)
        && within(&r, &rect(&chat))
}

fn open(app: &App, session: &str) -> bool {
    let Some((pane, msg)) = row(app, session) else {
        return false;
    };
    let Some(photo) = msg.blocks.row_data(1) else {
        return false;
    };
    photo.kind == "images"
        && photo.image_paths.row_data(0).is_some_and(|p| p == PATH)
        && native_ui_checks::click(&format!("photo:{pane}:{}:0", photo.key))
}

fn pending(app: &App) -> bool {
    let engine = app.engine.borrow();
    engine.upload_image_offer(LOCAL).is_none() && engine.upload_image_offer(PEER).is_none()
}

// The full viewer uses a dark backdrop in every theme. Test each label
// independently, since a readable key can sit between two invisible words.
fn footer(window: &AppWindow) -> Option<(f32, f32)> {
    let root = ItemRc::new_root(WindowInner::from_pub(window.window()).component());
    let Some(bar) = descendant(&root, "image-view-footer") else {
        check(false, "missing image viewer footer");
        return None;
    };
    let frame = crate::headless::frame_rgb();
    let px = |n: f32| (n * window.window().scale_factor()).round() as u32;
    let mut close = None;
    for text in ["desktop.png", "Esc", "Close"] {
        let Some((x, y, w, h)) = gallery::errorbar::label_bounds(&bar, text) else {
            check(
                false,
                &format!("missing or clipped image viewer text {text}"),
            );
            continue;
        };
        let points = (px(y)..px(y + h).min(frame.height()))
            .flat_map(|j| (px(x)..px(x + w).min(frame.width())).map(move |i| (i, j)));
        let ratio =
            beauty_compiler::geometry::ink_ratio(points.map(|(i, j)| frame.get_pixel(i, j).0));
        check(
            ratio >= 4.5,
            &format!("image viewer {text} ink {ratio:.2}:1"),
        );
        if text == "Close" {
            close = Some((x + w / 2., y + h / 2.));
        }
    }
    close
}

fn action(key: &'static str) -> Option<i_slint_backend_testing::ElementHandle> {
    native_ui_checks::element("image-view-footer")?
        .query_descendants()
        .match_predicate(move |e| {
            e.accessible_id().is_some_and(|id| id == "key-hint")
                && e.accessible_label().is_some_and(|s| s.starts_with(key))
        })
        .find_first()
}

// Closing the backdrop has the same visible effect as clicking Close. Check
// the grab inside the labelled hint before the release removes the footer.
fn click_hint(window: &AppWindow, key: &'static str) {
    let tree = ItemRc::new_root(WindowInner::from_pub(window.window()).component());
    let Some(bar) = descendant(&tree, "image-view-footer") else {
        return check(false, "missing image viewer footer");
    };
    let Some(label) = action(key).and_then(|button| button.accessible_label()) else {
        return check(false, &format!("missing image viewer action {key}"));
    };
    let words = label.strip_prefix(key).unwrap();
    let Some(text) = gallery::errorbar::label_item(&bar, words) else {
        return check(false, &format!("missing or clipped {label}"));
    };
    let (x, y, w, h) = rect(&text);
    let Some(button) = crate::e2e::chrome_layout_checks::ancestors(text)
        .find(|node| id_of(node).as_deref() == Some("key-hint"))
    else {
        return check(false, &format!("missing {label} button"));
    };
    crate::headless::click_with_press_check(x + w / 2., y + h / 2., || {
        let mut pressed = false;
        visit(&button, &mut |item| {
            if let Some(area) = item.downcast::<TouchArea>()
                && item.is_visible()
                && area.as_pin_ref().enabled()
                && area.as_pin_ref().pressed()
            {
                pressed = true;
            }
            pressed
        });
        check(
            pressed && window.get_overlay() == "image",
            &format!("{label} owns the pointer press before release"),
        );
    });
}

fn gallery_footer(window: &AppWindow, expected: &str) {
    let tree = ItemRc::new_root(WindowInner::from_pub(window.window()).component());
    let Some(bar) = descendant(&tree, "image-view-footer") else {
        return check(false, "missing gallery footer");
    };
    let full = native_ui_checks::element("image-view-footer").and_then(|e| e.accessible_label());
    check(
        full.as_deref() == Some(expected),
        "the accessible caption keeps the exact title and image count",
    );
    for key in ["Left/Right ", "Esc "] {
        let Some(button) = action(key) else {
            return check(false, "missing gallery action");
        };
        let label = button.accessible_label().unwrap();
        let words = label.strip_prefix(key).unwrap();
        let target = crate::e2e::rect(&button);
        check(
            !words.is_empty()
                && [key.trim_end(), words].iter().all(|text| {
                    gallery::errorbar::label_bounds(&bar, text)
                        .is_some_and(|area| within(&area, &target))
                })
                && within(&target, &rect(&bar)),
            &format!("a long caption leaves room for {label} in {target:?}"),
        );
    }
}

pub(super) fn gallery_controls(out: String, expected: String) -> Stage {
    let mut original: Option<slint::PhysicalSize> = None;
    (
        "warm first tile",
        Box::new(move |_, window, elapsed| {
            if enlarged(window) != 1440 || elapsed < Duration::from_millis(200) {
                return false;
            }
            let size = window.window().size();
            if let Some(previous) = original {
                let width = size.to_logical(window.window().scale_factor()).width;
                check(
                    (width - 380.).abs() <= 0.51,
                    &format!("compact gallery has width {width}"),
                );
                gallery_footer(window, &expected);
                shot(&out, "inline-compact");
                click_hint(window, "Left/Right ");
                window.window().set_size(previous);
                return true;
            }
            gallery_footer(window, &expected);
            shot(&out, "inline-controls");
            original = Some(size);
            window
                .window()
                .set_size(slint::LogicalSize::new(380., 480.));
            false
        }),
    )
}

pub(in crate::e2e) fn run(out: String) {
    let before = out.clone();
    let first = out.clone();
    let peer = out.clone();
    let swapped = out.clone();
    let stale = std::rc::Rc::new(std::cell::RefCell::new(None));
    let remember = stale.clone();
    let mut waiting = None;
    let mut repainted = None;
    let stages: Vec<Stage> = vec![
        (
            "initial HTTP roster",
            Box::new(|app, _, _| {
                if row(app, LOCAL).is_none() || gets("/events")[0] == 0 {
                    return false;
                }
                let mut engine = app.engine.borrow_mut();
                let base = engine.base_url().to_owned();
                engine.settings_mut().set(
                    clarp_core::hosts::KEY,
                    json!([{"url":base,"name":"Fake Host"},{"url":peer_url(),"name":"Peer Host"}]),
                );
                engine.set_all_hosts(true);
                if let Ok(theme) = std::env::var("CLARP_CHECK_THEME") {
                    engine.set_reading_theme(&theme);
                }
                drop(engine);
                crate::pump();
                true
            }),
        ),
        (
            "split identical local names",
            Box::new(|app, _, _| {
                if app.engine.borrow().roster().find(PEER).is_none() || gets("/events")[1] == 0 {
                    return false;
                }
                app.engine
                    .borrow_mut()
                    .with_panes(|p| p.split_active("vertical", PEER));
                crate::pump();
                true
            }),
        ),
        (
            "cached labels before first streams",
            Box::new(move |app, window, elapsed| {
                if row(app, PEER).is_none() || elapsed < Duration::from_millis(400) {
                    return false;
                }
                if let Ok(theme) = std::env::var("CLARP_CHECK_THEME") {
                    gallery::verify_theme("split uploads", &theme);
                }
                check(
                    gets("/server-info") == [1, 1] && gets("/events") == [1, 1] && pending(app),
                    "neither initial HTTP offer grants a preview",
                );
                check(
                    label(app, window, LOCAL) && label(app, window, PEER) && gets(PATH) == [0, 0],
                    "both retained uploads show filenames without a GET",
                );
                record("initial");
                shot(&before, "01-provisional");
                switch_offers(false);
                both("/__control/hold-events", json!({"hold":false}));
                true
            }),
        ),
        (
            "confirm both cursor offers",
            Box::new(|app, _, _| {
                if gets("/server-info").iter().any(|n| *n < 2) {
                    return false;
                }
                check(
                    pending(app) && gets(PATH) == [0, 0],
                    "a live connection alone cannot dispatch an upload GET",
                );
                release();
                true
            }),
        ),
        (
            "only the peer supports uploads",
            Box::new(move |app, window, elapsed| {
                if app.engine.borrow().upload_image_offer(LOCAL) != Some(false)
                    || width(app, PEER, ID, 0) != 640
                    || elapsed < Duration::from_millis(500)
                {
                    return false;
                }
                check(
                    label(app, window, LOCAL)
                        && gets(PATH) == [0, 1]
                        && gets("/server-info") == [2, 2],
                    "the peer supplies its own image and the primary stays compact",
                );
                record("peer");
                shot(&first, "02-peer");
                open(app, PEER)
            }),
        ),
        (
            "reverse offers with peer viewer open",
            Box::new(move |app, window, _| {
                if enlarged(window) != 640 || app.active_session() != PEER {
                    return false;
                }
                let Some((pane, message)) = row(app, PEER) else {
                    return false;
                };
                let Some(photo) = message.blocks.row_data(1) else {
                    return false;
                };
                remember.replace(Some((pane, photo.key, photo.image_ticket)));
                let _ = footer(window);
                shot(&peer, "03-peer-viewer");
                switch_offers(true);
                both("/__control/outage", json!({"seconds":0}));
                true
            }),
        ),
        (
            "confirm both reconnected Hosts",
            Box::new(move |app, window, _| {
                let engine = app.engine.borrow();
                let Some((a, b)) = waiting else {
                    let Some(a) = engine.notification_check(LOCAL, "fake-host-1") else {
                        return false;
                    };
                    let Some(b) = engine.notification_check(PEER, "fake-host-2") else {
                        return false;
                    };
                    waiting = Some((a, b));
                    check(
                        gets(PATH) == [0, 1],
                        "no media requests during renegotiation",
                    );
                    release();
                    return false;
                };
                if !engine.notification_check_finished(LOCAL, a)
                    || !engine.notification_check_finished(PEER, b)
                {
                    return false;
                }
                drop(engine);
                let frame = crate::headless::frames_drawn();
                if frame == *repainted.get_or_insert(frame)
                    || width(app, LOCAL, ID, 0) != 480
                    || !label(app, window, PEER)
                {
                    return false;
                }
                check(
                    window.get_overlay() != "image"
                        && window
                            .global::<ReportBridge>()
                            .get_image_view_images()
                            .row_count()
                            == 0,
                    "the former peer viewer and its pixels are retired",
                );
                check(
                    gets(PATH) == [1, 1] && gets("/events").iter().all(|n| *n >= 2),
                    "only the newly enabled primary fetched the same path after stream reconnection",
                );
                // A press from the old pane can be delivered after both
                // responses. Its key now names the other owner's picture.
                if let Some((pane, key, ticket)) = stale.take() {
                    window.global::<ArtifactBridge>().invoke_image_clicked(
                        pane.into(),
                        key,
                        ticket,
                        0,
                    );
                    check(
                        window.get_overlay() != "image" && app.active_session() == PEER,
                        "a retired peer click cannot open the primary's matching block",
                    );
                }
                record("primary");
                shot(&swapped, "04-primary");
                open(app, LOCAL)
            }),
        ),
        (
            "original from the other owner",
            Box::new(move |app, window, _| {
                if app.active_session() != LOCAL || enlarged(window) != 480 {
                    return false;
                }
                check(
                    gets(PATH) == [1, 1]
                        && requests("POST", "/send").is_empty()
                        && peer_requests("POST", "/send").is_empty(),
                    "one GET per owner, no resends or viewer refetches",
                );
                record("viewer");
                shot(&out, "05-primary-viewer");
                if let Some((x, y)) = footer(window) {
                    crate::headless::pointer_move(x, y);
                }
                true
            }),
        ),
        (
            "hover and close the viewer",
            Box::new(|_, window, elapsed| {
                if elapsed < Duration::from_millis(350) {
                    return false;
                }
                let _ = footer(window);
                click_hint(window, "Esc ");
                true
            }),
        ),
        (
            "reopen the cached original after pointer dismissal",
            Box::new(|app, window, _| window.get_overlay().is_empty() && open(app, LOCAL)),
        ),
        (
            "close with the accessible default action",
            Box::new(|_, window, _| {
                if enlarged(window) != 480 {
                    return false;
                }
                check(gets(PATH) == [1, 1], "reopening uses the cached original");
                let Some(close) = action("Esc ") else {
                    check(false, "missing accessible Close action");
                    return true;
                };
                close.invoke_accessible_default_action();
                true
            }),
        ),
        (
            "closed by the hint",
            Box::new(|_, window, _| window.get_overlay() != "image"),
        ),
    ];
    run_stages(stages);
}
