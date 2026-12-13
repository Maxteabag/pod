//! A valid dark palette and a valid light palette can still blend into an
//! unreadable frame. Check the pixels on both sides of a live theme switch.
use crate::e2e::{Rect, check, native_ui_checks::element, rect, shot};
use slint::ComponentHandle;

pub(super) fn record(window: &crate::AppWindow, out: &str, name: &str, pane: &str) {
    shot(out, name);
    let path = format!("{out}/{name}.png");
    let pixels = image::open(path).unwrap().into_rgb8();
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

/// The first actual paint, independent of startup delay or timer latency.
pub(super) fn first(out: &str, theme: &str, pane: &str) {
    let file = format!("sidebar-first-{theme}");
    let folder = out.to_owned();
    let id = pane.to_owned();
    let captured = std::cell::Cell::new(false);
    crate::headless::after_draw(Some(Box::new(move || {
        if !captured.replace(true)
            && let Some(window) = crate::window()
        {
            record(&window, &folder, &file, &id);
        }
    })));
}
