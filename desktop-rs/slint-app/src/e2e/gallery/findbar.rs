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

// Check both directions. Log entries and very narrow cards have no
// room for a ring inside the row, so the mark lives in the gutter.
pub(super) fn mark(window: &crate::AppWindow, matched: Option<Rect>, outgoing: bool, shown: bool) {
    let Some((x, y, width, h)) = matched else {
        check(false, "marked row visible");
        return;
    };
    let ink = window.global::<crate::Palette>().get_accent();
    let scale = window.window().scale_factor();
    let img = headless::frame_rgb();
    let count = |column: f32| {
        let col = (column * scale).floor() as u32;
        ((y * scale).ceil() as u32..((y + h) * scale) as u32)
            .filter(|&row| {
                img.get_pixel_checked(col, row)
                    .is_some_and(|p| p.0 == [ink.red(), ink.green(), ink.blue()])
            })
            .count()
    };
    let design = window.global::<crate::Design>();
    let right = outgoing || design.get_log();
    let edge = if right { x + width } else { x };
    let sign = if right { 1. } else { -1. };
    let rail_center = if width < 150. { 3.5 } else { 9. };
    let outside = count(edge + rail_center * sign);
    let inside = count(edge - sign);
    if !shown {
        check(
            outside < 8 && inside < 8,
            &format!("no residual mark outgoing={outgoing} outside={outside} inside={inside}"),
        );
        return;
    }
    if design.get_bubbles() {
        bubble_insets(window, if outgoing { "row:r1" } else { "row:r2" });
    }
    let text_scale = window.global::<crate::Palette>().get_body_size()
        * window.global::<crate::Look>().get_zoom()
        / 15.;
    let gutter = !(design.get_bubbles() || design.get_tactile())
        || width < 150.
        || design.get_borderless()
        || design.get_message_x().min(design.get_message_y()) * text_scale < 6.;
    let visible = if gutter {
        outside >= 8 && inside < outside / 2
    } else {
        inside >= 8 && outside < inside / 2
    };
    check(
        visible,
        &format!(
            "Search mark outgoing={outgoing} gutter={gutter} {matched:?} outside={outside} inside={inside}"
        ),
    );
}

// The two log messages put their mark on the scrollbar side. Confirm
// the thumb has actually widened before sampling the rail a second time.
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
            // and trailing rail both fit alongside the entire track.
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
                &format!("{id} search rail ends at {end} before the track at {edge}"),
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
                p.split_active("vertical", "mike");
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
