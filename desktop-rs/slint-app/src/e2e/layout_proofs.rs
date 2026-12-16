//! Read the painted primitives, their hit targets and the same settled
//! software frame. Checking a sibling's coordinates cannot prove ownership.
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

fn attribution(tree: &ItemRc, scale: f32) {
    let Some(panel) = descendant(tree, "settings-attribution") else {
        return check(false, "missing attribution on the Keyboard settings page");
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
    let keyboard = w.global::<Look>().get_keyboard_focus();
    if keyboard && expected == "client" {
        attribution(&tree, scale);
        keyboard_row(w, &tree);
    }
    check(
        w.get_settings_scope() == expected && desktop::scope_tabs(track, [client, host], scale),
        &format!(
            "concentric {expected} tabs at {scale}x keyboard={keyboard}: {track:?} {client:?} {host:?}"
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

fn keyboard_row(w: &AppWindow, tree: &ItemRc) {
    use i_slint_backend_testing::{AccessibleRole, ElementQuery};
    use slint::Model;
    let Some(row) = w
        .get_setting_rows()
        .iter()
        .find(|row| row.id == "timestamps")
    else {
        return check(false, "the keyboard settings include timestamps");
    };
    let Some(list) = descendant(tree, "settings-list") else {
        return check(false, "settings have a list");
    };
    let view = bounds(&list);
    let Some(cell) = descendant(&list, "setting-label:timestamps").and_then(|label| {
        ancestors(label)
            .take_while(|node| node.downcast::<i_slint_core::items::Flickable>().is_none())
            .filter(ItemRc::is_root)
            .last()
    }) else {
        return check(false, "timestamps have a visible row");
    };
    let frame = bounds(&cell);
    let area =
        |s: &str| gallery::errorbar::label_bounds(&cell, s).map(|(x, y, a, b)| Box2(x, y, a, b));
    let title = area(&row.label);
    let key = area(&row.key);
    let switch = ElementQuery::from_root(w)
        .match_predicate(move |item| {
            item.accessible_role() == Some(AccessibleRole::Switch)
                && item.accessible_label().as_deref() == Some(row.label.as_str())
        })
        .find_first()
        .map(|item| {
            let (x, y, width, height) = super::rect(&item);
            Box2(x, y, width, height)
        });
    let scale = w.window().scale_factor();
    check(
        view.shows(Some(frame), scale)
            && [title, key, switch]
                .into_iter()
                .all(|b| frame.shows(b, scale))
            && title.zip(key).zip(switch).is_some_and(|((a, b), c)| {
                a.separates(b, 1.5) && a.separates(c, 1.5) && b.separates(c, 1.5)
            }),
        &format!(
            "keyboard title {title:?}, preference key {key:?} and switch {switch:?} fit inside {view:?}"
        ),
    );
}

pub(super) fn actions(w: &AppWindow, id: &str, label: &str, long_reply: bool) {
    themed("reply actions");
    let pick = |owner: &ItemRc, key: &str| descendant(owner, &format!("{key}:{id}"));
    let Some(row) = pick(&root(w), "row") else {
        return check(false, "missing reply");
    };
    let Some(panel) = frame_of(&row, &format!("msg-copy:{id}")) else {
        return check(false, "missing reply pill");
    };
    let Some(pill) = surface(&panel) else {
        return check(false, "missing rounded reply frame");
    };
    let scale = w.window().scale_factor();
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
            let frame = headless::frame_rgb();
            let area = button.bounds.pad(-button.bounds.2 * 0.2);
            let color = if label == "Hide work" {
                w.global::<Palette>().get_accent()
            } else {
                w.global::<Palette>().get_muted()
            };
            let px = |n: f32| (n * scale).round() as u32;
            let ink = [color.red(), color.green(), color.blue()];
            let lit = (px(area.1)..px(area.bottom()))
                .flat_map(|y| (px(area.0)..px(area.right())).map(move |x| (x, y)))
                .filter(|&(x, y)| {
                    frame
                        .get_pixel_checked(x, y)
                        .is_some_and(|p| p.0.into_iter().zip(ink).all(|(a, b)| a.abs_diff(b) <= 36))
                })
                .count();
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

/// Measure the `LiveItem` itself, without the transcript gap or any work band.
pub(super) fn running_header(w: &AppWindow, row: &crate::MessageRow, selected: bool) {
    use i_slint_core::accessibility::AccessibleStringProperty as Property;
    let label = format!("{} {}", row.live.title, row.live.meta);
    let mut panel = None;
    if let Some(parent) = descendant(&root(w), &format!("row:{}", row.id)) {
        visit(&parent, &mut |item| {
            if item.accessible_string_property(Property::Label).as_deref() == Some(label.as_str()) {
                let width = item
                    .downcast::<BasicBorderRectangle>()
                    .map(|r| r.as_pin_ref().border_width())
                    .or_else(|| {
                        item.downcast::<BorderRectangle>()
                            .map(|r| r.as_pin_ref().border_width())
                    });
                if let Some(width) = width {
                    panel = Some((bounds(item), width.get()));
                }
            }
            panel.is_some()
        });
    }
    let Some((rect, stroke)) = panel else {
        return check(false, &format!("missing painted running header {label}"));
    };
    let look = w.global::<Look>();
    let zoom = w.global::<Palette>().get_body_size() * look.get_zoom() / 15.;
    let compact = look.get_keyboard_focus();
    let mut expected = if compact { 24. } else { 32. };
    if !row.live.secondary.is_empty() {
        expected += if compact { 19. } else { 21. };
    }
    let borderless = w.global::<Design>().get_borderless();
    let want_border = selected || (!borderless && !compact);
    check(
        (rect.3 - expected * zoom).abs() <= 1.,
        &format!("running header {label} at {zoom:.3}x fits {expected} units {rect:?}"),
    );
    check(
        stroke == if want_border { 1. } else { 0. },
        &format!(
            "running header {label} selected={selected} borderless={borderless} stroke={stroke}"
        ),
    );
}

pub(super) fn work(w: &AppWindow, ids: &[&str]) -> Result<(), String> {
    let tree = root(w);
    let mut bands = vec![];
    for id in ids {
        let row =
            descendant(&tree, &format!("row:{id}")).ok_or_else(|| format!("missing row {id}"))?;
        let clip = descendant(&row, &format!("work-box:{id}"))
            .ok_or_else(|| format!("missing band {id}"))?;
        let mut paint = None;
        visit(&clip, &mut |item| {
            if item != &clip && paint.is_none() {
                paint = surface(item);
            }
            paint.is_some()
        });
        let paint = paint.ok_or_else(|| format!("missing work surface {id}"))?;
        bands.push(WorkBand {
            clip: bounds(&clip),
            paint,
            row: bounds(&row),
        });
    }
    let design = w.global::<Design>();
    let palette = w.global::<Palette>();
    let scale = w.window().scale_factor();
    let zoom = palette.get_body_size() * w.global::<Look>().get_zoom() / 15.;
    let r = design.get_control().max(8.) * zoom;
    if !desktop::expanded_work(&bands, r, scale) {
        return Err(format!(
            "work arcs and open joins at {scale}x, expected radius {r} plus inset: {bands:?}"
        ));
    }
    let first = bands[0];
    let mut outer = first.clip;
    outer.3 = bands.last().unwrap().clip.bottom() - outer.1;
    let shape = Surface {
        bounds: outer,
        radius: first.paint.radius,
    };
    let joins: Vec<_> = bands.iter().skip(1).map(|b| b.clip.1).collect();
    check(
        true,
        &format!("expanded work {ids:?} at {scale}x {shape:?} joins {joins:?}"),
    );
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
    Ok(())
}

/// Exercise both ways to switch scopes in each interaction mode without
/// depending on what settings happen to be listed below the switch.
pub(super) fn settings_scopes(out: String) {
    use super::{Stage, app_now, run_stages, shot};
    use slint::platform::Key;
    use std::time::Duration;
    let mut stages: Vec<Stage> = vec![];
    let settle = Duration::from_millis(500);
    for (keyboard, mode) in [(false, "standard"), (true, "keyboard")] {
        stages.push((
            "switch interaction mode",
            Box::new(move |app, w, _| {
                if w.get_surface() != "chats" || app.engine.borrow().connection_state() != "live" {
                    return false;
                }
                crate::look::set_pref(&app_now(), w, "interactionmode", mode);
                // The Standard default has no stored override. Apply the
                // requested preset after switching Keyboard's default.
                if let Ok(theme) = std::env::var("CLARP_CHECK_THEME") {
                    app.engine.borrow_mut().set_reading_theme(&theme);
                    crate::pump();
                }
                true
            }),
        ));
        stages.push((
            "open Settings",
            Box::new(move |_, w, elapsed| {
                if elapsed < settle || w.global::<Look>().get_keyboard_focus() != keyboard {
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
            stages.push((
                "settings scope changes",
                Box::new(move |_, w, elapsed| {
                    if elapsed < settle || !w.get_settings_focused() {
                        return false;
                    }
                    check(w.global::<Look>().get_keyboard_focus() == keyboard, mode);
                    scope(w, expected);
                    if let Some(id) = click {
                        shot(&folder, &format!("scope-{mode}-{expected}"));
                        check(
                            native_ui_checks::click(id),
                            &format!("pointer selects {id}"),
                        );
                    } else if !key.is_empty() {
                        headless::press(key);
                    } else {
                        headless::press(Key::Escape);
                    }
                    true
                }),
            ));
        }
    }
    run_stages(stages);
}
