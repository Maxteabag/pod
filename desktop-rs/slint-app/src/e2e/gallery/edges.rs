//! Check the full-width header and the ink and actions inside its stroke.
use super::*;
use crate::{AppWindow, Design, Look, Palette};
use beauty_compiler::geometry::Box2;
use chrome_layout_checks::placeholders::border_width;
use i_slint_core::{item_tree::ItemRc, window::WindowInner};

pub(in crate::e2e) fn header(window: &AppWindow) {
    let look = window.global::<Look>();
    if !window.global::<Design>().get_glass() {
        return;
    }
    let tree = ItemRc::new_root(WindowInner::from_pub(window.window()).component());
    let id = app_now().active_id();
    let area = |role: &str| {
        chrome_layout_checks::descendant(&tree, &format!("{role}:{id}"))
            .as_ref()
            .map(row_overlap_checks::rect)
    };
    let (Some(title), Some(menu), Some(library)) =
        (area("pane-name"), area("chat-menu"), area("pane-artifacts"))
    else {
        return check(false, "glass header actions are visible");
    };
    let Some(header) = chrome_layout_checks::descendant(&tree, &format!("pane-header:{id}")) else {
        return check(false, "full-width header is present");
    };
    let frame = row_overlap_checks::rect(&header);
    let stroke = border_width(&header);
    check(
        area("chat").is_some_and(|chat| {
            (frame.0 - chat.0).abs() <= 0.5 && (frame.2 - chat.2).abs() <= 0.5
                && (frame.3 - look.get_header_height()).abs() <= 0.5
        }),
        "glass header covers exactly the transcript width and header height",
    );
    let image = headless::frame_rgb();
    let scale = window.window().scale_factor();
    let px = |v: f32| (v * scale).round() as u32;
    let ink = window.global::<Palette>().get_chrome_text();
    let rgb = [ink.red(), ink.green(), ink.blue()];
    let first = (px(title.0)..px(title.0 + title.2)).find(|&x| {
        (px(title.1)..px(title.1 + title.3)).any(|y| {
            image
                .get_pixel_checked(x, y)
                .is_some_and(|p| p.0.into_iter().zip(rgb).all(|(a, b)| a.abs_diff(b) < 64))
        })
    });
    let bounds = |r: Rect| Box2(r.0, r.1, r.2, r.3);
    let rim = bounds(frame);
    let painted = first.map(|x| x as f32 / scale);
    let inset = title.0 - rim.0 - stroke;
    let air = painted.map(|x| x - rim.0 - stroke);
    let end = rim.right() - bounds(menu).right() - stroke;
    check(
        rim.header_insets(
            bounds(title),
            bounds(library),
            bounds(menu),
            stroke,
            painted,
            scale,
        ),
        &format!(
            "glass frame {frame:?} stroke {stroke} clears profile {title:?} by {inset}, ink by {air:?}, menu by {end}"
        ),
    );
}

/// The desktop scroll thumb is overlaid inside the right edge of the
/// clip. It widens to 14px on hover. Keep its track and another two
/// pixels clear of the trailing border of the card or field.
pub(in crate::e2e) fn gutter(row: &ItemRc) {
    use i_slint_core::items::Flickable;
    let (x, _, width, _) = row_overlap_checks::rect(row);
    let inset = chrome_layout_checks::ancestors(row.clone())
        .find(|a| a.downcast::<Flickable>().is_some())
        .map(|item| {
            let (vx, _, vw, _) = row_overlap_checks::rect(&item);
            vx + vw - x - width
        });
    check(
        inset.is_some_and(|px| px >= 15.9),
        &format!("list end inset leaves the scrollbar clear of the card {inset:?}"),
    );
}
