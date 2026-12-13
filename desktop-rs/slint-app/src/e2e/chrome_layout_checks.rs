//! Render the same controls in a warm square theme and a round theme. Use
//! the boxes Slint actually placed, including the frame, not its full-width slot.
use super::{Rect, Stage, app_now, check, control, explorer_row, rect, run_stages, shot};
use crate::{AppWindow, Design, Look, MentionBridge, Palette, headless};
use i_slint_backend_testing::{AccessibleRole, ElementHandle, ElementQuery};
use i_slint_core::{
    item_tree::ItemRc,
    items::{ComplexText, SimpleText},
    window::WindowInner,
};
use serde_json::json;
use slint::{ComponentHandle, Model, platform::Key};
use std::time::Duration;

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

// An empty workspace has no leading attachment control. Inspect the rendered
// hint itself, since a centered editor can still contain bottom-aligned text.
fn reply_placeholder(w: &AppWindow, out: &str, theme: &str) {
    use super::row_overlap_checks::{id_of, rect, visit};

    let id = format!("composer-frame:{}", app_now().active_id());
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
    let (x, y, width, height) = bounds(w, &format!("composer-frame:{}", app_now().active_id()));
    let b = bounds(w, button);
    let stroke = w.global::<Design>().get_stroke();
    let clear = [
        b.1 - y - stroke,
        x + width - b.0 - b.2 - stroke,
        y + height - b.1 - b.3 - stroke,
    ];
    check(
        clear.iter().all(|v| *v >= 4. - 0.01),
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

fn sidebar(w: &AppWindow, path: &str) {
    let stroke = w.global::<Design>().get_stroke();
    let header = w.global::<Look>().get_header_height();
    let chat = bounds(w, &format!("chat:{}", app_now().active_id()));
    for id in ["sidebar-new-chat", "sidebar-filter-toggle"] {
        let r = bounds(w, id);
        let gaps = [r.1, header - stroke - r.1 - r.3, chat.0 - r.0 - r.2];
        check(
            gaps.iter().all(|&g| g >= 6. - 0.01),
            &format!("A {id} divider clearance {gaps:?} at {r:?}"),
        );
    }
    let image = image::open(path).expect("workspace screenshot").to_rgb8();
    let color = w.global::<Palette>().get_accent();
    let s = w.window().scale_factor();
    let ink = |x: f32, y: f32| {
        image
            .get_pixel_checked((x * s) as u32, (y * s) as u32)
            .is_some_and(|p| {
                p[0].abs_diff(color.red()) <= 12
                    && p[1].abs_diff(color.green()) <= 12
                    && p[2].abs_diff(color.blue()) <= 12
            })
    };
    for name in ["Neon Fixer", "Aquaria"] {
        let row = explorer_row(name).expect("sidebar agent");
        let pic = ElementQuery::from_root(w)
            .match_predicate(move |e| {
                e.accessible_role() == Some(AccessibleRole::Image)
                    && e.accessible_label().is_some_and(|l| l == name)
                    && e.absolute_position().x < row.0 + row.2
            })
            .find_first()
            .expect("sidebar avatar");
        let (x, y, size, _) = rect(&pic);
        let cx = x + size / 2.;
        let cy = y + size / 2.;
        let painted = [
            ink(x - 2., cy),
            ink(cx, y - 2.),
            ink(x + size + 2., cy),
            ink(cx, y + size + 2.),
        ];
        check(
            painted.iter().all(|&ok| ok),
            &format!("C/E {name} accent on four Story sides {painted:?} at {row:?}"),
        );
        let mut count = 0;
        for col in (x + size + 6.) as u32..(row.0 + row.2) as u32 {
            for line in row.1 as u32..(row.1 + row.3) as u32 {
                count += usize::from(ink(col as f32, line as f32));
            }
        }
        check(
            count >= 3,
            &format!("E {name} working name has {count} primary ink samples"),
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
    let Some(tip) = element(w, "window-tooltip") else {
        return check(false, &format!("F no root tooltip for {name}"));
    };
    let r = rect(&tip);
    let size = w.window().size().to_logical(w.window().scale_factor());
    let aligned = if rail {
        r.0 >= anchor.0 + anchor.2 && (center(r) - center(anchor)).abs() <= 1.
    } else {
        let frame = bounds(w, &format!("composer-frame:{}", app_now().active_id()));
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

fn scene(out: &str, theme: &'static str, stages: &mut Vec<Stage>) {
    stages.push((
        "chrome setup",
        Box::new(move |app, w, _| {
            if app.engine.borrow().connection_state() != "live" || element(w, "row:r2").is_none() {
                return false;
            }
            headless::pointer_exit();
            let app = app_now();
            app.set_draft_at(&app.active_id(), "", 0);
            app.engine.borrow_mut().set_reading_theme(theme);
            for (key, value) in [
                ("navrail", "on"),
                ("compactexplorer", "on"),
                ("density", "compact"),
                ("reducedmotion", "on"),
            ] {
                crate::look::set_pref(&app, w, key, value);
            }
            let mut stories = Vec::new();
            for (session, persona) in [("rachel", "Neon Fixer"), ("mike", "Aquaria")] {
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
    let out1 = out.to_owned();
    stages.push((
        "chrome workspace",
        Box::new(move |app, w, elapsed| {
            if elapsed < Duration::from_millis(1100)
                || !w.get_explorer_compact()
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
            let pane = app.active_id();
            let ids = [
                format!("composer-meter:{pane}"),
                format!("composer-model:{pane}"),
                "composer-voice".into(),
            ];
            let centers = ids.map(|id| center(bounds(w, &id)) * w.window().scale_factor());
            check(
                centers.iter().copied().fold(f32::NEG_INFINITY, f32::max)
                    - centers.iter().copied().fold(f32::INFINITY, f32::min)
                    <= 1.,
                &format!("B {theme} meter/model/voice centers {centers:?}"),
            );
            controls(w, "composer-stop");
            shot(&out1, &format!("{theme}-stop"));
            sidebar(w, &format!("{out1}/{theme}-stop.png"));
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
            shot(&out2, &format!("{theme}-send"));
            app.set_draft_at(&app.active_id(), "", 0);
            true
        }),
    ));
    for (name, suffix, rail) in [
        ("Intentions", "rail", true),
        ("Standard mode", "keyboard", true),
        ("Record a voice message", "voice", false),
    ] {
        let out = out.to_owned();
        let mut hovered = None;
        stages.push((
            "window tooltip",
            Box::new(move |_, w, elapsed| {
                let Some(anchor) = hovered else {
                    hovered = hover(w, name, rail);
                    return false;
                };
                if elapsed < Duration::from_millis(400) {
                    return false;
                }
                inspect_tooltip(w, name, anchor, rail);
                shot(&out, &format!("{theme}-{suffix}"));
                headless::pointer_exit();
                true
            }),
        ));
    }
}

pub(super) fn start(out: String) {
    let mut stages = Vec::new();
    for theme in ["teenage-tactile", "studio-dark"] {
        scene(&out, theme, &mut stages);
    }
    stages.push((
        "offer 24 models",
        Box::new(|app, _, _| {
            let models: Vec<_> = (1..=24)
                .map(|i| {
                    json!({
                        "id":format!("model-{i}"), "label":format!("Model {i}"),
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
            true
        }),
    ));
    stages.push((
        "model menu",
        Box::new(|app, w, _| {
            if app.engine.borrow().models_for_backend("claude").len() < 24 {
                return false;
            }
            let Some(pill) = element(w, &format!("composer-model:{}", app.active_id())) else {
                return false;
            };
            pill.invoke_accessible_default_action();
            let count = w.global::<MentionBridge>().get_model_labels().row_count();
            check(count >= 24, &format!("model menu offers {count} choices"));
            true
        }),
    ));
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
                let menu = bounds(w, "composer-model-menu");
                let index = if first {
                    0
                } else {
                    w.global::<MentionBridge>().get_model_labels().row_count() - 1
                };
                let choice = bounds(w, &format!("composer-model-choice:{index}"));
                let h = w
                    .window()
                    .size()
                    .to_logical(w.window().scale_factor())
                    .height;
                check(
                    menu.3 > 0.
                        && menu.3 <= 360.
                        && menu.3 <= 0.55 * h + 0.1
                        && menu.1 >= 0.
                        && menu.1 + menu.3 <= h
                        && choice.1 >= menu.1
                        && choice.1 + choice.3 <= menu.1 + menu.3,
                    &format!("G bounded model menu {menu:?} reveals choice {index} at {choice:?}"),
                );
                shot(&out, name);
                if first {
                    headless::press(Key::Escape);
                }
                true
            }),
        ));
    }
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
