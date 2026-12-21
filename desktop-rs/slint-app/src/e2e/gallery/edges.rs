//! Measure the full-width header divider and the profile ink beside it.
use super::*;
use crate::{AppWindow, Look, Palette};
use beauty_compiler::geometry::Box2;
use chrome_layout_checks::placeholders::border_width;
use i_slint_core::{item_tree::ItemRc, window::WindowInner};

fn midpoint(b: Rect) -> f32 {
    b.1 + b.3 / 2.
}

pub(in crate::e2e) fn header(window: &AppWindow) {
    let look = window.global::<Look>();
    let tree = ItemRc::new_root(WindowInner::from_pub(window.window()).component());
    let id = app_now().active_id();
    let area = |role: &str| {
        chrome_layout_checks::descendant(&tree, &format!("{role}:{id}"))
            .as_ref()
            .map(row_overlap_checks::rect)
    };
    let (Some(title), Some(menu), Some(library), Some(chat)) = (
        area("pane-name"),
        area("chat-menu"),
        area("pane-artifacts"),
        area("chat"),
    ) else {
        return check(false, "header actions and conversation are visible");
    };
    let height = look.get_header_height();
    let bar = Box2(chat.0, midpoint(title) - height / 2., chat.2, height);
    let mut dividers = 0;
    let mut framed = false;
    row_overlap_checks::visit(&tree, &mut |it| {
        if !it.is_visible() {
            return true;
        }
        let b = row_overlap_checks::rect(it);
        if (b.0 - bar.0).abs() < 0.51
            && (b.2 - bar.2).abs() < 0.51
            && (b.1 + b.3 - bar.bottom()).abs() < 0.51
            && (b.3 - 1.).abs() < 0.01
        {
            dividers += 1;
        }
        if (midpoint(b) - midpoint(title)).abs() <= 1.
            && b.3 <= height
            && b.0 < title.0 + title.2
            && b.0 + b.2 > menu.0
            && border_width(it) > 0.
        {
            framed = true;
        }
        false
    });
    check(
        dividers == 1 && !framed,
        &format!(
            "header {bar:?} has one full-width divider ({dividers}) and no frame (framed={framed})"
        ),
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
    let painted = first.map(|x| x as f32 / scale);
    check(
        bar.header_insets(bounds(title), bounds(library), bounds(menu), painted, scale),
        &format!("header {bar:?} clears profile {title:?}, ink {painted:?} and menu {menu:?}"),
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
