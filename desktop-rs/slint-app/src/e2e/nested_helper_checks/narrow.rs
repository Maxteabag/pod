//! The status and the queue can both be wider than the text column. Count
//! unique visible labels and shape each with the renderer at its actual width.
use super::super::{
    check,
    chrome_layout_checks::descendant,
    gallery::errorbar::label_bounds,
    navigation_checks::sidebar_labels,
    row_overlap_checks::{rect, visit},
    within,
};
use i_slint_core::{
    item_tree::ItemRc,
    items::{ClippedImage, ImageItem},
    window::WindowInner,
};
use slint::ComponentHandle;

pub(super) fn inspect(window: &crate::AppWindow) {
    let root = ItemRc::new_root(WindowInner::from_pub(window.window()).component());
    let Some(row) = descendant(&root, "sidebar-row:nina") else {
        return check(false, "missing muted Nina row");
    };
    let area = rect(&row);
    let fitted = |text| {
        let labels = sidebar_labels(&row, text);
        let fit = label_bounds(&row, text);
        check(
            labels.len() == 1 && fit.is_some(),
            &format!("narrow helper shows {text:?} in full once in {labels:?}, row {area:?}"),
        );
        fit
    };
    let activity = fitted("Running the tests");
    let queue = fitted("1 queued · paused");
    let (Some(activity), Some(queue)) = (activity, queue) else {
        return;
    };
    check(
        queue.1 + queue.3 < activity.1 && activity.0 + activity.2 <= area.0 + area.2 - 2.,
        "queue and activity have separate lines and clear the row edge",
    );
    let avatar = descendant(&row, "sidebar-avatar:nina").as_ref().map(rect);
    let outset = window.global::<crate::AvatarArt>().get_ring_outset();
    check(
        avatar.is_some_and(|r| {
            within(&r, &area)
                && (activity.0 - r.0).abs() <= 1.
                && queue.1 - (r.1 + r.3) >= outset + 2.
        }),
        &format!("captions start below the portrait {avatar:?} and its Story clearance {outset}"),
    );
    let mut mute = None;
    visit(&row, &mut |item| {
        if !item.is_visible() {
            return true;
        }
        if item.downcast::<ImageItem>().is_some() || item.downcast::<ClippedImage>().is_some() {
            let icon = rect(item);
            let cy = icon.1 + icon.3 / 2.;
            if icon.2 > 0.
                && icon.3 > 0.
                && cy >= queue.1
                && cy < queue.1 + queue.3
                && icon.0 >= activity.0 - 1.
                && icon.0 + icon.2 < queue.0
                && within(&icon, &area)
            {
                mute = Some(icon);
            }
        }
        false
    });
    check(
        mute.is_some(),
        &format!("mute icon {mute:?} clear of queue {queue:?}"),
    );
}
