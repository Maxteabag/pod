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

// Exercise both widths on each side of the preview change, leaving the
// queue and muted state in place while moving between the two layouts.
pub(super) fn stages(out: &str) -> [Stage; 4] {
    [
        ("nested-03b-muted-wide", 260., false),
        ("nested-03c-muted", 180., false),
        ("nested-03d-message", 180., true),
        ("nested-03e-restored", 260., true),
    ]
    .map(|(name, width, distinct)| stage(out, name, width, distinct))
}

fn stage(out: &str, name: &'static str, width: f32, distinct: bool) -> Stage {
    let out = out.to_owned();
    let mut ready = None;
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
            inspect(window, width, distinct);
            shot(&out, name);
            if !distinct && width == 260. {
                crate::look::set_pref(&super::super::app_now(), window, "explorerwidth", "180");
            } else if !distinct {
                let change = control(
                    "/__control/agent",
                    &serde_json::json!({"session": "nina", "set": {"last_message": MESSAGE}}),
                );
                check(
                    change.is_ok(),
                    "a message replaces the status preview during the same queued turn",
                );
            } else if width == 180. {
                crate::look::reset_pref(&super::super::app_now(), window, "explorerwidth");
            }
            true
        }),
    )
}

fn inspect(window: &crate::AppWindow, width: f32, distinct: bool) {
    let root = ItemRc::new_root(WindowInner::from_pub(window.window()).component());
    let Some(row) = descendant(&root, "sidebar-row:nina") else {
        return check(false, "missing muted Nina row");
    };
    let area = rect(&row);
    let panel = sidebar_box(window);
    check(
        !window.get_explorer_compact()
            && panel.is_some_and(|p| (p.2 - width).abs() <= 0.5 && within(&area, &p)),
        &format!("{width}px expanded sidebar {panel:?} contains Nina {area:?}"),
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
    // Rachel's top-level portrait gives the actual leading inset without
    // Nina's helper indentation. The trailing inset can differ from it.
    let find = |id| descendant(&root, id).as_ref().map(rect);
    let (Some(left), Some(avatar), Some(name)) = (
        find("sidebar-avatar:rachel"),
        find("sidebar-avatar:nina"),
        find("sidebar-name:nina"),
    ) else {
        return check(false, "missing sidebar portrait or title");
    };
    let right = activity.0 + activity.2;
    let available = right - left.0 - (queue.0 - activity.0);
    let natural = gallery::options::text_size(&row, queued);
    check(
        natural.is_some_and(|(w, h)| w > available || (queue.2 + 0.5 >= w && queue.3 <= h + 1.)),
        &format!("queue uses the available {available}px before wrapping {natural:?} in {queue:?}"),
    );
    let preview = if distinct { fitted(MESSAGE) } else { None };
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
    let (Some(mute), Some((advance, _))) = (mute, natural) else {
        return check(
            false,
            &format!("missing mute icon or label before queue {queue:?}"),
        );
    };
    let gap = queue.0 - (mute.0 + mute.2);
    let needed = advance.ceil() + gap + mute.2 + if distinct { 48. + gap } else { 0. };
    let together = right - name.0 >= needed;
    let outset = window.global::<crate::AvatarArt>().get_ring_outset();
    let placed = if together {
        (activity.0 - name.0).abs() <= 1.
            && preview.is_none_or(|p| p.0 + p.2 < mute.0 && (p.1 - queue.1).abs() <= 1.)
    } else {
        let first = preview.unwrap_or(queue);
        activity.0 <= avatar.0 + 1.
            && activity.0 >= left.0 - 1.
            && first.1 - (avatar.1 + avatar.3) >= outset + 2.
            && preview.is_none_or(|p| p.1 + p.3 < queue.1)
    };
    check(
        placed && within(&avatar, &area) && gap >= 2.,
        &format!(
            "captions clear portrait {avatar:?} and mute {mute:?}, inline {together}, needed {needed}, column {}",
            right - name.0
        ),
    );
}
