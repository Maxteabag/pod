//! What the Organization walks share: finding a control, scrolling to it and
//! measuring that its words are painted in full.
use super::*;
use crate::{AppWindow, OrgBridge};
use crate::org_view::check::item;
use i_slint_core::{
    item_tree::ItemRc,
    items::{Clip, Flickable, TextInput},
    lengths::LogicalLength,
};

pub(super) fn shows(w: &AppWindow, page: &str) -> bool {
    w.get_surface() == "organization" && w.global::<OrgBridge>().get_active_tab() == page
}

/// The sample groups every page names its rows and choices with.
pub(super) fn sample_groups(w: &AppWindow) {
    crate::org_view::check::gallery_groups(w, &[
        ("design", "Design"),
        ("regional-timetable-planning", "Regional timetable planning"),
        ("travel-planning", "Travel planning"),
    ]);
}

fn viewport(item: &ItemRc) -> Option<Rect> {
    chrome_layout_checks::ancestors(item.clone())
        .find(|it| it.downcast::<Flickable>().is_some())
        .map(|it| row_overlap_checks::rect(&it))
}

fn visible(w: &AppWindow, item: &ItemRc, area: Rect) -> bool {
    in_window(w, Some(area)) && viewport(item).is_none_or(|view| within(&area, &view))
}

/// The element `id` paints `text` in full, inside the page.
pub(super) fn label(w: &AppWindow, id: &str, text: &str) {
    let Some(node) = item(w, id) else {
        return check(false, &format!("missing {id}"));
    };
    let bounds = errorbar::label_bounds(&node, text);
    println!("org label {id} {text:?} {bounds:?} view {:?}", viewport(&node));
    check(bounds.is_some_and(|b| visible(w, &node, b)), &format!("{id} shows {text:?} in full"));
}

/// The whole control `id` is in view, with its caption.
pub(super) fn action(w: &AppWindow, id: &str, text: &str) {
    let area = item(w, id).map(|node| (row_overlap_checks::rect(&node), node));
    println!("org action {id} {:?}", area.as_ref().map(|(r, _)| *r));
    check(area.is_some_and(|(r, node)| visible(w, &node, r)), &format!("{id} in view"));
    label(w, id, text);
}

/// The field `id` paints its whole value without panning.
pub(super) fn field(w: &AppWindow, id: &str, value: &str) {
    let Some(node) = item(w, id) else {
        return check(false, &format!("missing {id}"));
    };
    let Some(input) = node.downcast::<TextInput>() else {
        return check(false, &format!("{id} is not a field"));
    };
    let input = input.as_pin_ref();
    check(input.text() == value, &format!("{id} holds {value:?}"));
    let area = row_overlap_checks::rect(&node);
    let clip = chrome_layout_checks::ancestors(node.clone())
        .find(|it| it.downcast::<Clip>().is_some_and(|c| c.as_pin_ref().clip()))
        .map(|it| row_overlap_checks::rect(&it));
    let size = node.window_adapter().map(|adapter| {
        adapter.renderer().text_size(input, &node, Some(LogicalLength::new(area.2)), input.wrap())
    });
    println!("org field {id} {area:?} text {size:?} clip {clip:?}");
    let fits = size.zip(clip).is_some_and(|(size, slot)| {
        let text = (area.0, area.1.max(slot.1), size.width, size.height);
        size.width > 0. && within(&text, &slot) && text.2 <= area.2 + 1.
    });
    check(fits && clip.is_some_and(|c| visible(w, &node, c)), &format!("{id} value readable"));
}

/// Scrolls the page until the whole of `id` is in view.
pub(super) fn reveal(id: &'static str) -> Stage {
    (id, Box::new(move |_, w, elapsed| {
        if w.get_surface() != "organization" || elapsed < Duration::from_millis(300) {
            return false;
        }
        let Some(node) = item(w, id) else {
            check(false, &format!("missing {id}"));
            return true;
        };
        let (_, y, _, h) = row_overlap_checks::rect(&node);
        if let Some((left, top, _, height)) = viewport(&node) {
            let below = top + height - 16. - y - h;
            if below < 0. || y < top {
                headless::wheel(left + 4., top + height * 0.6, if y < top { top + 16. - y } else { below });
            }
        } else {
            check(false, &format!("{id} is not on a page that scrolls"));
        }
        true
    }))
}

/// Clicks `id` where it is drawn.
pub(super) fn press(id: &'static str) -> Stage {
    (id, Box::new(move |_, w, elapsed| {
        if elapsed < Duration::from_millis(250) {
            return false;
        }
        crate::org_view::check::click(w, id);
        headless::pointer_exit();
        true
    }))
}
