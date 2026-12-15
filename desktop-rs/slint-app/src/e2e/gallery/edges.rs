//! Check the painted rim independently of the pane. A title can be
//! inside its pane yet cross the left stroke of a floating header.
use super::*;
use crate::{AppWindow, Design, Look, Palette};
use beauty_compiler::geometry::Box2;
use chrome_layout_checks::placeholders::border_width;
use i_slint_core::{item_tree::ItemRc, window::WindowInner};

fn midpoint(b: Rect) -> f32 {
    b.1 + b.3 / 2.
}

pub(in crate::e2e) fn header(window: &AppWindow) {
    let look = window.global::<Look>();
    if !window.global::<Design>().get_glass() || look.get_keyboard_focus() {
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
    let mut rim = None;
    row_overlap_checks::visit(&tree, &mut |it| {
        if !it.is_visible() || rim.is_some() {
            return true;
        }
        let b = row_overlap_checks::rect(it);
        if (midpoint(b) - midpoint(title)).abs() <= 1.
            && (b.3 - look.get_header_height() + 4.).abs() <= 1.
            && b.0 < title.0 + title.2
            && b.0 + b.2 > menu.0
            && border_width(it) > 0.
        {
            rim = Some((b, border_width(it)));
            return true;
        }
        false
    });
    let Some((frame, stroke)) = rim else {
        return check(
            false,
            &format!("visible glass border next to {title:?} and {menu:?}"),
        );
    };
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
