//! Read the painted primitives, their hit targets and the same settled
//! software frame. Checking a sibling's coordinates cannot prove ownership.
pub(super) mod icons;
mod subtitle;

use super::{
    check,
    chrome_layout_checks::{ancestors, descendant},
    gallery, native_ui_checks,
    row_overlap_checks::{id_of, rect, visit},
};
use crate::{AppWindow, Design, Look, Palette, headless};
use beauty_compiler::geometry::{
    Box2,
    desktop::{self, Surface, WorkBand},
};
use i_slint_core::{
    item_tree::ItemRc,
    items::{BasicBorderRectangle, BorderRectangle, ComplexText, SimpleText, TouchArea},
    window::WindowInner,
};
use slint::{Color, ComponentHandle};

// Sample the empty left inset against the page immediately beside it.
// A correct current index alone can leave every result visually identical.
pub(super) fn setting_tint(w: &AppWindow, frame: Box2) -> bool {
    let rgb = headless::frame_rgb();
    let scale = w.window().scale_factor();
    let px = |n: f32| (n * scale).round() as u32;
    let accent = w.global::<crate::Palette>().get_accent();
    let ink = [accent.red(), accent.green(), accent.blue()];
    let y = px(frame.1 + frame.3 / 2.);
    let Some(bg) = rgb.get_pixel_checked(px(frame.0 - 5.), y) else {
        return false;
    };
    [5., 6., 7.].into_iter().all(|dx| {
        rgb.get_pixel_checked(px(frame.0 + dx), y).is_some_and(|p| {
            let mut changed = false;
            let matches =
                p.0.into_iter()
                    .zip(bg.0)
                    .zip(ink)
                    .all(|((color, base), accent)| {
                        changed |= color.abs_diff(base) >= 6;
                        let expected = 0.84 * f32::from(base) + 0.16 * f32::from(accent);
                        (expected - f32::from(color)).abs() <= 5.
                    });
            changed && matches
        })
    })
}

// A selected parent row can show through the gutter to the right
// of the update card, leaving a second outline with different corners.
pub(super) fn update_tint(w: &AppWindow) {
    let frame = descendant(&root(w), "host-update-start").and_then(|button| {
        ancestors(button)
            .filter_map(|item| surface(&item))
            .map(|s| s.bounds)
            .find(|b| b.3 > 64.)
    });
    let Some(card) = frame else {
        return check(false, "the Update action belongs to a visible card");
    };
    let image = headless::frame_rgb();
    let scale = w.window().scale_factor();
    let px = |n: f32| (n * scale).round() as u32;
    let clear = [0.25, 0.5, 0.75].into_iter().all(|fraction| {
        let y = px(card.1 + card.3 * fraction);
        image
            .get_pixel_checked(px(card.0 - 5.), y)
            .zip(image.get_pixel_checked(px(card.right() + 3.), y))
            .is_some_and(|(a, b)| a.0.into_iter().zip(b.0).all(|(l, r)| l.abs_diff(r) <= 2))
    });
    check(
        clear && setting_tint(w, card),
        &format!("only the update card is tinted, leaving its gutter clear at {card:?}"),
    );
}

fn root(w: &AppWindow) -> ItemRc {
    ItemRc::new_root(WindowInner::from_pub(w.window()).component())
}

fn bounds(item: &ItemRc) -> Box2 {
    let (x, y, width, height) = rect(item);
    Box2(x, y, width, height)
}

fn surface(item: &ItemRc) -> Option<Surface> {
    let radius = item
        .downcast::<BasicBorderRectangle>()
        .map(|r| r.as_pin_ref().border_radius())
        .or_else(|| {
            item.downcast::<BorderRectangle>()
                .map(|r| r.as_pin_ref().border_radius())
        })?;
    Some(Surface {
        bounds: bounds(item),
        radius: radius.get(),
    })
}

fn border_paint(item: &ItemRc) -> Option<(f32, u8)> {
    if let Some(rect) = item.downcast::<BasicBorderRectangle>() {
        let rect = rect.as_pin_ref();
        return Some((rect.border_width().get(), rect.background().color().alpha()));
    }
    let rect = item.downcast::<BorderRectangle>()?;
    let rect = rect.as_pin_ref();
    Some((rect.border_width().get(), rect.background().color().alpha()))
}

// Start at the actual control, walking past generated layout and clip
// wrappers. Decorative ancestors need no accessibility nodes of their own.
fn frame_of(owner: &ItemRc, id: &str) -> Option<ItemRc> {
    ancestors(descendant(owner, id)?)
        .skip(1)
        .find(|p| surface(p).is_some())
}

fn themed(what: &str) {
    if let Ok(theme) = std::env::var("CLARP_CHECK_THEME") {
        gallery::verify_theme(what, &theme);
    }
}

/// Each corner's first painted diagonal sample is at (1 - 1/sqrt(2))r.
/// Allow for origin rounding and half-coverage at the antialiased rim.
/// A straight horizontal or vertical stroke cannot substitute for a curve.
fn outline(
    w: &AppWindow,
    name: &str,
    shape: Surface,
    ink: Color,
    paper: Color,
    outer: Option<Color>,
    joins: &[f32],
) {
    let image = headless::frame_rgb();
    let scale = w.window().scale_factor();
    let px = |v: f32| (v * scale).round() as i32;
    let b = shape.bounds;
    let (left, right, top, bottom) = (px(b.0), px(b.right()) - 1, px(b.1), px(b.bottom()) - 1);
    let rgb = |c: Color| [c.red(), c.green(), c.blue()];
    let (ink, paper, outer) = (rgb(ink), rgb(paper), outer.map(rgb));
    let lit = |x: i32, y: i32| {
        image
            .get_pixel_checked(x as u32, y as u32)
            .is_some_and(|p| desktop::stroke_pixel(p.0, ink, paper, outer))
    };
    let arc = shape.arc() * scale;
    let expected = (1. - std::f32::consts::FRAC_1_SQRT_2) * arc;
    let corners = [
        (left, top, 1, 1),
        (right, top, -1, 1),
        (left, bottom, 1, -1),
        (right, bottom, -1, -1),
    ]
    .map(|(x, y, sx, sy)| {
        (0..=(expected.ceil() as i32 + 2)).find(|&step| {
            let (u, v) = (x + sx * step, y + sy * step);
            lit(u, v) || lit(u + sx, v) || lit(u, v + sy)
        })
    });
    check(
        corners
            .iter()
            .all(|n| n.is_some_and(|n| (n as f32 - expected).abs() <= 1.55)),
        &format!(
            "{name} four painted arcs {corners:?} at diagonal {expected:.2}px, radius {arc:.2}px"
        ),
    );
    let misses = shape.breaks(scale, lit);
    check(
        misses
            .as_ref()
            .is_some_and(|m| m.disconnected == [false; 4] && m.edges == [0; 4]),
        &format!("{name} continuous arcs and edges, missed samples {misses:?}"),
    );
    for &y in joins {
        let width = right - left - 8;
        let stroke = (px(y) - 1..=px(y) + 1)
            .map(|v| (left + 4..right - 4).filter(|&x| lit(x, v)).count())
            .max()
            .unwrap_or_default();
        check(
            width > 0 && 3 * stroke < width as usize,
            &format!("{name} no cross-stroke at {y:.2}, peak {stroke}/{width}"),
        );
    }
}

pub(super) fn attribution(w: &AppWindow) {
    let tree = root(w);
    let scale = w.window().scale_factor();
    let Some(panel) = descendant(&tree, "settings-attribution") else {
        return check(false, "missing attribution on the Client & File settings page");
    };
    let inside = bounds(&panel).pad(-4.);
    let mut labels = Vec::new();
    visit(&panel, &mut |item| {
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
        if let Some(text) = text {
            let area = gallery::errorbar::label_bounds(&panel, &text)
                .map(|(x, y, width, height)| Box2(x, y, width, height));
            check(
                inside.shows(area, scale),
                &format!("attribution text {area:?} fits {inside:?}"),
            );
            labels.push(text);
        }
        false
    });
    check(
        labels.len() >= 3 && labels.iter().any(|t| t.contains("\nhttps://")),
        "the version and link remain visible with both attribution labels",
    );
}

pub(super) fn scope(w: &AppWindow, expected: &str) {
    themed("scope tabs");
    let tree = root(w);
    let Some(frame) = frame_of(&tree, "settings-this-computer") else {
        return check(false, "missing Settings scope frame");
    };
    let tab = |id| descendant(&frame, id).and_then(|t| surface(&t));
    let (Some(track), Some(client), Some(host)) = (
        surface(&frame),
        tab("settings-this-computer"),
        tab("settings-connected-host"),
    ) else {
        return check(false, "the two painted tabs belong to the scope frame");
    };
    let scale = w.window().scale_factor();
    check(
        w.get_settings_scope() == expected && desktop::scope_tabs(track, [client, host], scale),
        &format!(
            "concentric {expected} tabs at {scale}x: {track:?} {client:?} {host:?}"
        ),
    );
    let palette = w.global::<Palette>();
    outline(
        w,
        "scope track",
        track,
        palette.get_border(),
        palette.get_sunken(),
        None,
        &[],
    );
    let chosen = if expected == "client" { client } else { host };
    outline(
        w,
        "selected tab",
        chosen,
        palette.get_accent(),
        palette.get_sunken(),
        Some(palette.get_border()),
        &[],
    );
}

pub(super) fn chat_clearance(w: &AppWindow, outer: Box2, label: &str) -> f32 {
    check_track(w, &root(w), outer, label)
}

// Return the right edge available for content, reserving the track
// even if its thumb is currently hidden.
fn check_track(w: &AppWindow, tree: &ItemRc, outer: Box2, label: &str) -> f32 {
    let pane_id = super::app_now().active_id();
    let id = format!("chat:{pane_id}");
    let Some(chat) = descendant(tree, &id) else {
        check(false, "missing transcript viewport");
        return 0.;
    };
    let mut viewport = bounds(&chat);
    // The Find bar uses the top of the chat. Its list and scrollbar
    // still share the bottom edge and the actual drawn list height.
    let find = w.global::<crate::FindBridge>();
    if find.get_open() && find.get_pane() == pane_id {
        let Some((_, _, height)) = crate::scroll_journal::last_view(pane_id.as_str()) else {
            check(false, "missing Find viewport report");
            return 0.;
        };
        check(
            height > 0. && height < viewport.3,
            "Find reserves space above the scrollable list",
        );
        viewport.1 = viewport.bottom() - height;
        viewport.3 = height;
    }
    let look = w.global::<Look>();
    let track = if look.get_scrollbar() == "never" {
        0.
    } else {
        (2. * look.get_scrollbar_width() + 8.)
            .max(14.)
            .min((viewport.2 - 80.).max(14.))
    };
    // The visual thumb can be smaller than the input region that
    // intercepted the click. Inspect the full-height right-edge touch area.
    let mut hit: f32 = 0.;
    visit(&chat, &mut |item| {
        if !item.is_visible() {
            return true;
        }
        if item
            .downcast::<TouchArea>()
            .is_some_and(|t| t.as_pin_ref().enabled())
        {
            let target = bounds(item);
            if target.2 < viewport.2 / 2.
                && (target.right() - viewport.right()).abs() < 0.5
                && (target.1 - viewport.1).abs() < 0.5
                && (target.3 - viewport.3).abs() < 0.5
            {
                hit = hit.max(target.2);
            }
        }
        false
    });
    // Auto visibility is based on measured height. An end-position
    // report can still describe the preceding list estimate.
    use slint::Model;
    let pane = super::view();
    let total = if pane.before.row_count() > 1 {
        pane.before.row_data(pane.before.row_count() - 1)
    } else {
        crate::scroll_journal::last_view(pane.id.as_str()).map(|(_, total, _)| total)
    };
    let visible = look.get_scrollbar() == "always"
        || (look.get_scrollbar() != "never" && total.is_some_and(|h| h > viewport.3 + 1.));
    let expected = if visible { track } else { 0. };
    check(
        (hit - expected).abs() < 0.5,
        &format!(
            "{label} scrollbar hit width {hit}, reserved {track}, total {total:?}, expected visible {visible}"
        ),
    );
    check(
        desktop::work_clearance(viewport, outer, track, w.window().scale_factor()),
        &format!("{label} clears the {track}px scrollbar track: {outer:?} in {viewport:?}"),
    );
    viewport.right() - track
}

pub(super) fn icon_ink(w: &AppWindow, button: Box2, color: Color) -> usize {
    icon_mask(w, button, color, false).len()
}

pub(super) fn icon_mask(
    w: &AppWindow,
    button: Box2,
    color: Color,
    thin_strokes: bool,
) -> Vec<(u32, u32)> {
    let frame = headless::frame_rgb();
    let scale = w.window().scale_factor();
    let area = button.pad(-button.2 * 0.2);
    let px = |n: f32| (n * scale).round() as u32;
    let ink = [color.red(), color.green(), color.blue()];
    // At 1× the terminal chevron has a single nearly opaque pixel.
    // Include half-covered strokes against the adjacent flat surface
    // when comparing that shape. Active icons still require solid ink.
    let paper = frame.get_pixel_checked(px(area.0), px(area.1)).map(|p| p.0);
    (px(area.1)..px(area.bottom()))
        .flat_map(|y| (px(area.0)..px(area.right())).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            frame.get_pixel_checked(x, y).is_some_and(|p| {
                if thin_strokes {
                    paper.is_some_and(|bg| beauty_compiler::geometry::status_ink(p.0, bg, ink))
                } else {
                    p.0.into_iter().zip(ink).all(|(a, b)| a.abs_diff(b) <= 36)
                }
            })
        })
        .collect()
}

/// The same prompt can also be mounted in the other pane. Compare the
/// tooltip to the button and message in the pane that received the hover.
pub(super) fn prompt_hint(w: &AppWindow, name: &str) {
    let tree = root(w);
    let id = format!("chat:{}", super::app_now().active_id());
    let Some(chat) = descendant(&tree, &id) else {
        return check(false, "the active chat is visible");
    };
    let Some(tip) = descendant(&tree, "tooltip-overlay") else {
        return check(false, &format!("{name} Copy shows its tooltip"));
    };
    let words = tip.accessible_string_property(
        i_slint_core::accessibility::AccessibleStringProperty::Label,
    );
    let hint = bounds(&tip);
    let row = descendant(&chat, "row:r1").as_ref().map(bounds);
    let copy = descendant(&chat, "msg-copy:r1").as_ref().map(bounds);
    check(
        tip.is_visible()
            && words.as_deref() == Some("Copy message")
            && hint.2 > 0.
            && hint.3 > 0.
            && row.is_some_and(|r| hint.separates(r, 2.))
            && copy.is_some_and(|b| hint.separates(b, 2.)),
        &format!("{name} Copy tooltip {hint:?} clears message {row:?} and target {copy:?}"),
    );
}

// The same message can be mounted in both halves of a split.
fn reply_row(w: &AppWindow, pane: &str, id: &str) -> Option<ItemRc> {
    let chat = descendant(&root(w), &format!("chat:{pane}"))?;
    descendant(&chat, &format!("row:{id}"))
}

pub(super) fn reply_pill(w: &AppWindow, pane: &str, id: &str) -> Option<Box2> {
    let tree = root(w);
    let row = reply_row(w, pane, id)?;
    let pill = bounds(&frame_of(&row, &format!("msg-copy:{id}"))?);
    check_track(w, &tree, pill, &format!("reply actions {id}"));
    Some(pill)
}

// The first paragraph can wrap independently of the full-width code below it.
pub(super) fn code_reply_clearance(w: &AppWindow, pane: &str, id: &str, opening: &str) {
    use i_slint_core::items::TextInput;
    let Some(pill) = reply_pill(w, pane, id) else {
        check(false, "missing code reply actions");
        return;
    };
    let mut paragraph = None;
    if let Some(row) = reply_row(w, pane, id) {
        visit(&row, &mut |item| {
            if item.is_visible()
                && item.downcast::<TextInput>().is_some_and(|t| t.as_pin_ref().text() == opening)
            {
                paragraph = Some(bounds(item));
            }
            paragraph.is_some()
        });
    }
    check(
        paragraph.is_some_and(|p| p.2 > 0. && p.3 > 0. && pill.separates(p, 2.)),
        &format!("reply actions {pill:?} clear opening prose {paragraph:?}"),
    );
}

// The fixture merges four paragraphs for drag selection. Do not reserve
// the entire action column through every line of the combined input.
pub(super) fn long_reply_clearance(w: &AppWindow, pane: &str, id: &str) {
    use i_slint_core::items::TextInput;
    let Some(pill) = reply_pill(w, pane, id) else {
        check(false, "missing long reply controls");
        return;
    };
    let Some(row) = reply_row(w, pane, id) else {
        check(false, "missing long reply row");
        return;
    };
    let frame = bounds(&row);
    let mut prose = None;
    visit(&row, &mut |item| {
        if let Some(input) = item.downcast::<TextInput>()
            && item.is_visible()
            && input.as_pin_ref().text().contains("The build is green.")
            && input.as_pin_ref().text().contains("The package is ready to review.")
        {
            prose = Some(bounds(item));
        }
        prose.is_some()
    });
    check(
        prose.is_some_and(|p| {
            p.2 > 0. && p.3 > 0. && p.1 >= pill.bottom() + 2.
                && ((p.0 - frame.0) - (frame.right() - p.right())).abs() <= 1.
        }),
        &format!("long reply {prose:?} uses both margins of {frame:?} below {pill:?}"),
    );
}

// An open reply keeps the action pill pinned. Its work steps show
// Copy on hover, in a slot whose size must not depend on the pointer.
fn work_prose(row: &ItemRc, id: &str, pill: Box2) {
    use i_slint_core::items::{StyledTextItem, TextInput};
    let mut text = Vec::new();
    visit(row, &mut |item| {
        if item.is_visible()
            && (item.downcast::<TextInput>().is_some()
                || item.downcast::<StyledTextItem>().is_some())
        {
            text.push(bounds(item));
        }
        false
    });
    check(
        pill.2 > 0.
            && pill.3 > 0.
            && !text.is_empty()
            && text
                .iter()
                .all(|t| t.2 > 0. && t.3 > 0. && pill.separates(*t, 2.)),
        &format!("work actions {pill:?} clear prose {text:?} in {id}"),
    );
    let frame = bounds(row);
    if pill.0 >= frame.right() && matches!(id, "f-0" | "f-1") {
        // Both fixture replies have symmetric prose insets. A second
        // reservation inside the bubble would narrow every line.
        check(
            text.iter()
                .all(|t| ((t.0 - frame.0) - (frame.right() - t.right())).abs() <= 0.51),
            &format!("external work actions preserve equal prose insets in {id} at {frame:?}"),
        );
    }
}

pub(super) fn actions(w: &AppWindow, id: &str, label: &str, long_reply: bool) {
    themed("reply actions");
    let pick = |owner: &ItemRc, key: &str| descendant(owner, &format!("{key}:{id}"));
    let tree = root(w);
    let Some(row) = pick(&tree, "row") else {
        return check(false, "missing reply");
    };
    let Some(panel) = frame_of(&row, &format!("msg-copy:{id}")) else {
        return check(false, "missing reply pill");
    };
    let Some(pill) = surface(&panel) else {
        return check(false, "missing rounded reply frame");
    };
    let scale = w.window().scale_factor();
    let edge = check_track(w, &tree, pill.bounds, &format!("reply actions {id}"));
    if label == "Hide work" {
        // Decide from the row and available gutter, independently of
        // the placement chosen by the pill. Allow 4px for the hover
        // bridge and 2px of clearance before the track.
        let end = bounds(&row).right();
        let zoom = w.global::<Palette>().get_body_size() * w.global::<Look>().get_zoom() / 15.;
        let column = 24. * zoom + 2. * (w.global::<Design>().get_stroke() + 2.);
        if edge - end >= column + 6. {
            check(
                pill.bounds.0 >= end + 4. - 0.51 / scale
                    && (pill.bounds.2 - column).abs() * scale <= 0.51,
                &format!("{id} uses a {column}px action column in the free gutter {end}..{edge}"),
            );
        }
        work_prose(&row, id, pill.bounds);
    }
    let work_id = format!("work:{id}");
    let mut count = 0;
    visit(&row, &mut |item| {
        if id_of(item).as_deref() == Some(&work_id) && item.is_visible() {
            count += 1;
        }
        false
    });
    let active = native_ui_checks::element(&work_id).is_some_and(|e| {
        e.accessible_label().as_deref() == Some(label) && e.computed_opacity() > 0.
    });
    check(
        count == 1 && active,
        &format!("one visible {label} for {id}, found {count}"),
    );
    let mut buttons = Vec::new();
    for key in ["msg-copy", "msg-panel", "msg-save-artifact", "work"] {
        let Some(item) = pick(&row, key) else {
            if long_reply || matches!(key, "msg-copy" | "work") {
                check(false, &format!("missing {key} on {id}"));
            }
            continue;
        };
        let Some(button) = surface(&item) else {
            return check(false, &format!("missing {key} shape"));
        };
        icons::check_image(&item, &format!("{key}:{id}"), scale);
        let mut targets = vec![];
        visit(&item, &mut |child| {
            if let Some(touch) = child.downcast::<TouchArea>()
                && touch.as_pin_ref().enabled()
            {
                targets.push(bounds(child));
            }
            false
        });
        if key == "work" {
            let color = if label == "Hide work" {
                w.global::<Palette>().get_accent()
            } else {
                w.global::<Palette>().get_muted()
            };
            let lit = icon_ink(w, button.bounds, color);
            check(
                lit >= 4,
                &format!("{label} wrench on {id} paints {lit} interior ink pixels"),
            );
        }
        let clearance = pill.clearance(button) * scale;
        // Mapping through different item trees can accumulate fractions
        // of a pixel. Compare all four edges at physical resolution.
        let same_target = matches!(&targets[..], [hit] if {
            let b = button.bounds;
            [hit.0 - b.0, hit.1 - b.1, hit.right() - b.right(), hit.bottom() - b.bottom()]
                .into_iter().all(|delta| delta.abs() * scale < 0.01)
        });
        check(
            pick(&panel, key).as_ref() == Some(&item) && same_target && clearance > 0.,
            &format!(
                "{id} {key} inside action pill by {clearance:.2}px, hit {targets:?}, shape {button:?}"
            ),
        );
        buttons.push(button);
    }
    check(
        desktop::reply_actions(bounds(&row), pill, &buttons, scale),
        &format!(
            "{id} action pill {pill:?} contains {} aligned buttons inside {:?}",
            buttons.len(),
            bounds(&row)
        ),
    );
}

fn live_clock(row: &ItemRc, meta: &str) {
    if meta.is_empty() {
        return;
    }
    let label = gallery::errorbar::label_bounds(row, meta);
    check(
        label.is_some(),
        &format!("the full live clock {meta} fits its row {label:?}"),
    );
}

/// Measure the `LiveItem` itself, without the transcript gap or any work band.
pub(super) fn running_header(w: &AppWindow, row: &crate::MessageRow, selected: bool) {
    use i_slint_core::accessibility::AccessibleStringProperty as Property;
    let label = if row.live.meta.is_empty() {
        row.live.title.to_string()
    } else {
        format!("{} {}", row.live.title, row.live.meta)
    };
    // The same chat can appear twice. The paint check uses the active
    // pane's model, so its Text must come from that pane as well.
    let pane = super::app_now().active_id();
    let mut panel = None;
    if let Some(chat) = descendant(&root(w), &format!("chat:{pane}"))
        && let Some(parent) = descendant(&chat, &format!("row:{}", row.id))
    {
        if selected {
            let key = gallery::errorbar::label_bounds(&parent, "O");
            let clock = gallery::errorbar::label_bounds(&parent, &row.live.meta);
            check(
                key.zip(clock)
                    .is_some_and(|(k, c)| k.0 >= c.0 + c.2 + 1. || k.1 >= c.1 + c.3 + 1.),
                &format!("shortcut {key:?} clears the clock {clock:?}"),
            );
        }
        live_clock(&parent, &row.live.meta);
        visit(&parent, &mut |item| {
            if item.accessible_string_property(Property::Label).as_deref() == Some(label.as_str())
                && let Some((width, fill_alpha)) = border_paint(item)
            {
                panel = Some((item.clone(), width, fill_alpha));
            }
            panel.is_some()
        });
    }
    let Some((item, stroke, fill_alpha)) = panel else {
        return check(false, &format!("missing painted running header {label}"));
    };
    let rect = bounds(&item);
    if selected && std::env::var("CLARP_TEST_WORK_ROLLOVER").as_deref() == Ok("10") {
        check(
            (rect.2 - 58.).abs() <= 1.,
            &format!("ten-hour clock uses a 58px header {rect:?}"),
        );
    }
    let look = w.global::<Look>();
    let zoom = w.global::<Palette>().get_body_size() * look.get_zoom() / 15.;
    let design = w.global::<Design>();
    let log = design.get_log();
    let mut expected = 32.;
    if rect.2 < 200. * zoom && !row.live.meta.is_empty() {
        expected += 21.;
        // The room reserved for hours must be independent of the actual tick.
        let tiny = rect.2 < 96. * zoom;
        let pads = if tiny {
            (rect.2 - 50.).clamp(4., 12.)
        } else if log {
            4. * zoom
        } else {
            18. * zoom
        };
        let em = if tiny {
            (12. * zoom).min(12.)
        } else {
            12. * zoom
        };
        if row.live.expandable && rect.2 - pads < 5. * em + 34. {
            expected += 21.;
        }
    }
    if !row.live.secondary.is_empty() {
        expected += 21.;
    }
    let borderless = design.get_borderless();
    let want_border = selected || (!borderless && !log);
    check(
        (rect.3 - expected * zoom).abs() <= 1.,
        &format!("running header {label} at {zoom:.3}x fits {expected} units {rect:?}"),
    );
    check(
        stroke == if want_border { 1. } else { 0. },
        &format!(
            "running header {label} selected={selected} borderless={borderless} log={log} stroke={stroke}"
        ),
    );
    if log {
        check(
            fill_alpha == 0 && surface(&item).is_some_and(|s| s.radius == 0.),
            &format!("log header {label} has square corners and transparent fill"),
        );
    }
    running_paint(w, &item, &label, selected, row);
}

fn running_paint(
    w: &AppWindow,
    panel: &ItemRc,
    label: &str,
    selected: bool,
    row: &crate::MessageRow,
) {
    let frame = headless::frame_rgb();
    let scale = w.window().scale_factor();
    let sample = |x: i32, y: i32| frame.get_pixel_checked(x as u32, y as u32).map(|p| p.0);
    let design = w.global::<Design>();
    let palette = w.global::<Palette>();
    let accent = palette.get_accent();
    let rgba = |c: Color, alpha| [c.red(), c.green(), c.blue(), alpha];
    let expected = if selected {
        Some(rgba(accent, 255))
    } else if design.get_borderless() || design.get_log() {
        None
    } else if design.get_sheet() {
        let rule = palette.get_rule();
        Some(rgba(rule, rule.alpha()))
    } else {
        // The running accordion uses 28% accent over its quiet surface.
        Some(rgba(accent, 71))
    };
    let area = bounds(panel);
    let edges = desktop::live_edges(area, scale, expected, sample);
    if design.get_log() && !selected {
        check(
            edges == Some([100, 100]),
            &format!(
                "log header {label} has zero border pixels along the sampled edges: {edges:?}"
            ),
        );
    } else {
        check(
            edges.is_some_and(|[top, bottom]| top >= 80 && bottom >= 80),
            &format!("live edges match {expected:?} at top and bottom (%) {edges:?}"),
        );
    }
    if !row.live.secondary.is_empty() {
        subtitle::verify(w, panel, row, &frame);
    }
}

pub(super) fn activity_summary(w: &AppWindow, id: &str) {
    use i_slint_core::items::{ClippedImage, ImageItem};
    let Some(chip) = descendant(&root(w), &format!("activity-summary:{id}")) else {
        return check(false, "missing activity summary");
    };
    let shell = bounds(&chip);
    let mut icons = vec![];
    let mut label = None;
    visit(&chip, &mut |item| {
        if !item.is_visible() {
            return true;
        }
        if item.downcast::<ClippedImage>().is_some() || item.downcast::<ImageItem>().is_some() {
            icons.push(bounds(item));
        }
        if item.downcast::<SimpleText>().is_some() || item.downcast::<ComplexText>().is_some() {
            label = Some(bounds(item));
        }
        false
    });
    check(
        label.zip(icons.last()).is_some_and(|(text, arrow)| {
            shell
                .pad(-2.)
                .shows(Some(*arrow), w.window().scale_factor())
                && text.2 >= 22.
                && text.0 >= shell.0 + 2.
                && arrow.0 >= text.right() + 1.
        }),
        &format!("activity label {label:?} and chevron {icons:?} fit {shell:?}"),
    );
}

pub(super) fn work(w: &AppWindow, ids: &[&str]) -> Result<Surface, String> {
    let tree = root(w);
    let design = w.global::<Design>();
    let log = design.get_log();
    let mut bands = vec![];
    for id in ids {
        let row =
            descendant(&tree, &format!("row:{id}")).ok_or_else(|| format!("missing row {id}"))?;
        if let Some(data) = super::conversation_checks::row(id)
            && data.author == "live"
        {
            live_clock(&row, &data.live.meta);
        }
        if matches!(*id, "w-0" | "w-1") {
            let pill = frame_of(&row, &format!("msg-copy:{id}"))
                .ok_or_else(|| format!("missing Copy pill for {id}"))?;
            work_prose(&row, id, bounds(&pill));
        }
        let clip = descendant(&row, &format!("work-box:{id}"))
            .ok_or_else(|| format!("missing band {id}"))?;
        let mut paint = None;
        visit(&clip, &mut |item| {
            if item != &clip
                && let Some(shape) = surface(item)
            {
                paint = Some((shape, border_paint(item)));
            }
            paint.is_some()
        });
        let (paint, border) = paint.ok_or_else(|| format!("missing work surface {id}"))?;
        if log && !(paint.radius == 0. && border == Some((0., 0))) {
            return Err(format!(
                "log work band {id} paints a card: {paint:?} {border:?}"
            ));
        }
        bands.push(WorkBand {
            clip: bounds(&clip),
            paint,
            row: bounds(&row),
        });
    }
    let palette = w.global::<Palette>();
    let scale = w.window().scale_factor();
    let zoom = palette.get_body_size() * w.global::<Look>().get_zoom() / 15.;
    let r = if log {
        0.
    } else {
        design.get_control().max(8.) * zoom
    };
    if !desktop::expanded_work(&bands, r, scale) {
        return Err(format!(
            "work corners and open joins at {scale}x, card radius {r}: {bands:?}"
        ));
    }
    let first = bands[0];
    let mut outer = first.clip;
    outer.3 = bands.last().unwrap().clip.bottom() - outer.1;
    check_track(w, &tree, outer, &format!("work {ids:?}"));
    let shape = Surface {
        bounds: outer,
        radius: first.paint.radius,
    };
    let joins: Vec<_> = bands.iter().skip(1).map(|b| b.clip.1).collect();
    check(
        true,
        &format!("expanded work {ids:?} at {scale}x {shape:?} joins {joins:?}"),
    );
    if log {
        return Ok(shape);
    }
    // Skia antialiases each clip independently. Both ends of a join must
    // share an integer device coordinate even when the software frame looks clear.
    for pair in bands.windows(2) {
        let end = pair[0].clip.bottom() * scale;
        let start = pair[1].clip.1 * scale;
        check(
            (end - start).abs() < 0.01 && (start - start.round()).abs() < 0.01,
            &format!("expanded work bands meet on a device pixel: {end:.3} and {start:.3}"),
        );
    }
    if !design.get_borderless() {
        outline(
            w,
            "expanded work",
            shape,
            palette.get_border(),
            palette.get_window(),
            None,
            &joins,
        );
    } else if design.get_surface_opacity() == 1. {
        // Tonal panels have no stroke to sample at the joins.
        outline(
            w,
            "work fill",
            shape,
            palette.get_raised(),
            palette.get_window(),
            None,
            &[],
        );
    }
    Ok(shape)
}

/// Exercise both ways to switch scopes without
/// depending on what settings happen to be listed below the switch.
pub(super) fn settings_scopes(out: String) {
    use super::{Stage, run_stages, shot};
    use slint::platform::Key;
    use std::time::Duration;
    let mut stages: Vec<Stage> = vec![];
    let settle = Duration::from_millis(500);
    stages.push((
        "prepare Settings",
        Box::new(move |app, w, _| {
            if w.get_surface() != "chats" || app.engine.borrow().connection_state() != "live" {
                return false;
            }
            if let Ok(theme) = std::env::var("CLARP_CHECK_THEME") {
                app.engine.borrow_mut().set_reading_theme(&theme);
                crate::pump();
            }
            true
        }),
    ));
    stages.push((
        "open Settings",
        Box::new(move |_, _, elapsed| {
            if elapsed < settle {
                return false;
            }
            headless::press_with(&[Key::Control], ",");
            true
        }),
    ));
    for (expected, click, key) in [
        ("client", Some("settings-connected-host"), ""),
        ("host", Some("settings-this-computer"), ""),
        ("client", None, "2"),
        ("host", None, "1"),
        ("client", None, ""),
    ] {
        let folder = out.clone();
        let mut ready = None;
        stages.push((
            "settings scope changes",
            Box::new(move |_, w, elapsed| {
                if !w.get_settings_focused() || w.get_settings_scope() != expected {
                    ready = None;
                    return false;
                }
                // A slow paint may consume the stage timer before the new
                // tab has even started its transition.
                let frame = headless::frames_drawn();
                let (start, first) = *ready.get_or_insert((elapsed, frame));
                if elapsed - start < settle || frame < first + 2 {
                    return false;
                }
                scope(w, expected);
                if let Some(id) = click {
                    shot(&folder, &format!("scope-{expected}"));
                    check(
                        native_ui_checks::click(id),
                        &format!("pointer selects {id}"),
                    );
                } else if !key.is_empty() {
                    headless::press(key);
                } else {
                    shot(&folder, "scope-client-return");
                    headless::press(Key::Escape);
                }
                true
            }),
        ));
    }
    run_stages(stages);
}
