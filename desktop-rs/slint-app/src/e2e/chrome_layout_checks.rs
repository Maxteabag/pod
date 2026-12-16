//! Render the same controls in a warm square theme and a round theme. Use
//! the live frame, sidebar clip, window tooltip and embedded popup tree.
pub(super) mod placeholders;
use super::{Rect, Stage, app_now, check, control, rect, run_stages, shot, view};
use crate::{AppWindow, Design, Look, MentionBridge, Palette, headless};
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use i_slint_core::{
    accessibility::AccessibleStringProperty as Property,
    item_tree::{ItemRc, ParentItemTraversalMode},
    items::{BasicBorderRectangle, BorderRectangle, Clip, Flickable},
    window::{PopupWindowLocation, WindowInner},
};
use image::RgbImage;
use serde_json::json;
use slint::{ComponentHandle, Model, platform::Key};
use std::{ops::ControlFlow, time::Duration};

fn element(w: &AppWindow, id: &str) -> Option<ElementHandle> {
    let id = id.to_owned();
    ElementQuery::from_root(w)
        .match_predicate(move |e| {
            e.accessible_id().is_some_and(|key| key == id.as_str())
                && e.size().width > 0.
                && e.size().height > 0.
        })
        .find_first()
}

fn bounds(w: &AppWindow, id: &str) -> Rect {
    element(w, id).map(|e| rect(&e)).unwrap_or_else(|| {
        check(false, &format!("missing {id}"));
        Rect::default()
    })
}

fn center(r: Rect) -> f32 {
    r.1 + r.3 / 2.
}

fn inside(r: Rect, outer: Rect) -> bool {
    r.2 > 0.
        && r.3 > 0.
        && r.0 >= outer.0
        && r.1 >= outer.1
        && r.0 + r.2 <= outer.0 + outer.2
        && r.1 + r.3 <= outer.1 + outer.3
}

fn screen(w: &AppWindow) -> Rect {
    let size = w.window().size().to_logical(w.window().scale_factor());
    (0., 0., size.width, size.height)
}

fn readout(w: &AppWindow, pane: &str) {
    let frame = bounds(w, &format!("composer-surface:{pane}"));
    let model = bounds(w, &format!("composer-model:{pane}"));
    let skills = bounds(w, &format!("pane-skills:{pane}"));
    let title = bounds(w, &format!("pane-name:{pane}"));
    let stop = bounds(w, "composer-stop");
    let scale = w.window().scale_factor();
    check(
        inside(model, screen(w)) && (center(model) - center(title)).abs() * scale <= 1.
            && title.0 + title.2 <= model.0 && model.0 + model.2 <= skills.0
            && model.1 + model.3 < frame.1
            && element(w, &format!("composer-meter:{pane}")).is_none(),
        &format!("B header title {title:?}, model {model:?}, skills {skills:?}"),
    );
    check(inside(stop, frame) && stop.2 <= 36. && (center(stop) - center(frame)).abs() * scale <= 1.
        && element(w, "composer-voice").is_none() && element(w, "composer-send").is_none(),
        &format!("B single compact Stop {stop:?} centered in {frame:?}"));
}

fn controls(w: &AppWindow, button: &str) {
    let (x, y, width, height) = bounds(w, &format!("composer-surface:{}", app_now().active_id()));
    let b = bounds(w, button);
    let stroke = w.global::<Design>().get_stroke();
    let clear = [
        b.0 - x - stroke,
        b.1 - y - stroke,
        x + width - b.0 - b.2 - stroke,
        y + height - b.1 - b.3 - stroke,
    ];
    check(
        inside((x, y, width, height), screen(w)) && clear.iter().all(|v| *v >= 4. - 0.01),
        &format!("A {button} inside frame {x},{y} {width}x{height}, clear gaps {clear:?}"),
    );
    let answer = bounds(w, "row:r2");
    let delta = [
        (x - answer.0).abs(),
        (x + width - answer.0 - answer.2).abs(),
    ];
    check(
        delta.iter().all(|v| v * w.window().scale_factor() <= 1.),
        &format!("D frame edges match reply {answer:?}, differences {delta:?}"),
    );
}

fn ink(image: &RgbImage, x: f32, y: f32, scale: f32, color: slint::Color) -> bool {
    image
        .get_pixel_checked((x * scale) as u32, (y * scale) as u32)
        .is_some_and(|p| {
            p[0].abs_diff(color.red()) <= 12
                && p[1].abs_diff(color.green()) <= 12
                && p[2].abs_diff(color.blue()) <= 12
        })
}

fn samples(image: &RgbImage, r: Rect, scale: f32, color: slint::Color) -> usize {
    let mut count = 0;
    for col in r.0.ceil() as u32..(r.0 + r.2) as u32 {
        for line in r.1.ceil() as u32..(r.1 + r.3) as u32 {
            count += usize::from(ink(image, col as f32, line as f32, scale, color));
        }
    }
    count
}

// At 50% scale a thin, six-pixel-high label can have no fully
// opaque pixels. Measure actual device pixels, accepting only the
// half-coverage contour in the expected color on the local fill.
// At normal and larger scales keep the stricter solid-ink thresholds.
fn text_rows(
    image: &RgbImage,
    area: Rect,
    scale: f32,
    color: slint::Color,
    tolerance: u8,
) -> impl Iterator<Item = u32> + '_ {
    let (x, y, width, height) = area;
    let (left, top) = ((x * scale).floor() as u32, (y * scale).floor() as u32);
    let right = ((x + width) * scale).ceil() as u32;
    let bottom = ((y + height) * scale).ceil() as u32;
    let ink = [color.red(), color.green(), color.blue()];
    let paper = image.get_pixel_checked(left, top).map(|p| p.0);
    (top..bottom.min(image.height())).flat_map(move |row| {
        (left..right.min(image.width())).filter_map(move |col| {
            let pixel = image.get_pixel(col, row).0;
            let painted = if scale < 1. {
                paper.is_some_and(|base| beauty_compiler::geometry::status_ink(pixel, base, ink))
            } else {
                pixel.into_iter().zip(ink).all(|(a, b)| a.abs_diff(b) <= tolerance)
            };
            painted.then_some(row)
        })
    })
}

pub(super) fn descendant(root: &ItemRc, id: &str) -> Option<ItemRc> {
    root.visit_descendants(|item| {
        if item
            .accessible_string_property(Property::Id)
            .is_some_and(|s| s == id)
        {
            ControlFlow::Break(item.clone())
        } else {
            ControlFlow::Continue(())
        }
    })
}

pub(super) fn ancestors(item: ItemRc) -> impl Iterator<Item = ItemRc> {
    std::iter::successors(Some(item), |it| {
        it.parent_item(ParentItemTraversalMode::StopAtPopups)
    })
}

pub(super) fn sidebar_box(w: &AppWindow) -> Option<Rect> {
    let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let header = descendant(&root, "sidebar-new-chat")?;
    let panel = ancestors(header)
        .find(|it| it.downcast::<Clip>().is_some_and(|c| c.as_pin_ref().clip()))?;
    let g = panel.geometry();
    let p = panel.map_to_window(g.origin);
    Some((p.x, p.y, g.size.width, g.size.height))
}

fn sidebar(w: &AppWindow) {
    let panel = sidebar_box(w).expect("sidebar clip");
    let expected = if w.get_explorer_compact() {
        w.get_explorer_compact_width()
    } else {
        420.
    };
    check(
        inside(panel, screen(w)) && (panel.2 - expected).abs() <= 1.,
        &format!("A sidebar {panel:?} expected width {expected}"),
    );
    let stroke = w.global::<Design>().get_stroke();
    let header = w.global::<Look>().get_header_height();
    let chat = bounds(w, &format!("chat:{}", app_now().active_id()));
    let button = bounds(w, "sidebar-new-chat");
    let search = bounds(w, "sidebar-search-box");
    check(element(w, "rail-new-chat").is_none(), "no New chat on the activity bar");
    check(
        (button.2 - button.3).abs() < 0.5 && (center(button) - center(search)).abs() < 0.5
            && (button.3 - search.3).abs() < 0.5 && button.3 >= 32.
            && (center(button) - header / 2.).abs() < 0.5
            && button.0 - search.0 - search.2 >= 6. - 0.01,
        &format!("square New chat {button:?} beside search {search:?}"),
    );
    for (id, r) in [("sidebar-new-chat", button), ("sidebar-search-box", search)] {
        let gaps = [
            r.1,
            header - stroke - r.1 - r.3,
            r.0 - panel.0,
            chat.0.min(panel.0 + panel.2) - stroke - r.0 - r.2,
        ];
        check(
            inside(r, panel) && gaps[..2].iter().all(|&g| g >= 2. - 0.01)
                && gaps[2..].iter().all(|&g| g >= 6. - 0.01),
            &format!("A {id} divider clearance {gaps:?} at {r:?}"),
        );
    }
    let image = headless::frame_rgb();
    let color = w.global::<Palette>().get_accent();
    let s = w.window().scale_factor();
    let accent = |x, y| ink(&image, x, y, s, color);
    for (session, name) in AGENTS {
        let row = element(w, &format!("sidebar-row:{session}")).expect("sidebar row");
        let pic = element(w, &format!("sidebar-avatar:{session}")).expect("sidebar avatar");
        check(
            row.accessible_role() == Some(AccessibleRole::ListItem)
                && row.accessible_label().is_some_and(|text| text == name)
                && pic.accessible_role() == Some(AccessibleRole::Image)
                && pic.accessible_label().is_some_and(|text| text == name),
            &format!("C {session} row and portrait labelled {name}"),
        );
        let row = rect(&row);
        let (x, y, size, height) = rect(&pic);
        let gaps = [
            x - row.0,
            y - row.1,
            row.0 + row.2 - x - size,
            row.1 + row.3 - y - height,
        ];
        check(
            inside(row, panel) && size == height
                && gaps.iter().all(|gap| *gap >= (2. + s.recip()).max(3.) + stroke),
            &format!(
                "C {name} Story fits row {row:?}, avatar {x},{y} {size}x{height}, gaps {gaps:?}"
            ),
        );
        let cx = x + size / 2.;
        let cy = y + size / 2.;
        // Sample the middle of the stroke on both sides, one device
        // pixel beyond the face when the UI is scaled down.
        let offset = 1. + s.recip().max(1.);
        let painted = [
            accent(x - offset, cy),
            accent(cx, y - offset),
            accent(x + size + offset, cy),
            accent(cx, y + size + offset),
        ];
        check(
            painted.iter().all(|&ok| ok),
            &format!("C/E {name} accent on four Story sides {painted:?} at {row:?}"),
        );
        let label = bounds(w, &format!("sidebar-name:{session}"));
        let chrome = w.global::<Palette>().get_chrome_text();
        let neutral = text_rows(&image, label, s, chrome, 12).count();
        let accented = text_rows(&image, label, s, color, 12).count();
        check(
            inside(label, row)
                && label.0 >= x + size + 6.
                && neutral >= 3
                && (chrome == color || accented == 0)
                && element(w, &format!("sidebar-busy:{session}")).is_none(),
            &format!("E {name} neutral name at {label:?}, neutral rows {neutral}, accent rows {accented}"),
        );
    }
}

fn hover(w: &AppWindow, name: &str, rail: bool) -> Option<Rect> {
    let name = name.to_owned();
    let e = ElementQuery::from_root(w)
        .match_predicate(move |e| {
            e.accessible_role() == Some(AccessibleRole::Button)
                && e.accessible_label().is_some_and(|l| l == name.as_str())
                && (e.absolute_position().x < 56.) == rail
                && e.size().width > 0.
        })
        .find_first()?;
    let r = rect(&e);
    headless::pointer_move(r.0 + r.2 / 2., center(r));
    Some(r)
}

fn inspect_tooltip(w: &AppWindow, name: &str, anchor: Rect, rail: bool) {
    let Some(tip) = element(w, "tooltip-overlay") else {
        return check(false, &format!("F no root tooltip for {name}"));
    };
    let r = rect(&tip);
    let image = headless::frame_rgb();
    let inner = (r.0 + 4., r.1 + 4., r.2 - 8., r.3 - 8.);
    let palette = w.global::<Palette>();
    let scale = w.window().scale_factor();
    let text = text_rows(&image, inner, scale, palette.get_text(), 12).count();
    let fill = samples(&image, inner, scale, palette.get_raised());
    check(
        text >= 3 && fill >= 12,
        &format!("F {name} painted tooltip text {text}, fill {fill}"),
    );
    let size = w.window().size().to_logical(w.window().scale_factor());
    let aligned = if name == "New chat" {
        r.1 >= anchor.1 + anchor.3
    } else if rail {
        r.0 >= anchor.0 + anchor.2 && (center(r) - center(anchor)).abs() <= 1.
    } else {
        let frame = bounds(w, &format!("composer-surface:{}", app_now().active_id()));
        let gap = frame.1 - (r.1 + r.3);
        check(
            gap >= 4.,
            &format!("A/F {name} tooltip clears frame by {gap}"),
        );
        (r.0 + r.2 - anchor.0 - anchor.2).abs() <= 1.
    };
    check(
        tip.accessible_label().is_some_and(|l| l == name)
            && aligned
            && r.0 >= 0.
            && r.1 >= 0.
            && r.0 + r.2 <= size.width
            && r.1 + r.3 <= size.height,
        &format!("F {name} tooltip {r:?} aligned to {anchor:?} inside window"),
    );
}

const AGENTS: [(&str, &str); 2] = [("rachel", "Neon Fixer"), ("mike", "Aquaria")];

fn scene(out: &str, theme: &'static str, compact: bool, stages: &mut Vec<Stage>) {
    stages.push((
        "chrome setup",
        Box::new(move |app, w, _| {
            if app.engine.borrow().connection_state() != "live" || element(w, "row:r2").is_none() {
                return false;
            }
            headless::pointer_exit();
            let app = app_now();
            app.set_draft_at(&app.active_id(), "", 0);
            check(control("/__control/agent", &json!({"session":view().session.to_string(),
                "set":{"busy":false,"latest_state":"idle"}})).is_ok(), "return to idle for mic tooltip");

            for (key, value) in [
                ("navrail", "on"),
                ("minimalui", "off"),
                ("explorerwidth", "420"),
                ("compactexplorer", if compact { "on" } else { "off" }),
                ("density", "compact"),
                ("reducedmotion", "on"),
            ] {
                crate::look::set_pref(&app, w, key, value);
            }
            app.engine.borrow_mut().set_reading_theme(theme);
            crate::pump();
            let mut stories = Vec::new();
            for (session, persona) in AGENTS {
                let patch = json!({"session": session, "set": {
                    "persona": persona, "model": "gemini-4-neon", "busy": true,
                    "latest_state": "thinking", "context_tokens": 198000, "context_window": 1000000
                }});
                check(control("/__control/agent", &patch).is_ok(), "working agent");
                stories.push(json!({
                    "session": session, "type": "story", "artifact_id": session,
                    "title": "Notes", "updated_at": chrono::Utc::now().timestamp_millis()
                }));
            }
            check(
                control("/__control/artifacts", &json!({"artifacts": stories})).is_ok(),
                "two unseen stories",
            );
            app.engine.borrow_mut().load_stories();
            app.focus_composer();
            true
        }),
    ));
    let suffix = if compact { "" } else { "-wide" };
    let out1 = out.to_owned();
    stages.push((
        "chrome workspace",
        Box::new(move |app, w, elapsed| {
            if elapsed < Duration::from_millis(1100)
                || w.get_explorer_compact() != compact
                || !w.get_sidebar_visible()
                || app.engine.borrow().reading_theme() != theme
                || !w.get_nav_rail_visible()
                || w.get_chats()
                    .iter()
                    .filter(|c| {
                        c.busy
                            && c.story_unseen
                            && matches!(c.name.as_str(), "Neon Fixer" | "Aquaria")
                    })
                    .count()
                    != 2
                || element(w, "composer-stop").is_none()
            {
                return false;
            }
            let spec = clarp_core::reading_theme::effective(theme);
            check(
                spec["accent"].as_str().and_then(crate::view::color)
                    == Some(w.global::<Palette>().get_accent())
                    && spec["grammar"]["stream"].as_str()
                        == Some(w.global::<Design>().get_stream().as_str()),
                &format!("applied {theme} accent and stream"),
            );
            let pane = app.active_id();
            readout(w, &pane);
            controls(w, "composer-stop");
            shot(&out1, &format!("{theme}{suffix}-stop"));
            sidebar(w);
            app.set_draft_at(&pane, "Check the layout", 16);
            true
        }),
    ));
    let out2 = out.to_owned();
    stages.push((
        "busy draft",
        Box::new(move |app, w, elapsed| {
            if elapsed < Duration::from_millis(450) || app.active_draft() != "Check the layout" {
                return false;
            }
            readout(w, &app.active_id());
            controls(w, "composer-stop");
            shot(&out2, &format!("{theme}{suffix}-draft"));
            app.set_draft_at(&app.active_id(), "", 0);
            check(control("/__control/agent", &json!({"session":view().session.to_string(),
                "set":{"busy":false,"latest_state":"idle"}})).is_ok(), "return to idle for mic tooltip");
            true
        }),
    ));
    for (name, kind, rail) in [
        ("New chat", "new-chat", false),
        ("Intentions", "rail", true),
        ("Record a voice message", "voice", false),
    ] {
        let out = out.to_owned();
        let mut hovered = None;
        stages.push((
            "window tooltip",
            Box::new(move |_, w, elapsed| {
                let Some((anchor, since)) = hovered else {
                    hovered = hover(w, name, rail).map(|r| (r, elapsed));
                    return false;
                };
                if elapsed - since < Duration::from_millis(400) {
                    return false;
                }
                let file = format!("{theme}{suffix}-{kind}");
                shot(&out, &file);
                inspect_tooltip(w, name, anchor, rail);
                headless::pointer_exit();
                true
            }),
        ));
    }
}

const LAST: usize = 24;

fn model_label(index: usize) -> String {
    if index == 0 {
        "Default".into()
    } else {
        format!("Model {index}")
    }
}

// Popup items are in a separate tree. Include clipped rows in the search,
// then map the menu, viewport and choices through the same popup origin.
fn picker(w: &AppWindow, expected: Option<usize>) -> bool {
    let inner = WindowInner::from_pub(w.window());
    for popup in inner.active_popups().iter() {
        let PopupWindowLocation::ChildWindow(origin) = &popup.location else {
            continue;
        };
        let root = ItemRc::new_root(popup.component.clone());
        let Some(menu) = descendant(&root, "model-picker") else {
            continue;
        };
        let bounds_in_window = |item: &ItemRc| {
            let g = item.geometry();
            let p = item.map_to_item_tree(g.origin, &popup.component);
            (p.x + origin.x, p.y + origin.y, g.size.width, g.size.height)
        };
        let focused = inner
            .focus_item
            .borrow()
            .upgrade()
            .is_some_and(|item| ancestors(item).any(|it| it == menu));
        let menu_box = bounds_in_window(&menu);
        let window = screen(w);
        check(
            focused
                && inside(menu_box, window)
                && menu_box.3 <= 340.
                && menu_box.3 <= 0.55 * window.3 + 0.1,
            &format!("G model menu {menu_box:?} in {window:?}, keyboard focus {focused}"),
        );
        let mut highlights = Vec::new();
        let mut visible = Vec::new();
        let mut matching = 0;
        for index in 0..=LAST {
            let id = format!("composer-model-choice:{index}");
            let Some(row) = descendant(&menu, &id) else {
                check(false, &format!("G missing {id}"));
                continue;
            };
            let label = model_label(index);
            // The fixture agent uses a model outside this catalog. Preview
            // must never check a choice or change the underlying selection.
            if row
                .accessible_string_property(Property::ItemSelected)
                .is_some_and(|v| v == "false")
                && row
                    .accessible_string_property(Property::Label)
                    .is_some_and(|s| s == label.as_str())
            {
                matching += 1;
            }
            let border = row
                .downcast::<BasicBorderRectangle>()
                .map(|r| r.as_pin_ref().border_width())
                .or_else(|| {
                    row.downcast::<BorderRectangle>()
                        .map(|r| r.as_pin_ref().border_width())
                });
            if border.is_some_and(|b| b.get() > 0.) {
                highlights.push(index);
            }
            let Some(viewport) =
                ancestors(row.clone()).find(|it| it.downcast::<Flickable>().is_some())
            else {
                check(false, &format!("G no scroll viewport for {id}"));
                continue;
            };
            let choice = bounds_in_window(&row);
            let clip = bounds_in_window(&viewport);
            if inside(choice, clip) && inside(choice, menu_box) {
                visible.push(index);
            } else if Some(index) == expected {
                check(
                    false,
                    &format!("G {id} {choice:?} clipped by {clip:?} or {menu_box:?}"),
                );
            }
        }
        let target = expected.unwrap_or(0);
        let opposite = if target == 0 { LAST } else { 0 };
        check(
            w.global::<MentionBridge>().get_model_index() == -1
                && matching == LAST + 1
                && highlights.as_slice() == expected.as_slice()
                && visible.contains(&target)
                && !visible.contains(&opposite),
            &format!(
                "G {matching} matching rows including Default, expected focus {expected:?}, highlights {highlights:?}, visible {visible:?}"
            ),
        );
        return true;
    }
    false
}

pub(super) fn start(out: String) {
    let mut stages = Vec::new();
    for theme in ["teenage-tactile", "studio-dark"] {
        for compact in [false, true] {
            scene(&out, theme, compact, &mut stages);
        }
    }
    stages.push((
        "offer 24 models",
        Box::new(|app, _, _| {
            let models: Vec<_> = (1..=LAST)
                .map(|i| {
                    json!({
                        "id":format!("model-{i}"), "label":model_label(i),
                        "supported_efforts":["low", "high"]
                    })
                })
                .collect();
            let catalog = json!({"providers":{"claude":{"label":"Claude", "models":models}}});
            check(
                control("/__control/catalog", &catalog).is_ok(),
                "fake Host offers 24 models",
            );
            app.engine.borrow_mut().reconnect();
            crate::pump();
            true
        }),
    ));
    stages.push((
        "model menu",
        Box::new(|app, w, _| {
            let engine = app.engine.borrow();
            if engine.connection_state() != "live"
                || !engine.model_catalog_loaded()
                || view().session != "rachel"
                || !engine
                    .models_for_backend("claude")
                    .iter()
                    .skip(1)
                    .map(|m| m["id"].as_str().unwrap_or_default())
                    .eq((1..=LAST).map(|n| format!("model-{n}")))
            {
                return false;
            }
            drop(engine);
            let Some(model) = element(w, &format!("composer-model:{}", app.active_id())) else {
                return false;
            };
            model.invoke_accessible_default_action();
            let labels = w.global::<MentionBridge>().get_model_labels();
            check(
                labels
                    .iter()
                    .map(|s| s.to_string())
                    .eq((0..=LAST).map(model_label)),
                "G Default and all 24 Host labels in order",
            );
            true
        }),
    ));
    stages.push(("picker ready", Box::new(|_, w, _| picker(w, None))));
    for (key, name, first) in [
        (Key::End, "models-end", false),
        (Key::Home, "models-home", true),
    ] {
        let out = out.clone();
        let mut pressed = false;
        stages.push((
            "scroll models",
            Box::new(move |_, w, elapsed| {
                if !pressed {
                    headless::press(key);
                    pressed = true;
                    return false;
                }
                if elapsed < Duration::from_millis(500) {
                    return false;
                }
                let index = if first { 0 } else { LAST };
                check(picker(w, Some(index)), "G model picker remains open");
                shot(&out, name);
                if first {
                    headless::press(Key::Escape);
                }
                true
            }),
        ));
    }
    stages.push((
        "picker dismissed",
        Box::new(|app, w, _| {
            let inner = WindowInner::from_pub(w.window());
            inner.active_popups().is_empty()
                && w.get_overlay().is_empty()
                && app.active_report().composer_focused
                && app.active_draft().is_empty()
        }),
    ));
    stages.push((
        "empty workspace",
        Box::new(|_, w, _| {
            w.invoke_create_workspace();
            true
        }),
    ));
    for theme in ["teenage-tactile", "studio-dark"] {
        let out = out.clone();
        stages.push((
            "empty composer theme",
            Box::new(move |app, _, _| {
                app.engine.borrow_mut().set_reading_theme(theme);
                crate::pump();
                true
            }),
        ));
        stages.push((
            "reply placeholder",
            Box::new(move |app, w, elapsed| {
                let expected = clarp_core::reading_theme::theme(theme)["accent"]
                    .as_str()
                    .and_then(crate::view::color);
                if !app.active_session().is_empty()
                    || Some(w.global::<Palette>().get_accent()) != expected
                    || elapsed < Duration::from_millis(500)
                {
                    return false;
                }
                placeholders::inspect(w, &out, theme, false);
                true
            }),
        ));
    }
    run_stages(stages);
}

fn check_shortcut(w: &AppWindow, label: &str, chord: &str) {
    let Some(tip) = element(w, "tooltip-overlay") else {
        return check(false, &format!("missing tooltip for {label}"));
    };
    let Some(badge) = element(w, "tooltip-shortcut") else {
        return check(false, &format!("missing shortcut badge for {label}"));
    };
    let key = crate::keymap::display(chord);
    check(tip.accessible_label().as_deref() == Some(label), &format!("tooltip says {label}"));
    check(
        badge.accessible_label().as_deref() == Some(key.as_str()),
        &format!("{label} shows the {key} shortcut"),
    );
    let outer = rect(&tip);
    let inner = rect(&badge);
    check(
        inside(outer, screen(w)) && inside(inner, outer),
        &format!("{label} tooltip {outer:?} and keycap {inner:?} are inside the window"),
    );
    let inset = (inner.0 + 2., inner.1 + 2., inner.2 - 4., inner.3 - 4.);
    let frame = headless::frame_rgb();
    let scale = w.window().scale_factor();
    let palette = w.global::<Palette>();
    let fill = samples(&frame, inset, scale, palette.get_control());
    // A single glyph can have very few solid pixels at this size. Read
    // its antialiased strokes against the keycap fill.
    let pixel = |length: f32| (length * scale).round() as u32;
    let rgb = |color: slint::Color| [color.red(), color.green(), color.blue()];
    let paper = rgb(palette.get_control());
    let glyph = rgb(palette.get_chrome_text());
    let ink = (pixel(inner.1 + 3.)..pixel(inner.1 + inner.3 - 3.))
        .flat_map(|y| (pixel(inner.0 + 4.)..pixel(inner.0 + inner.2 - 4.)).map(move |x| (x, y)))
        .filter_map(|(x, y)| frame.get_pixel_checked(x, y))
        .filter(|p| beauty_compiler::geometry::status_ink(p.0, paper, glyph))
        .count();
    check(ink >= 3 && fill >= 8, &format!("{label} keycap paints its glyphs and fill ({ink}, {fill})"));
    let caption = (outer.0, outer.1, inner.0 - outer.0, outer.3);
    check(
        text_rows(&frame, caption, scale, palette.get_text(), 16).count() >= 3,
        &format!("{label} tooltip paints its caption beside the badge"),
    );
}

pub(super) fn message_tooltip(w: &AppWindow, label: &str, work: bool) {
    if work {
        check_shortcut(w, label, "W");
        return;
    }
    let Some(tip) = element(w, "tooltip-overlay") else {
        return check(false, &format!("missing tooltip for {label}"));
    };
    let area = rect(&tip);
    check(
        tip.accessible_label().as_deref() == Some(label)
            && tip.accessible_description().is_none_or(|s| s.is_empty())
            && inside(area, screen(w)),
        &format!("{label} tooltip is unclipped and has no shortcut at {area:?}"),
    );
    let palette = w.global::<Palette>();
    check(
        text_rows(&headless::frame_rgb(), area, w.window().scale_factor(), palette.get_text(), 16).count() >= 3,
        &format!("{label} tooltip paints its caption"),
    );
}

pub(super) fn tooltip_shortcuts(out: String) {
    let mut stages: Vec<Stage> = vec![(
        "show tooltip controls",
        Box::new(|app, w, _| {
            if app.engine.borrow().connection_state() != "live" || app.engine.borrow().roster().find("rachel").is_none() {
                return false;
            }
            w.invoke_chat_chosen("rachel".into());
            let app = app_now();
            crate::look::set_pref(&app, w, "navrail", "on");
            crate::look::set_pref(&app, w, "reducedmotion", "on");
            crate::look::set_pref(&app, w, "minimalui", "off");
            app.focus_composer();
            true
        }),
    )];
    for (id, label, chord, capture) in [
        ("rail-sidebar-toggle", "Toggle sidebar", "Ctrl+B", None),
        ("sidebar-new-chat", "New chat", "Ctrl+N", Some("sidebar-new-chat")),
        ("chat-menu:", "Chat menu", "Ctrl+Shift+I", Some("chat-menu")),
        ("composer-voice", "Record a voice message", "Ctrl+Shift+Space", Some("composer-voice")),
    ] {
        let out = out.clone();
        let mut hovered = None;
        stages.push((
            "hover real Desktop control",
            Box::new(move |app, w, elapsed| {
                let target = if id.ends_with(':') { format!("{id}{}", app.active_id()) } else { id.to_owned() };
                let Some(since) = hovered else {
                    if let Some(e) = element(w, &target) {
                        let r = rect(&e);
                        headless::pointer_move(r.0 + r.2 / 2., center(r));
                        hovered = Some(elapsed);
                    }
                    return false;
                };
                if elapsed - since < Duration::from_millis(300) {
                    return false;
                }
                check_shortcut(w, label, chord);
                if let Some(capture) = capture {
                    shot(&out, capture);
                }
                if id == "composer-voice" {
                    let next = crate::keymap::add(&crate::commands::overrides(app), "talk", "workspace", "Ctrl+Alt+Shift+V")
                        .expect("unused chord in the workspace");
                    crate::commands::keymap_import(app, w, &crate::keymap::export(&next));
                } else {
                    headless::pointer_exit();
                }
                true
            }),
        ));
    }
    stages.push((
        "rebind under stationary pointer",
        Box::new(|_, w, elapsed| {
            if elapsed < Duration::from_millis(300) {
                return false;
            }
            check_shortcut(w, "Record a voice message", "Ctrl+Alt+Shift+V");
            headless::pointer_exit();
            true
        }),
    ));
    run_stages(stages);
}
