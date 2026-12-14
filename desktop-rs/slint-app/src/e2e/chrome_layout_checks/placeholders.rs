//! Inspect the visible text and the innermost painted input frame. A dock
//! can have generous outer padding while its recessed editor has none.
use super::{
    AppWindow, Design, Palette, Rect, Stage, ancestors, app_now, center, check, descendant,
    element, run_stages, shot,
};
use crate::e2e::row_overlap_checks::{id_of, rect, visit};
use i_slint_core::{
    item_tree::ItemRc,
    items::{BasicBorderRectangle, BorderRectangle, ComplexText, SimpleText, TextInput},
    window::WindowInner,
};
use slint::{ComponentHandle, LogicalSize};
use std::time::Duration;

fn border_width(item: &ItemRc) -> f32 {
    item.downcast::<BasicBorderRectangle>()
        .map(|r| r.as_pin_ref().border_width())
        .or_else(|| {
            item.downcast::<BorderRectangle>()
                .map(|r| r.as_pin_ref().border_width())
        })
        .map_or(0., |width| width.get())
}

fn padding(outer: Rect, inner: Rect, stroke: f32) -> f32 {
    (inner.0 - outer.0).min(outer.0 + outer.2 - inner.0 - inner.2) - stroke
}

fn hint(editor: &ItemRc) -> Option<(String, Rect)> {
    let mut drawn = None;
    visit(editor, &mut |item| {
        if !item.is_visible() {
            return true;
        }
        let text = item
            .downcast::<SimpleText>()
            .map(|t| t.as_pin_ref().text())
            .or_else(|| {
                item.downcast::<ComplexText>()
                    .map(|t| t.as_pin_ref().text())
            });
        if let Some(words) = text.filter(|s| !s.is_empty()) {
            drawn = Some((words.to_string(), rect(item)));
        }
        false
    });
    drawn
}

pub(super) fn inspect(w: &AppWindow, out: &str, theme: &str, stacked: bool) {
    let id = format!("composer-surface:{}", app_now().active_id());
    let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let Some(surface) = descendant(&root, &id) else {
        return check(false, &format!("H missing {id}"));
    };
    let frame = rect(&surface);
    let field = descendant(&surface, "composer-editor");
    let name = format!("{theme}-{}", if stacked { "stacked" } else { "reply" });
    shot(out, &name);
    let Some(field) = field else {
        return check(false, &format!("H {name} editor missing"));
    };
    let Some((words, label)) = hint(&field) else {
        return check(
            false,
            &format!("H {name} empty composer has no visible hint"),
        );
    };
    let editor = rect(&field);
    let plus = element(w, "composer-attach").map(|e| super::rect(&e));
    if stacked {
        check(
            plus.is_some_and(|b| b.1 >= editor.1 + editor.3) && words.starts_with("Message "),
            &format!("H {name} leading action {plus:?} below editor {editor:?}"),
        );
    } else {
        check(
            plus.is_none() && words == "Reply…",
            &format!("H {name} empty workspace shows Reply… with no plus"),
        );
    }
    let design = w.global::<Design>();
    let scale = w.window().scale_factor();
    let stroke = border_width(&surface);
    if design.get_floating() && !design.get_borderless() {
        check(
            stroke > 0.,
            &format!("H {name} measured the floating frame"),
        );
    }
    let outer = padding(frame, label, stroke);
    let mut input = None;
    visit(&field, &mut |node| {
        if node.downcast::<TextInput>().is_some() {
            input = Some(rect(node));
        }
        false
    });
    // The editor reserves a vertical pad for multiline drafts. A short
    // editor can clamp the optical rise (at most 1.5px) at this boundary.
    check(
        input.is_some_and(|r| (r.0 - label.0).abs() * scale <= 1. && (r.1 - label.1).abs() <= 1.51),
        &format!("H {name} hint {label:?} and empty input {input:?} share a text origin"),
    );
    let well = ancestors(field)
        .take_while(|p| id_of(p).as_deref() != Some(id.as_str()))
        .find_map(|p| {
            let stroke = border_width(&p);
            (stroke > 0.).then(|| (rect(&p), stroke))
        });
    if design.get_tactile() && !design.get_borderless() {
        check(well.is_some(), &format!("H {name} measured recessed frame"));
    }
    let gap = well.map_or(outer, |(r, stroke)| outer.min(padding(r, label, stroke)));
    check(
        gap >= 12. - 0.01
            && label.2 > 0.
            && (label.0 - editor.0).abs() * scale <= 1.
            && (stacked || (center(editor) - center(frame)).abs() * scale <= 1.),
        &format!(
            "H {name} {words} {label:?}, editor {editor:?}, frame {frame:?}, stroke {stroke:.2}, well {well:?}, clearance {gap:.2}"
        ),
    );

    check_ink(w, out, &name, label, if stacked { editor } else { frame });
}

fn check_ink(w: &AppWindow, out: &str, name: &str, label: Rect, line: Rect) {
    let scale = w.window().scale_factor();
    let image = image::open(format!("{out}/{name}.png")).unwrap().to_rgb8();
    let ink = w.global::<Palette>().get_faint();
    let mut top = image.height();
    let mut bottom = 0;
    for y in (label.1 * scale).floor() as u32..((label.1 + label.3) * scale).ceil() as u32 {
        for x in (label.0 * scale).floor() as u32..((label.0 + label.2) * scale).ceil() as u32 {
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
    let offset = (top as f32 + bottom as f32) / (2. * scale) - center(line);
    check(
        bottom > top && offset.abs() <= 1.,
        &format!("H {name} ink {top}..{bottom}, center offset {offset:.3}"),
    );
}

fn append(stages: &mut Vec<Stage>, out: &str, theme: &'static str, stacked: bool) {
    let folder = out.to_owned();
    stages.push((
        "set placeholder theme",
        Box::new(move |app, w, _| {
            app.engine.borrow_mut().set_reading_theme(theme);
            crate::pump();
            w.set_sidebar_visible(false);
            w.set_nav_rail_visible(false);
            true
        }),
    ));
    stages.push((
        "inspect placeholder",
        Box::new(move |app, w, elapsed| {
            let expected = clarp_core::reading_theme::theme(theme)["accent"]
                .as_str()
                .and_then(crate::view::color);
            if elapsed < Duration::from_millis(300)
                || app.active_session().is_empty() == stacked
                || Some(w.global::<Palette>().get_accent()) != expected
            {
                return false;
            }
            inspect(w, &folder, theme, stacked);
            true
        }),
    ));
}

// A borderless palette still draws a hairline around ordinary fields.
// The hint and the actual editable text must start at the same position.
fn check_field(w: &AppWindow, out: &str) -> bool {
    let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let Some(input) = descendant(&root, "connection-code") else {
        return false;
    };
    let Some((field, stroke)) = ancestors(input.clone()).find_map(|item| {
        let stroke = border_width(&item);
        (stroke > 0.).then_some((item, stroke))
    }) else {
        check(false, "H pairing field missing its border");
        return true;
    };
    let Some((_, label)) = hint(&field) else {
        return false;
    };
    let frame = rect(&field);
    let gap = padding(frame, label, stroke);
    check(
        w.global::<Design>().get_borderless()
            && gap >= 11.99
            && (label.0 - rect(&input).0).abs() < 0.01
            && (center(label) - center(rect(&input))).abs() < 0.01
            && (center(label) - center(frame)).abs() <= 1.51,
        &format!("H fixed field {label:?} within {frame:?}, clearance {gap:.2}"),
    );
    shot(out, "fixed-field");
    check_ink(w, out, "fixed-field", label, frame);
    true
}

pub(crate) fn run(out: String) {
    let mut stages: Vec<Stage> = vec![(
        "prepare narrow chat",
        Box::new(|app, w, _| {
            if app.engine.borrow().connection_state() != "live" || element(w, "row:r2").is_none() {
                return false;
            }
            let app = app_now();
            for (pref, value) in [
                ("navrail", "off"),
                ("interactionmode", "standard"),
                ("reducedmotion", "on"),
            ] {
                crate::look::set_pref(&app, w, pref, value);
            }
            app.set_draft_at(&app.active_id(), "", 0);
            w.set_sidebar_visible(false);
            w.window().set_size(LogicalSize::new(172., 480.));
            true
        }),
    )];
    for theme in ["studio-dark", "teenage-tactile", "zen-light"] {
        append(&mut stages, &out, theme, true);
    }
    stages.push((
        "empty workspace",
        Box::new(|_, w, _| {
            w.window().set_size(LogicalSize::new(680., 480.));
            w.invoke_create_workspace();
            true
        }),
    ));
    for theme in clarp_core::reading_theme::themes() {
        append(&mut stages, &out, theme["id"].as_str().unwrap(), false);
    }
    stages.push((
        "open borderless input",
        Box::new(|app, w, _| {
            w.window().set_size(LogicalSize::new(980., 800.));
            app.engine.borrow_mut().set_reading_theme("zen-light");
            crate::pump();
            w.invoke_run_command("connection".into());
            true
        }),
    ));
    stages.push((
        "check ordinary field",
        Box::new(move |_, w, elapsed| {
            elapsed >= Duration::from_millis(450) && check_field(w, &out)
        }),
    ));
    run_stages(stages);
}
