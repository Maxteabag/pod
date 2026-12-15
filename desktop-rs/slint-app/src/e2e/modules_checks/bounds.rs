//! Probe the visible module cards, including their overlaid scroll thumb.
use crate::AppWindow;
use crate::e2e::{
    check,
    chrome_layout_checks::{ancestors, descendant},
    gallery::{edges, errorbar::label_bounds, options::text_size},
    row_overlap_checks::{rect, visit},
};
use beauty_compiler::geometry::Box2;
use i_slint_core::{
    item_tree::ItemRc,
    items::{BasicBorderRectangle, BorderRectangle, Flickable},
    window::WindowInner,
};
use slint::{ComponentHandle, Model};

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

// The policy and cost badges can both fit while reducing a title to
// a few pixels or zero. Inspect the visible text separately for all
// four roles, including rows below the initial fold.
pub(super) fn summary(window: &AppWindow, id: &str) {
    let Some(row) = find(window, &format!("module:{id}")) else {
        return check(false, "module summary is drawn");
    };
    let catalog = window.global::<crate::ModulesBridge>().get_catalogue();
    let data = catalog
        .iter()
        .find(|entry| entry.id.as_str() == id)
        .expect("fixture module");
    let (x, y, w, h) = rect(&row);
    let outer = Box2(x, y, w, h);
    let mut prior = Vec::new();
    edges::gutter(&row);
    for label in [&data.title, &data.status, &data.policy, &data.cost] {
        if label.is_empty() {
            check(false, &format!("missing fixture label on {id}"));
            continue;
        }
        let full = text_size(&row, label);
        let shown = label_bounds(&row, label).map(|(x, y, w, h)| Box2(x, y, w, h));
        check(
            outer.pad(-5.).shows(shown, window.window().scale_factor())
                && shown.zip(full).is_some_and(|(box_, (natural, line))| {
                    // The fixture labels should stay whole when the
                    // card is wide enough for them, even in a split.
                    (natural > w - 24. || (box_.2 + 1. >= natural && box_.3 <= line + 2.))
                        && prior.iter().all(|&other| box_.separates(other, 1.))
                }),
            &format!("module {id} {label:?} needs {full:?}, visible {shown:?} in {outer:?}"),
        );
        if let Some(shown) = shown {
            prior.push(shown);
        }
    }
}

pub(super) fn required_visible(window: &AppWindow) -> bool {
    let Some(row) = find(window, "module:goals") else {
        return false;
    };
    if let Some(view) = ancestors(row.clone()).find(|a| a.downcast::<Flickable>().is_some())
        && rect(&row).3 > rect(&view).3
    {
        check(
            false,
            &format!(
                "module:goals is taller than the whole viewport {:?} vs {:?}",
                rect(&row),
                rect(&view)
            ),
        );
        return true;
    }
    reveal(window, "module:goals")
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
    // Compact rows deliberately show two full-width lines in place of
    // badges. Require them both below the name and status. A wide row
    // must still pass the original badge corner and centering checks.
    if last.is_none() {
        let catalog = window.global::<crate::ModulesBridge>().get_catalogue();
        let data = catalog
            .iter()
            .find(|entry| entry.id == "intentions")
            .unwrap();
        let labels = [&data.title, &data.status, &data.policy, &data.cost];
        let [title, status, policy, cost] =
            labels.map(|text| text_size(&row, text).map_or(0., |(width, _)| width.ceil()));
        // Two card insets, a gap before each tag, and two insets per tag.
        let inline = 2. * 12. + title.max(status) + policy + cost + 6. * 8.;
        let lines = labels.map(|text| label_bounds(&row, text));
        check(
            inline > width - 0.51 && lines.windows(2).all(|pair|
                matches!(pair, [Some(a), Some(b)] if a.1 + a.3 <= b.1 && (a.0-b.0).abs() < 1.)),
            &format!("all four labels stack when {inline}px cannot fit in {width}px: {lines:?}"),
        );
        return;
    }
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
    let frame = find(window, "module-editor-model")
        .and_then(|input| ancestors(input).find(|it| radius(it).is_some()));
    let tree = ItemRc::new_root(WindowInner::from_pub(window.window()).component());
    let label = label_bounds(&tree, "Model override · locked by policy");
    check(
        label
            .zip(frame.as_ref().map(rect))
            .is_some_and(|(caption, field)| field.1 - caption.1 - caption.3 >= 3.9),
        &format!(
            "model caption {label:?} clears the field {:?}",
            frame.as_ref().map(rect)
        ),
    );
}
