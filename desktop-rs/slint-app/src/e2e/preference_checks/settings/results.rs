//! Long action paths and shortcut descriptions share a search with their row
//! names. The spoken label alone can survive even when only “…” is painted.
mod reflow;

use super::{AppWindow, Duration, Key, Model, Stage, check, current, headless, shot};
use crate::e2e::{
    app_now,
    chrome_layout_checks::{ancestors, descendant},
    gallery::{
        errorbar::{label_bounds, label_item},
        options::text_size,
        verify_theme,
    },
    row_overlap_checks::{rect, visit},
};
use beauty_compiler::geometry::{
    Box2,
    desktop::{setting_annotations, setting_result},
};
use i_slint_core::{
    item_tree::ItemRc,
    items::{ClippedImage, ComplexText, Flickable, ImageItem, SimpleText},
    window::WindowInner,
};
use slint::ComponentHandle;

fn area(item: &ItemRc) -> Box2 {
    let (x, y, width, height) = rect(item);
    Box2(x, y, width, height)
}

// Include the bounds of the repeating delegate, not just the entire list.
fn owner(label: &ItemRc) -> Option<ItemRc> {
    ancestors(label.clone())
        .take_while(|node| node.downcast::<Flickable>().is_none())
        .filter(ItemRc::is_root)
        .last()
}

// The description may end in an ellipsis. Locate the visible line by
// its source text and keep the full line height inside this delegate.
fn description(cell: &ItemRc, words: &str) -> Option<Box2> {
    let mut line = None;
    visit(cell, &mut |node| {
        if !node.is_visible() {
            return true;
        }
        let matches = node
            .downcast::<SimpleText>()
            .is_some_and(|t| t.as_pin_ref().text() == words)
            || node
                .downcast::<ComplexText>()
                .is_some_and(|t| t.as_pin_ref().text() == words);
        if matches && text_size(node, words).is_some_and(|(_, h)| area(node).3 + 1. >= h) {
            line = Some(area(node));
        }
        line.is_some()
    });
    line
}

// The arrow that ends a row opening a page or a file.
fn last_picture(cell: &ItemRc) -> Option<Box2> {
    let mut last = None;
    visit(cell, &mut |node| {
        if node.is_visible() && (node.downcast::<ImageItem>().is_some() || node.downcast::<ClippedImage>().is_some()) {
            last = Some(area(node));
        }
        false
    });
    last
}

fn inspect(w: &AppWindow, labels: &[&str], inline: bool) {
    let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let Some(list) = descendant(&tree, "settings-list") else {
        return check(false, "visible Settings results");
    };
    let (x, y, width, height) = rect(&list);
    let bounds = Box2(x, y, width, height);
    let scale = w.window().scale_factor();
    let menu = descendant(&tree, "settings-scope").map(|node| {
        let (x, y, w, h) = rect(&node);
        Box2(x, y, w, h)
    });
    let screen = w.window().size().to_logical(scale);
    check(
        Box2(0., 0., screen.width, y).shows(menu, scale),
        &format!("the scope menu {menu:?} stays above the results"),
    );
    // Beside the category rail when it fits, never wider than a readable line.
    let page = w.window().size().to_logical(scale).width - 260.;
    let expected = if descendant(&tree, "settings-categories").is_some() {
        (page - 220.).min(1040.) - 48.
    } else {
        page - 24.
    };
    check(
        (width - expected).abs() < 1.,
        &format!("results have {width}px beside the sidebar and categories, expected {expected}"),
    );
    let mut last = None;
    for &label in labels {
        let Some(row) = w.get_setting_rows().iter().find(|r| r.label == label) else {
            check(false, &format!("missing {label} search fixture"));
            continue;
        };
        // The hidden Software Update card also contains the label, in
        // another font. Measure only the text node actually on screen.
        let item = label_item(&list, label);
        let title = item.as_ref().map(area);
        let natural = item.as_ref().and_then(|node| text_size(node, label));
        let Some(cell) = item.as_ref().and_then(owner) else {
            check(
                false,
                &format!("{label} has a visible name inside its own row"),
            );
            continue;
        };
        let frame = area(&cell);
        let painted = |s: &str| label_bounds(&cell, s).map(|(x, y, w, h)| Box2(x, y, w, h));
        let scope = painted(&row.scope_label);
        let detail = painted(&row.detail);
        let note = row
            .essential
            .then(|| description(&cell, &row.description))
            .flatten();
        let chevron = (row.kind == "action").then(|| last_picture(&cell)).flatten();
        let list_width = ancestors(cell.clone()).find_map(|n| {
            n.downcast::<Flickable>()
                .map(|f| f.as_pin_ref().content_width().get())
        });
        check(
            list_width.is_some_and(|v| v <= width + 1.0),
            &format!("no lateral scrolling for {label}: {list_width:?} in {width}"),
        );
        let fits = match (title, natural, scope, detail) {
            (Some(a), Some(size), Some(b), Some(c)) => {
                bounds.shows(Some(frame), scale)
                    && setting_result(frame, a, size, b, c, inline, scale)
                    && (inline || c.1 >= a.bottom())
                    && last.is_none_or(|end: f32| end <= frame.1 + 0.51 / scale)
                    && (!row.essential || note.is_some())
                    && (row.kind != "action" || chevron.is_some())
                    && setting_annotations(frame, [a, b, c], note, chevron, scale)
            }
            _ => false,
        };
        check(
            fits,
            &format!(
                "{label} shows its complete name {natural:?} in {title:?}, scope {scope:?} and value {detail:?} with description {note:?} and chevron {chevron:?} in row {frame:?}, viewport {bounds:?}, inline required {inline}"
            ),
        );
        last = Some(frame.bottom());
    }
}

fn query(w: &AppWindow, words: &str) {
    w.invoke_focus_settings_search();
    headless::press_with(&[Key::Control], "a");
    for letter in words.chars() {
        headless::press(letter.to_string());
    }
}

pub(super) fn stages(out: String) -> Vec<Stage> {
    let mut stages: Vec<Stage> = Vec::new();
    for (name, width, scale, words) in [
        ("settings-results", 760., 100, "home"),
        ("settings-wide", 1280., 100, "home"),
        ("settings-large", 760., 150, "home"),
        ("settings-short", 760., 100, "show / hide sidebar"),
    ] {
        let out = out.clone();
        let theme = std::env::var("CLARP_CHECK_THEME").unwrap_or_else(|_| "hacker".into());
        let mut start = true;
        stages.push((
            name,
            Box::new(move |app, w, elapsed| {
                if std::mem::take(&mut start) {
                    if name == "settings-results" {
                        app.engine.borrow_mut().set_reading_theme(&theme);
                        crate::pump();
                    }
                    w.window().set_size(slint::LogicalSize::new(width, 660.));
                    crate::look::set_pref(&app_now(), w, "chromesize", &scale.to_string());
                    if w.get_settings_query() != words {
                        query(w, words);
                    }
                    return false;
                }
                if elapsed < Duration::from_millis(500) {
                    return false;
                }
                let size = w.window().size().to_logical(w.window().scale_factor());
                verify_theme(name, &theme);
                check(
                    w.get_settings_query() == words
                        && (size.width - width).abs() < 0.51
                        && (w.global::<crate::Look>().get_unit() * 100. - scale as f32).abs()
                            < 0.01,
                    &format!("Settings search {words:?} at {width}px and {scale}%"),
                );
                if name == "settings-short" {
                    inspect(w, &["Show / hide sidebar"], true);
                } else {
                    inspect(
                        w,
                        &["Export settings", "Navigate settings"],
                        name == "settings-wide",
                    );
                }
                shot(&out, name);
                true
            }),
        ));
    }
    let before = out.clone();
    stages.push((
        "select the second action in a short viewport",
        Box::new(|_, w, _| {
            w.window().set_size(slint::LogicalSize::new(1280., 272.));
            query(w, "settings");
            headless::press(Key::DownArrow);
            true
        }),
    ));
    stages.push((
        "move to Export",
        Box::new(|_, _, _| {
            headless::press(Key::DownArrow);
            true
        }),
    ));
    stages.push((
        "resize after keyboard reveal has settled",
        Box::new(move |_, w, elapsed| {
            if elapsed < Duration::from_millis(550) {
                return false;
            }
            reflow::selected(w, "pref-export", 1280., 272.);
            shot(&before, "settings-selected-wide");
            w.window().set_size(slint::LogicalSize::new(760., 272.));
            true
        }),
    ));
    for (capture, height, next_height) in [
        ("settings-selected-narrow", 272., 900.),
        ("settings-selected-tall", 900., 272.),
        ("settings-selected-short", 272., 900.),
    ] {
        let dir = out.clone();
        stages.push((
            capture,
            Box::new(move |_, w, elapsed| {
                if elapsed < Duration::from_millis(550) {
                    return false;
                }
                reflow::selected(w, "pref-export", 760., height);
                shot(&dir, capture);
                w.window()
                    .set_size(slint::LogicalSize::new(760., next_height));
                true
            }),
        ));
    }
    reflow::stages(&mut stages, &out);
    stages
}
