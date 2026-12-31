//! Exercise the actual find field inside the left chat's clip.
use super::*;
use crate::FindBridge;
use slint::platform::Key;

fn bounds(id: &str) -> Option<Rect> {
    native_ui_checks::element(id).as_ref().map(rect)
}

// These two messages are single prose blocks. Check the full text area,
// including the unpainted space on either side of the first/last glyph.
fn bubble_insets(w: &crate::AppWindow, id: &str) {
    use i_slint_core::{
        item_tree::ItemRc,
        items::{StyledTextItem, TextInput},
        window::WindowInner,
    };
    let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let Some(row) = chrome_layout_checks::descendant(&tree, id) else {
        return check(false, &format!("missing {id}"));
    };
    let (x, _, width, _) = row_overlap_checks::rect(&row);
    let mut insets = None;
    row_overlap_checks::visit(&row, &mut |item| {
        if item.is_visible()
            && (item.downcast::<StyledTextItem>().is_some()
                || item.downcast::<TextInput>().is_some())
        {
            let (left, _, span, _) = row_overlap_checks::rect(item);
            if span > 0. {
                insets = Some((left - x, x + width - left - span));
            }
        }
        insets.is_some()
    });
    check(
        insets.is_some_and(|(left, right)| left >= 7.9 && right >= 7.9),
        &format!("{id} prose clears both rounded edges {insets:?} in {width}"),
    );
}

// A match keeps the shape of its message and takes the highlight tint, with
// no strip at either edge. A flush message is tinted out into the margin.
pub(super) fn mark(window: &crate::AppWindow, matched: Option<Rect>, outgoing: bool, shown: bool) {
    let Some((x, y, width, h)) = matched else {
        check(false, "marked row visible");
        return;
    };
    let palette = window.global::<crate::Palette>();
    let design = window.global::<crate::Design>();
    let scale = window.window().scale_factor();
    let img = headless::frame_rgb();
    let at = |column: f32, line: f32| {
        img.get_pixel_checked((column * scale) as u32, (line * scale) as u32).map(|p| p.0.map(i32::from))
    };
    let ink = |c: slint::Color| [c.red(), c.green(), c.blue()].map(i32::from);
    let accent = ink(palette.get_accent());
    let row = if outgoing { "row:r1" } else { "row:r2" };
    if design.get_bubbles() && bounds(row).is_some() {
        bubble_insets(window, row);
    }
    let card = design.get_bubbles() || design.get_tactile();
    let middle = y + h / 2.;
    // How far a point has moved from `base` towards the accent.
    let toward = |point: Option<[i32; 3]>, base: [i32; 3]| {
        point.map(|p| (0..3).map(|i| (p[i] - base[i]) * (accent[i] - base[i]).signum()).max().unwrap_or(0))
    };
    let (moved, name) = if card || outgoing {
        let surface = if design.get_log() { palette.get_window() } else if outgoing { palette.get_bubble() }
            else if design.get_tactile() || design.get_recessed() { palette.get_sunken() } else { palette.get_raised() };
        // Inside the leading padding, clear of the glyphs and the corners.
        (toward(at(x + 3., middle), ink(surface)), "its own surface")
    } else {
        let outset = if width < 150. { 4. } else { 10. };
        let plain = at(x - outset - 4., middle).unwrap_or(ink(palette.get_window()));
        (toward(at(x - 2., middle), plain), "the margin")
    };
    check(
        moved.is_some_and(|by| if shown { by >= 6 } else { by <= 5 }),
        &format!("search tint shown={shown} outgoing={outgoing} on {name}: {moved:?} in {matched:?}"),
    );
    let strip = ((x - 14.).max(0.) as u32..(x + width + 14.) as u32).find(|&col| {
        let (first, last) = ((y * scale) as u32, ((y + h) * scale) as u32);
        (first..last).filter(|&line| {
            img.get_pixel_checked((col as f32 * scale) as u32, line).is_some_and(|p| p.0.map(i32::from) == accent)
        }).count() > (last - first) as usize / 2
    });
    check(strip.is_none(), &format!("no accent strip beside the match: {strip:?}"));
}

// In a log the tint reaches towards the scrollbar. Confirm that the
// thumb has actually widened before sampling it a second time.
fn beside_thumb(out: String, scene: &'static str, outgoing: bool) -> Stage {
    use beauty_compiler::geometry::Box2;

    let mut moved = None;
    let id = if outgoing { "r1" } else { "r2" };
    (
        "check the marked line beside the expanded thumb",
        Box::new(move |app, window, elapsed| {
            if !window.global::<crate::Design>().get_log() {
                return true;
            }
            let Some((x, y, width, height)) = bounds(&format!("chat:{}", app.active_id())) else {
                return false;
            };
            let Some(hit) = bounds(&format!("row:{id}")) else {
                return false;
            };
            let now = headless::frames_drawn();
            let Some((start, frame, idle)) = moved else {
                headless::pointer_move(x + width - 6., y + height / 2.);
                moved = Some((elapsed, now, hit));
                return false;
            };
            if now <= frame || elapsed - start < Duration::from_millis(500) {
                return false;
            }
            check(app.marked_row() == id, &format!("hover preserves {id}"));
            let row = Box2(hit.0, hit.1, hit.2, hit.3);
            let edge = layout_proofs::chat_clearance(window, row, id);
            let look = window.global::<crate::Look>();
            let thickness = look.get_scrollbar_width().min((x + width - edge) / 2. - 4.);
            // Only the expanded thumb occupies this point. The short
            // two-message fixture spans the full height of its track.
            let sample = x + width - 4. - 1.5 * thickness;
            let ink = window.global::<crate::Palette>().get_faint();
            let scale = window.window().scale_factor();
            let image = headless::frame_rgb();
            let pixel = image.get_pixel_checked(
                (sample * scale) as u32,
                ((hit.1 + hit.3 / 2.) * scale) as u32,
            );
            check(
                thickness > 0.
                    && pixel.is_some_and(|p| p.0 == [ink.red(), ink.green(), ink.blue()]),
                &format!("{id} expanded thumb at {sample} has visible ink {pixel:?}"),
            );
            check(
                idle == hit,
                &format!("hover keeps the marked row fixed at {hit:?}"),
            );
            // The normal reading width should survive if the leading tint
            // and its trailing edge both fit alongside the entire track.
            let lane = look.invoke_reading_lane(width);
            let lead = (window.global::<crate::Palette>().get_body_size() * look.get_zoom() * 6.
                / 15.)
                .min(10.);
            if lane >= 150. && edge - x >= lane + 10. + lead {
                check(
                    (lane - row.2).abs() * scale <= 0.51,
                    &format!("{id} keeps the {lane}px reading lane in {row:?}"),
                );
            }
            let end = row.right() + if row.2 < 150. { 4. } else { 10. };
            check(
                end <= edge + 0.51 / scale,
                &format!("{id} search tint ends at {end} before the track at {edge}"),
            );
            mark(window, Some(hit), outgoing, true);
            shot(&out, &format!("{scene}-{id}-hover"));
            headless::pointer_exit();
            true
        }),
    )
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push((
        "split beside Rachel",
        Box::new(|app, window, _| {
            if window.global::<crate::Design>().get_log() {
                crate::look::set_pref(&app_now(), window, "scrollbar", "always");
            }
            let left = app.active_id();
            app.engine.borrow_mut().with_panes(|p| {
                p.split_active("vertical", &clarp_core::chat_key::Session::new("mike"));
                p.focus_pane(&left);
            });
            crate::pump();
            true
        }),
    ));

    for (share, name) in [(0.30, "findbar-01-compact"), (0.15, "findbar-02-narrow")] {
        let current = beside_thumb(out.to_owned(), name, false);
        let previous = beside_thumb(out.to_owned(), name, true);
        let out = out.to_owned();
        stages.push((
            "resize left chat",
            Box::new(move |app, window, _| {
                let Some(split) = window.get_splits().row_data(0) else {
                    return false;
                };
                check(split.vertical, "vertical split");
                window.invoke_resize_split(split.id, share);
                app.focus_composer();
                true
            }),
        ));
        stages.push((
            "find in Rachel",
            Box::new(move |app, _, elapsed| {
                if elapsed < Duration::from_millis(300) {
                    return false;
                }
                check(
                    app.active_view().is_some_and(|p| {
                        p.session == "rachel" && p.x == 0. && (p.width - share).abs() < 0.001
                    }),
                    name,
                );
                headless::press_with(&[Key::Control], "f");
                true
            }),
        ));
        stages.push((
            "type a prefix of Hello and help",
            Box::new(|_, window, elapsed| {
                if elapsed < Duration::from_millis(300) {
                    return false;
                }
                check(
                    window.global::<FindBridge>().get_open(),
                    "Ctrl+F opened find",
                );
                headless::type_text("hel");
                true
            }),
        ));
        // On high-DPI software draws the stage timer can run before the
        // debounced answer. Require the actual result and a paint of it.
        let mut answer_frame = None;
        stages.push((
            name,
            Box::new(move |app, window, elapsed| {
                let find = window.global::<FindBridge>();
                if find.get_total() != 2 || app.marked_row() != "r2" {
                    answer_frame = None;
                    return false;
                }
                let painted = headless::frames_drawn();
                if elapsed < Duration::from_millis(550)
                    || painted <= *answer_frame.get_or_insert(painted)
                {
                    return false;
                }
                check(
                    find.get_text() == "hel" && find.get_total() == 2,
                    "both matches found",
                );
                let chat = bounds(&format!("chat:{}", app.active_id()));
                let bar = bounds("find-bar");
                check(
                    bar.zip(chat).is_some_and(|(b, c)| within(&b, &c)),
                    &format!("{name} bar {bar:?} inside chat {chat:?}"),
                );
                for id in [
                    "find-field",
                    "find-count",
                    "find-older",
                    "find-newer",
                    "find-close",
                ] {
                    let item = bounds(id);
                    check(
                        item.zip(bar).zip(chat).is_some_and(|((r, b), c)| {
                            within(&r, &b)
                                && within(&r, &c)
                                && (id != "find-field" || r.2 >= 3. * r.3)
                        }),
                        &format!("{name} {id} {item:?} fits"),
                    );
                }
                check(app.marked_row() == "r2", "the first highlight is the reply");
                let matched = bounds("row:r2");
                check(
                    matched
                        .zip(bar)
                        .is_some_and(|(hit, control)| hit.1 >= control.1 + control.3 - 0.5),
                    &format!("highlight {matched:?} clears the find bar {bar:?}"),
                );
                mark(window, matched, false, true);
                edges::header(window);
                shot(&out, name);
                true
            }),
        ));
        stages.push(current);
        stages.push((
            "click older",
            Box::new(|_, _, _| {
                check(native_ui_checks::click("find-older"), "click older");
                true
            }),
        ));
        stages.push((
            "navigate to the prompt",
            Box::new(|app, window, elapsed| {
                if elapsed < Duration::from_millis(300) {
                    return false;
                }
                check(
                    window.global::<FindBridge>().get_number() == 1,
                    "older match shown",
                );
                check(
                    app.marked_row() == "r1",
                    "Older moved the highlight to the prompt",
                );
                mark(window, bounds("row:r1"), true, true);
                true
            }),
        ));
        stages.push(previous);
        stages.push((
            "click close",
            Box::new(|_, _, _| {
                check(native_ui_checks::click("find-close"), "click close");
                true
            }),
        ));
        stages.push((
            "find dismissed",
            Box::new(|_, window, _| {
                check(!window.global::<FindBridge>().get_open(), "search closed");
                true
            }),
        ));
    }
}
