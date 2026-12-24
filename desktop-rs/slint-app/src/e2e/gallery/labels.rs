//! Compare the full label with its visible box using the very same
//! font and weight used to paint it. Elided words still have a complete
//! accessible name, so a text lookup alone would miss these regressions.
use super::*;
use crate::AppWindow;
use i_slint_core::{item_tree::ItemRc, window::WindowInner};

fn fits(label: &ItemRc, words: &str) -> bool {
    let bounds = row_overlap_checks::rect(label);
    let natural = options::text_size(label, words);
    eprintln!("label {words:?} needs {natural:?} in {bounds:?}");
    natural.is_some_and(|(width, height)| width <= bounds.2 + 1. && height <= bounds.3 + 1.)
}

pub(in crate::e2e) fn quota(w: &AppWindow) {
    let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let Some(row) = chrome_layout_checks::descendant(&tree, "sidebar-row:rachel") else {
        return check(
            false,
            "the selected chat stays visible with a quota warning",
        );
    };
    let label = |id: &str, words: &str| {
        let item = chrome_layout_checks::descendant(&row, id)?;
        let area = row_overlap_checks::rect(&item);
        (item.is_visible() && fits(&item, words) && within(&area, &row_overlap_checks::rect(&row)))
            .then_some(area)
    };
    let name = label("sidebar-name:rachel", "Rachel");
    let warning = label("fleet-issue:rachel", "Quota reached");
    check(
        name.zip(warning)
            .is_some_and(|(a, b)| a.1 + a.3 <= b.1 || a.0 + a.2 <= b.0 || b.0 + b.2 <= a.0),
        &format!("full chat name {name:?} and quota warning {warning:?} both fit"),
    );
}

/// Measure the visible result by ID. Another row can show the same
/// shortcut or value with different space available.
pub(in crate::e2e) fn chip(w: &AppWindow, id: &str, text: &str) {
    use beauty_compiler::geometry::Box2;
    let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let Some(chip) = chrome_layout_checks::descendant(&tree, id) else {
        return check(false, &format!("missing {id}"));
    };
    let (x, y, width, height) = row_overlap_checks::rect(&chip);
    let area = Box2(x, y, width, height);
    let shaped = options::text_size(&chip, text);
    check(
        chip.is_visible()
            && shaped.is_some_and(|s| area.fits_choice(s))
            && errorbar::label_bounds(&chip, text).is_some(),
        &format!("{id} {text:?} fits with horizontal and vertical padding {shaped:?} in {area:?}"),
    );
}

/// The first command shows its key.
pub(super) fn guide(w: &AppWindow) {
    let first = w.get_switcher_rows().row_data(0).expect("first command");
    chip(w, "switcher-key:0", &first.key);
}
