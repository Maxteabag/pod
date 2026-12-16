//! A valid dark palette and a valid light palette can still blend into an
//! unreadable frame. Check the pixels on both sides of a live theme switch.
use crate::e2e::{Rect, check, native_ui_checks::element, rect, shot};
use slint::ComponentHandle;

pub(super) fn record(window: &crate::AppWindow, out: &str, name: &str, pane: &str) {
    shot(out, name);
    let pixels = crate::headless::frame_rgb();
    let scale = window.window().scale_factor();
    let measure = |id: &str, area: Rect| {
        let to_pixel = |x: f32| (x * scale).round() as u32;
        let (x, y, width, height) = area;
        let left = to_pixel(x);
        let top = to_pixel(y);
        let right = to_pixel(x + width).min(pixels.width());
        let bottom = to_pixel(y + height).min(pixels.height());
        let points = (top..bottom).flat_map(|j| (left..right).map(move |i| (i, j)));
        let ratio =
            beauty_compiler::geometry::ink_ratio(points.map(|(i, j)| pixels.get_pixel(i, j).0));
        check(
            ratio >= 3.,
            &format!("{name} {id} at {area:?} paints readable ink ({ratio:.2}:1)"),
        );
    };
    for id in [
        "sidebar-name:rachel".to_string(),
        format!("pane-name:{pane}"),
    ] {
        let area = element(&id).as_ref().map(rect);
        check(area.is_some(), &format!("{name} has {id}"));
        if let Some(r) = area {
            measure(&id, r);
        }
    }
    for (id, _, area) in super::compact_marks() {
        measure(&id, area);
    }
}

/// Arm the draw hook before changing schemes. Neither an old output file
/// nor the initial theme can stand in for the first paint in this run.
pub(super) fn capture(out: &str, theme: &'static str, name: &'static str) -> crate::e2e::Stage {
    use std::{cell::Cell, rc::Rc, time::Duration};
    let captured = Rc::new(Cell::new(false));
    let mut start = None;
    let folder = out.to_owned();
    (
        name,
        Box::new(move |app, window, elapsed| {
            let Some(at) = start else {
                if elapsed < Duration::from_millis(300) {
                    return false;
                }
                let completed = captured.clone();
                let first = format!("sidebar-first-{theme}");
                let path = folder.clone();
                let id = app.active_id();
                crate::headless::after_draw(Some(Box::new(move || {
                    if !completed.get()
                        && let Some(window) = crate::window()
                    {
                        check(
                            window.global::<crate::Palette>().get_light() == (theme == "paper"),
                            "the first paint uses the requested colour scheme",
                        );
                        record(&window, &path, &first, &id);
                        completed.set(true);
                    }
                })));
                start = Some(elapsed);
                app.engine.borrow_mut().set_reading_theme(theme);
                crate::pump();
                crate::headless::full_frame();
                return false;
            };
            if !captured.get() || elapsed < at + Duration::from_millis(350) {
                return false;
            }
            crate::headless::after_draw(None);
            check(
                matches!(super::compact_marks().as_slice(), [(id, count, _)]
                    if id == "sidebar-work-count:rachel" && count == "3")
                    && crate::e2e::spinners(true).is_empty()
                    && crate::e2e::spinners(false).is_empty(),
                &format!("the unified work count stays visible without spinners in {theme}"),
            );
            record(window, &folder, name, &app.active_id());
            true
        }),
    )
}
