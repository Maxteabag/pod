//! The status and the queue can both be wider than the text column. Count
//! unique visible labels and shape each with the renderer at its actual width.
use super::super::{
    Rect, Stage, check,
    chrome_layout_checks::{descendant, sidebar_box},
    control, gallery,
    gallery::errorbar::label_bounds,
    navigation_checks::sidebar_labels,
    row_overlap_checks::{rect, visit},
    shot, within,
};
use i_slint_core::{
    item_tree::ItemRc,
    items::{ClippedImage, ImageItem},
    window::WindowInner,
};
use slint::ComponentHandle;

const TASK: &str = "Running the tests";
const MESSAGE: &str = "Build notes";

pub(super) fn stage(out: &str, distinct: bool) -> Stage {
    let out = out.to_owned();
    let mut ready = None;
    let name = if distinct {
        "nested-03d-message"
    } else {
        "nested-03c-muted"
    };
    (
        name,
        Box::new(move |_, window, elapsed| {
            let Some(nina) = super::chat(window, "nina") else {
                return false;
            };
            let expected = if distinct { MESSAGE } else { TASK };
            if !nina.muted
                || !nina.queue_paused
                || nina.queued != 1
                || nina.preview != expected
                || elapsed < std::time::Duration::from_millis(500)
            {
                return false;
            }
            let drawn = crate::headless::frames_drawn();
            if drawn == *ready.get_or_insert(drawn) {
                return false;
            }
            check(
                nina.depth == 2 && nina.selected && nina.busy && nina.activity == TASK,
                "the muted grandchild is busy with a paused queue",
            );
            if let Ok(theme) = std::env::var("CLARP_CHECK_THEME") {
                gallery::verify_theme("narrow helper", &theme);
            }
            inspect(window, distinct);
            shot(&out, name);
            if !distinct {
                let change = control(
                    "/__control/agent",
                    &serde_json::json!({"session": "nina", "set": {"last_message": MESSAGE}}),
                );
                check(
                    change.is_ok(),
                    "a message replaces the status preview during the same queued turn",
                );
            }
            true
        }),
    )
}

fn inspect(window: &crate::AppWindow, distinct: bool) {
    let root = ItemRc::new_root(WindowInner::from_pub(window.window()).component());
    let Some(row) = descendant(&root, "sidebar-row:nina") else {
        return check(false, "missing muted Nina row");
    };
    let area = rect(&row);
    let panel = sidebar_box(window);
    check(
        !window.get_explorer_compact()
            && panel.is_some_and(|p| (p.2 - 180.).abs() <= 0.5 && within(&area, &p)),
        &format!("minimum expanded sidebar {panel:?} contains Nina {area:?}"),
    );
    let frame = crate::headless::frame_rgb();
    let scale = window.window().scale_factor();
    let contrast = |(x, y, w, h): Rect| {
        let pixel = |v: f32| (v * scale).round() as u32;
        let samples = (pixel(y)..pixel(y + h).min(frame.height()))
            .flat_map(|j| (pixel(x)..pixel(x + w).min(frame.width())).map(move |i| (i, j)));
        beauty_compiler::geometry::ink_ratio(samples.map(|(i, j)| frame.get_pixel(i, j).0))
    };
    let fitted = |text| {
        let labels = sidebar_labels(&row, text);
        let fit = label_bounds(&row, text);
        let ratio = fit.map(contrast).unwrap_or_default();
        check(
            labels.len() == 1 && fit.is_some() && ratio >= 3.,
            &format!(
                "narrow helper shows {text:?} in full once in {labels:?}, ink {ratio:.2}:1, row {area:?}"
            ),
        );
        fit
    };
    let activity = fitted(TASK);
    let queued = "1 queued · paused";
    let queue = fitted(queued);
    let (Some(activity), Some(queue)) = (activity, queue) else {
        return;
    };
    check(
        queue.1 + queue.3 < activity.1 && activity.0 + activity.2 <= area.0 + area.2 - 2.,
        "queue and activity have separate lines and clear the row edge",
    );
    // A wider font can need a few pixels of the helper indent. Require
    // one line when that still leaves both row insets and the mute icon.
    let inset = area.0 + area.2 - (activity.0 + activity.2);
    let available = area.2 - 2. * inset - (queue.0 - activity.0);
    let natural = gallery::options::text_size(&row, queued);
    check(
        natural.is_some_and(|(w, h)| w > available || (queue.2 + 0.5 >= w && queue.3 <= h + 1.)),
        &format!("queue uses the available {available}px before wrapping {natural:?} in {queue:?}"),
    );
    let first_line = if distinct {
        let Some(preview) = fitted(MESSAGE) else {
            return;
        };
        check(
            preview.1 + preview.3 < queue.1,
            "a distinct preview clears the queue",
        );
        preview
    } else {
        queue
    };
    let avatar = descendant(&row, "sidebar-avatar:nina").as_ref().map(rect);
    let outset = window.global::<crate::AvatarArt>().get_ring_outset();
    check(
        avatar.is_some_and(|r| {
            within(&r, &area)
                && activity.0 <= r.0 + 1.
                && activity.0 >= area.0 + inset - 1.
                && first_line.1 - (r.1 + r.3) >= outset + 2.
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
