//! Check independent pointer targets on the same row as a visible Story.
use super::{accent_pixel, capture, disclosure, row_portrait, scale, side};
use crate::e2e::{Rect, Stage, app_now, check, explorer_row, native_ui_checks, rect};
use crate::{AvatarArt, Palette, StoryViewerBridge, headless};
use slint::{ComponentHandle, Model};
use std::time::Duration;

// Measure the central diameters from the actual frame. Rachel is a
// flat blue fixture, so its opaque span also detects resampling and
// missing rows or columns. The ring rounds independently at each DPI.
fn raster_sizes(
    frame: &image::RgbaImage,
    bounds: (u32, u32, u32),
    accent: slint::Color,
    ring: u32,
    name: &str,
) {
    let (x, y, n) = bounds;
    let (cx, cy) = (x + n / 2, y + n / 2);
    let pad = ring.div_ceil(2) + 2;
    let blue = |a, b| {
        frame.get_pixel_checked(a, b).is_some_and(|p| {
            p[0].abs_diff(30) <= 2 && p[1].abs_diff(120) <= 2 && p[2].abs_diff(200) <= 2
        })
    };
    for (axis, center) in [("horizontal", cx), ("vertical", cy)] {
        let at = |point| {
            if axis == "horizontal" {
                (point, cy)
            } else {
                (cx, point)
            }
        };
        let span = center.saturating_sub(pad)..=center + pad;
        let face: Vec<_> = span
            .clone()
            .filter(|&point| {
                let (a, b) = at(point);
                blue(a, b)
            })
            .collect();
        let edge: Vec<_> = span
            .filter(|&point| {
                let (a, b) = at(point);
                accent_pixel(frame, a, b, accent)
            })
            .collect();
        let extent = |coords: &[u32]| -> Option<(u32, u32)> {
            let (start, end) = (*coords.first()?, *coords.last()?);
            Some((end - start + 1, start + end))
        };
        let observed = extent(&face).zip(extent(&edge));
        // Include the minimum supported scale. When the Story diameter
        // rounds to just three more pixels than the face, one edge fuses.
        let gap = face.first().zip(face.last()).is_some_and(|(&first, &last)| {
            !edge.contains(&first.saturating_sub(1)) && !edge.contains(&(last + 1))
        });
        check(
            gap && face.len() == n as usize
                && observed.is_some_and(|((width, first), (outer, second))| {
                    width == n && outer == ring && first.abs_diff(second) <= 1
                }),
            &format!(
                "{name}: {axis} face {n}px, ring {ring}px centered within half a pixel, gap {gap}, observed {observed:?}"
            ),
        );
    }
}

fn fractional(out: String, compact: bool, dpi: f32) -> Stage {
    let layout = if compact { "compact" } else { "narrow" };
    let name = format!("fold-{layout}-{dpi}x");
    let mut started = false;
    let mut ready = None;
    (
        "fractional Story beside helper toggle",
        Box::new(move |app, window, elapsed| {
            if !started {
                app.engine
                    .borrow_mut()
                    .set_reading_theme("obsidian-frost-dark");
                let handle = app_now();
                crate::look::set_pref(&handle, window, "explorerwidth", "180");
                crate::look::set_pref(
                    &handle,
                    window,
                    "compactexplorer",
                    if compact { "on" } else { "off" },
                );
                crate::look::set_pref(&handle, window, "avatarsize", "medium");
                crate::platform::desktop::set_ui_scale(dpi);
                started = true;
                return false;
            }
            let art = window.global::<AvatarArt>();
            let size = if compact {
                art.get_compact()
            } else {
                art.get_row()
            };
            if (scale(window) - dpi).abs() > 0.01
                || elapsed < Duration::from_millis(450)
                || app.engine.borrow().reading_theme() != "obsidian-frost-dark"
                || window.get_explorer_compact() != compact
                || row_portrait(window, "rachel") != side(size, dpi)
                || !window
                    .get_chats()
                    .iter()
                    .any(|c| c.session == "rachel" && c.story_unseen && c.fold_count == 1)
            {
                return false;
            }
            let frame = headless::frames_drawn();
            if frame == *ready.get_or_insert(frame) {
                return false;
            }
            let expected = if compact { super::COMPACT } else { super::ROW };
            check(
                (size - expected).abs() < 0.01
                    && row_portrait(window, "rachel") == side(expected, dpi),
                &format!(
                    "{name}: medium {expected}px face at {dpi}x is {} device pixels",
                    row_portrait(window, "rachel")
                ),
            );
            let row = explorer_row("Rachel").unwrap_or_default();
            check(
                row.2 > 0. && row.2 < 220.,
                &format!("{name}: narrow or compact live row {row:?}"),
            );
            check(
                disclosure(&name, window).is_some(),
                &format!("{name}: separate disclosure"),
            );
            let Some((image, (x, y, n))) = capture(&out, &name, window, &["Rachel"], size) else {
                check(false, &format!("{name}: missing portrait"));
                return true;
            };
            // The separately device-rounded portrait and ring may differ by
            // an odd number of pixels. Count opaque colour along each normal.
            let accent = window.global::<Palette>().get_accent();
            let outset = (2. + dpi.recip()).max(3.);
            let outer = side(expected + 2. * outset, dpi);
            raster_sizes(&image, (x, y, n), accent, outer, &name);
            // Anchor the reference silhouette to the logical center of
            // the accessible item, not to the first colored pixel.
            let Some((left, top, _, _)) = super::avatar("Rachel", size) else {
                check(false, &format!("{name}: missing portrait bounds"));
                return true;
            };
            let origin = |start: f32| {
                ((start + expected / 2.) * dpi - outer as f32 / 2.).round() as u32
            };
            let mask = clarp_core::media::ring_mask(outer, 2. * dpi);
            let (mut strong, mut missing) = (0, 0);
            for (i, j, pixel) in mask.enumerate_pixels() {
                if pixel[3] >= 249 {
                    strong += 1;
                    if !accent_pixel(&image, origin(left) + i, origin(top) + j, accent) {
                        missing += 1;
                    }
                }
            }
            check(
                strong > 0 && missing == 0,
                &format!("{name}: {missing} of {strong} solid Story pixels missing"),
            );
            let mut edges = [0; 4];
            for d in 1..=(art.get_ring_outset() * dpi).ceil() as u32 + 1 {
                let (cx, cy) = (x + n / 2, y + n / 2);
                let points = [
                    (x.saturating_sub(d), cy),
                    (x + n + d - 1, cy),
                    (cx, y.saturating_sub(d)),
                    (cx, y + n + d - 1),
                ];
                for (count, (a, b)) in edges.iter_mut().zip(points) {
                    *count += u32::from(accent_pixel(&image, a, b, accent));
                }
            }
            let minimum = (2. * dpi - 0.5).floor().max(1.) as u32;
            check(
                edges.iter().all(|n| *n >= minimum),
                &format!("{name}: fractional Story edges {edges:?}, minimum {minimum}"),
            );
            true
        }),
    )
}

fn collapsed(window: &crate::AppWindow) -> bool {
    let rows = window.get_chats();
    rows.iter()
        .any(|c| c.session == "rachel" && c.fold_count == 1 && c.folded)
        && !rows.iter().any(|c| c.session == "mike")
}

pub(super) fn stages(out: &str, stages: &mut Vec<Stage>) {
    for dpi in [0.5, 1.1, 1.15, 1.25, 1.5, 2.] {
        for compact in [false, true] {
            stages.push(fractional(out.to_owned(), compact, dpi));
        }
    }
    let previous = std::rc::Rc::new(std::cell::Cell::new(Rect::default()));
    let before = previous.clone();
    stages.push((
        "click the fold control",
        Box::new(move |_, w, _| {
            let row = explorer_row("Rachel").unwrap_or_default();
            before.set(row);
            check(collapsed(w), "Rachel starts folded");
            check(
                native_ui_checks::click("fold-helpers:rachel"),
                "click the helper disclosure beside the Story",
            );
            true
        }),
    ));
    stages.push((
        "unfold independently of the Story",
        Box::new(move |_, w, elapsed| {
            if !w.get_chats().iter().any(|c| c.session == "mike")
                || elapsed < Duration::from_millis(250)
            {
                return false;
            }
            let row = explorer_row("Rachel").unwrap_or_default();
            check(
                (row.3 - previous.get().3).abs() < 0.5 && w.get_overlay().is_empty(),
                &format!("unfolding preserves the row height and leaves Stories closed: {row:?}"),
            );
            check(
                w.get_chats().iter().any(|c| {
                    c.session == "rachel" && c.fold_count == 1 && !c.folded && c.story_unseen
                }),
                "disclosure does not consume the Story",
            );
            check(
                native_ui_checks::click("fold-helpers:rachel"),
                "collapse the helper independently",
            );
            true
        }),
    ));
    stages.push((
        "click the lower part of the portrait",
        Box::new(|_, w, elapsed| {
            if !collapsed(w)
                || !w
                    .get_chats()
                    .iter()
                    .any(|c| c.session == "rachel" && c.story_unseen)
                || elapsed < Duration::from_millis(250)
            {
                return false;
            }
            let Some(item) = native_ui_checks::element("sidebar-avatar:rachel") else {
                return false;
            };
            let (x, y, width, height) = rect(&item);
            headless::click(x + 0.35 * width, y + 0.72 * height);
            true
        }),
    ));
    stages.push((
        "portrait opens Stories without unfolding",
        Box::new(|_, w, elapsed| {
            let viewer = w.global::<StoryViewerBridge>();
            let opened =
                w.get_overlay() == crate::stories_view::OVERLAY && viewer.get_session() == "rachel";
            if !opened && elapsed < Duration::from_secs(2) {
                return false;
            }
            check(
                opened && collapsed(w),
                "the lower portrait opens Rachel's Story and keeps the helper folded",
            );
            true
        }),
    ));
}
