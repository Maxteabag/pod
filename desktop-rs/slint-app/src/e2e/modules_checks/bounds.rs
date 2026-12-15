//! Probe the visible module cards, including their overlaid scroll thumb.
use crate::AppWindow;
use crate::e2e::{
    check,
    chrome_layout_checks::{ancestors, descendant},
    gallery::edges,
    row_overlap_checks::{rect, visit},
};
use i_slint_core::{
    item_tree::ItemRc,
    items::{BasicBorderRectangle, BorderRectangle, Flickable},
    window::WindowInner,
};
use slint::ComponentHandle;

fn find(window: &AppWindow, id: &str) -> Option<ItemRc> {
    let tree = ItemRc::new_root(WindowInner::from_pub(window.window()).component());
    descendant(&tree, id)
}

// The accessibility query may omit a fully clipped item. Locate it in
// the layout, then use a real wheel before trying its visible center.
pub(super) fn reveal(window: &AppWindow, id: &str) -> bool {
    let Some(item) = find(window, id) else {
        return false;
    };
    let Some(view) = ancestors(item.clone()).find(|a| a.downcast::<Flickable>().is_some()) else {
        return true;
    };
    let (_, y, _, height) = rect(&item);
    let (x, top, width, span) = rect(&view);
    if y >= top - 0.5 && y + height <= top + span + 0.5 {
        return true;
    }
    let distance = if y < top {
        top - y + 8.
    } else {
        top + span - y - height - 8.
    };
    crate::headless::wheel(x + width - 4., top + span / 2., distance);
    false
}

fn radius(item: &ItemRc) -> Option<f32> {
    item.downcast::<BasicBorderRectangle>()
        .map(|r| r.as_pin_ref().border_radius())
        .or_else(|| {
            item.downcast::<BorderRectangle>()
                .map(|r| r.as_pin_ref().border_radius())
        })
        .map(|r| r.get())
}

pub(super) fn overview(window: &AppWindow) {
    let Some(row) = find(window, "module:intentions") else {
        return check(false, "the Intentions summary is visible");
    };
    edges::gutter(&row);
    let (left, top, width, height) = rect(&row);
    let mut last = None;
    visit(&row, &mut |it| {
        if let Some(r) = radius(it) {
            let (x, y, w, h) = rect(it);
            if x > left && w > 0. && h > 0. && last.is_none_or(|(end, _, _, _)| x + w > end) {
                last = Some((x + w, y + h / 2., r.min(h / 2.), h));
            }
        }
        false
    });
    let outer = radius(&row);
    check(
        last.zip(outer)
            .is_some_and(|((end, center, r, h), outside)| {
                let inset = left + width - end;
                inset >= 8.
                    && (center - top - height / 2.).abs() <= 1.
                    && (r - (outside.min(height / 2.) - inset).max(0.).min(h / 2.)).abs() <= 0.51
            }),
        &format!(
            "trailing cost badge shares module corners, radius {outer:?}, right edge {}, badge {last:?}",
            left + width
        ),
    );
}

pub(super) fn card(window: &AppWindow) {
    let Some(card) = find(window, "module-edit:capture")
        .and_then(|button| ancestors(button).find(|p| radius(p).is_some() && rect(p).3 > 64.))
    else {
        return check(false, "the editor has a containing card");
    };
    edges::gutter(&card);
}

pub(super) fn form(window: &AppWindow) {
    let Some(hook) = find(window, "module-editor-hook") else {
        return check(false, "the editor has a Hook selector");
    };
    edges::gutter(&hook);
}
