//! Render the same controls in a warm square theme and a round theme. Use
//! the live frame, sidebar clip, window tooltip and embedded popup tree.
use super::{Rect, Stage, app_now, check, control, rect, run_stages, shot, view};
use crate::{AppWindow, Design, Look, MentionBridge, Palette, headless};
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use i_slint_core::{
    accessibility::AccessibleStringProperty as Property,
    item_tree::{ItemRc, ParentItemTraversalMode},
    items::{BasicBorderRectangle, BorderRectangle, Clip, ComplexText, Flickable, SimpleText},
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
    let design = w.global::<Design>();
    let frame = bounds(w, &format!("composer-surface:{pane}"));
    let meter = bounds(w, &format!("composer-meter:{pane}"));
    let model = bounds(w, &format!("composer-model:{pane}"));
    let title = bounds(w, &format!("pane-name:{pane}"));
    let stop = bounds(w, "composer-stop");
    let scale = w.window().scale_factor();
    check(
        [meter, model].iter().all(|&r| inside(r, screen(w)) && (center(r) - center(title)).abs() * scale <= 1.)
            && title.0 + title.2 <= meter.0 && meter.0 + meter.2 <= model.0
            && model.1 + model.3 < frame.1,
        &format!("B header title {title:?}, meter {meter:?}, model {model:?}"),
    );
    if design.get_tactile() && element(w, &format!("composer-level:{pane}")).is_some() {
        let level = bounds(w, &format!("composer-level:{pane}"));
        check(level.0 + level.2 <= meter.0 && (center(level) - center(title)).abs() * scale <= 1.,
            "B segmented level precedes meter in header");
    }
    check(inside(stop, frame) && stop.2 <= 36. && (center(stop) - center(frame)).abs() * scale <= 1.
        && element(w, "composer-voice").is_none() && element(w, "composer-send").is_none(),
        &format!("B single compact Stop {stop:?} centered in {frame:?}"));
}

// An empty workspace has no leading attachment control. Inspect the rendered
// hint itself, since a centered editor can still contain bottom-aligned text.
fn reply_placeholder(w: &AppWindow, out: &str, theme: &str) {
    use super::row_overlap_checks::{id_of, rect, visit};

    let id = format!("composer-surface:{}", app_now().active_id());
    let frame = bounds(w, &id);
    let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let mut editor = None;
    let mut hint = None;
    visit(&root, &mut |item| {
        if id_of(item).as_deref() != Some(id.as_str()) {
            return false;
        }
        visit(item, &mut |child| {
            if !child.is_visible() {
                return true;
            }
            if id_of(child).as_deref() == Some("composer-editor") {
                editor = Some(rect(child));
            }
            let text = child
                .downcast::<SimpleText>()
                .map(|t| t.as_pin_ref().text())
                .or_else(|| {
                    child
                        .downcast::<ComplexText>()
                        .map(|t| t.as_pin_ref().text())
                });
            if text.is_some_and(|s| s == "Reply…") {
                hint = Some(rect(child));
            }
            false
        });
        true
    });
    let name = format!("{theme}-reply");
    shot(out, &name);
    let (Some(editor), Some(hint)) = (editor, hint) else {
        return check(false, "H missing Reply… in the empty composer");
    };
    let scale = w.window().scale_factor();
    let stroke = w.global::<Design>().get_stroke();
    let left = hint.0 - frame.0 - stroke;
    check(
        left >= 12. - 0.01
            && (hint.0 - editor.0).abs() * scale <= 1.
            && (center(editor) - center(frame)).abs() * scale <= 1.,
        &format!(
            "H {theme} Reply… {hint:?}, editor {editor:?} in {frame:?}, inner left gap {left}"
        ),
    );
    let image = image::open(format!("{out}/{name}.png")).unwrap().to_rgb8();
    let ink = w.global::<Palette>().get_faint();
    let mut top = image.height();
    let mut bottom = 0;
    for y in (hint.1 * scale).floor() as u32..((hint.1 + hint.3) * scale).ceil() as u32 {
        for x in (hint.0 * scale).floor() as u32..((hint.0 + hint.2) * scale).ceil() as u32 {
            if image.get_pixel_checked(x, y).is_some_and(|p| {
                p[0].abs_diff(ink.red()) <= 32
                    && p[1].abs_diff(ink.green()) <= 32
                    && p[2].abs_diff(ink.blue()) <= 32
            }) {
                top = top.min(y);
                bottom = bottom.max(y + 1);
            }
        }
    }
    let offset = (top + bottom) as f32 / (2. * scale) - center(frame);
    check(
        bottom > top && offset.abs() <= 1.,
        &format!("H {theme} Reply… ink at {top}..{bottom}, center offset {offset}"),
    );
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

fn descendant(root: &ItemRc, id: &str) -> Option<ItemRc> {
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

fn ancestors(item: ItemRc) -> impl Iterator<Item = ItemRc> {
    std::iter::successors(Some(item), |it| {
        it.parent_item(ParentItemTraversalMode::StopAtPopups)
    })
}

fn sidebar_box(w: &AppWindow) -> Option<Rect> {
    let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let header = descendant(&root, "sidebar-new-chat")?;
    let panel = ancestors(header)
        .find(|it| it.downcast::<Clip>().is_some_and(|c| c.as_pin_ref().clip()))?;
    let g = panel.geometry();
    let p = panel.map_to_window(g.origin);
    Some((p.x, p.y, g.size.width, g.size.height))
}

fn sidebar(w: &AppWindow, path: &str) {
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
    let compact = w.get_explorer_compact();
    let filter = compact.then_some("sidebar-filter-toggle");
    for id in std::iter::once("sidebar-new-chat").chain(filter) {
        let r = bounds(w, id);
        let gaps = [
            r.1,
            header - stroke - r.1 - r.3,
            chat.0.min(panel.0 + panel.2) - stroke - r.0 - r.2,
        ];
        check(
            inside(r, panel) && gaps.iter().all(|&g| g >= 6. - 0.01),
            &format!("A {id} divider clearance {gaps:?} at {r:?}"),
        );
    }
    if !compact {
        let search = bounds(w, "sidebar-search-box");
        let gaps = [
            search.0 - panel.0,
            search.1 - header,
            panel.0 + panel.2 - stroke - search.0 - search.2,
        ];
        check(
            inside(search, panel) && gaps.iter().all(|&g| g >= 6. - 0.01),
            &format!("A search box clears the dividers {gaps:?} at {search:?}"),
        );
    }
    let image = image::open(path).expect("workspace screenshot").to_rgb8();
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
            inside(row, panel) && size == height && gaps.iter().all(|gap| *gap >= 3. + stroke),
            &format!(
                "C {name} Story fits row {row:?}, avatar {x},{y} {size}x{height}, gaps {gaps:?}"
            ),
        );
        let cx = x + size / 2.;
        let cy = y + size / 2.;
        let painted = [
            accent(x - 2., cy),
            accent(cx, y - 2.),
            accent(x + size + 2., cy),
            accent(cx, y + size + 2.),
        ];
        check(
            painted.iter().all(|&ok| ok),
            &format!("C/E {name} accent on four Story sides {painted:?} at {row:?}"),
        );
        // Test the working name and its pip independently, excluding the
        // adjacent selection markers, badges and Story ring.
        let label = bounds(w, &format!("sidebar-name:{session}"));
        let pip = bounds(w, &format!("sidebar-busy:{session}"));
        let letters = samples(&image, label, s, color);
        let dots = samples(&image, pip, s, color);
        check(
            inside(label, row)
                && inside(pip, row)
                && label.0 >= x + size + 6.
                && pip.0 >= label.0 + label.2
                && letters >= 3
                && dots >= 3
                && accent(pip.0 + pip.2 / 2., center(pip)),
            &format!(
                "E {name} primary ink samples, name {letters} at {label:?}, pip {dots} at {pip:?}"
            ),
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

fn inspect_tooltip(w: &AppWindow, name: &str, anchor: Rect, rail: bool, path: &str) {
    let Some(tip) = element(w, "tooltip-overlay") else {
        return check(false, &format!("F no root tooltip for {name}"));
    };
    let r = rect(&tip);
    let image = image::open(path).expect("tooltip screenshot").to_rgb8();
    let inner = (r.0 + 4., r.1 + 4., r.2 - 8., r.3 - 8.);
    let palette = w.global::<Palette>();
    let scale = w.window().scale_factor();
    let text = samples(&image, inner, scale, palette.get_text());
    let fill = samples(&image, inner, scale, palette.get_raised());
    check(
        text >= 3 && fill >= 12,
        &format!("F {name} painted tooltip text {text}, fill {fill}"),
    );
    let size = w.window().size().to_logical(w.window().scale_factor());
    let aligned = if rail {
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
                ("interactionmode", "standard"),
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
            sidebar(w, &format!("{out1}/{theme}{suffix}-stop.png"));
            app.set_draft_at(&pane, "Check the layout", 16);
            true
        }),
    ));
    let out2 = out.to_owned();
    stages.push((
        "chrome send",
        Box::new(move |app, w, elapsed| {
            if elapsed < Duration::from_millis(450) || element(w, "composer-send").is_none() {
                return false;
            }
            controls(w, "composer-send");
            shot(&out2, &format!("{theme}{suffix}-send"));
            app.set_draft_at(&app.active_id(), "", 0);
            check(control("/__control/agent", &json!({"session":view().session.to_string(),
                "set":{"busy":false,"latest_state":"idle"}})).is_ok(), "return to idle for mic tooltip");
            true
        }),
    ));
    for (name, kind, rail) in [
        ("Intentions", "rail", true),
        ("Standard mode", "keyboard", true),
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
                inspect_tooltip(w, name, anchor, rail, &format!("{out}/{file}.png"));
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
            let Some(pill) = element(w, &format!("composer-model:{}", app.active_id())) else {
                return false;
            };
            pill.invoke_accessible_default_action();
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
                reply_placeholder(w, &out, theme);
                true
            }),
        ));
    }
    run_stages(stages);
}
