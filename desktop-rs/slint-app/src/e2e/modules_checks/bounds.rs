//! Probe the visible module cards, including their overlaid scroll thumb.
use crate::AppWindow;
use crate::e2e::{
    check,
    chrome_layout_checks::{ancestors, descendant},
    gallery::{
        edges,
        errorbar::{label_bounds, label_item},
        options::text_size,
    },
    row_overlap_checks::rect,
};
use beauty_compiler::geometry::Box2;
use i_slint_core::{
    item_tree::ItemRc,
    items::{BasicBorderRectangle, BorderRectangle, Clip, Flickable, TextInput},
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

// The policy can fit while reducing the title to a few pixels or zero. Inspect
// each visible text, including rows below the initial fold.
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
    for label in [&data.title, &data.status, &data.policy] {
        if label.is_empty() {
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
        return check(false, "the editor says when a janitor runs");
    };
    edges::gutter(&hook);
    let frame = find(window, "module-editor-model")
        .and_then(|input| ancestors(input).find(|it| radius(it).is_some()));
    let tree = ItemRc::new_root(WindowInner::from_pub(window.window()).component());
    let label = label_bounds(&tree, "Model");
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

// A field's ID belongs to its text input. Check the painted outline
// and all enabled clips between it and the window, including the scroll view.
fn visible(item: ItemRc, scale: f32) -> Option<Box2> {
    let (x, y, width, height) = rect(&item);
    let area = Box2(x, y, width, height);
    (item.is_visible()
        && ancestors(item)
            .filter(|parent| {
                parent.downcast::<Flickable>().is_some()
                    || parent
                        .downcast::<Clip>()
                        .is_some_and(|c| c.as_pin_ref().clip())
            })
            .all(|clip| {
                let (x, y, w, h) = rect(&clip);
                Box2(x, y, w, h).shows(Some(area), scale)
            }))
    .then_some(area)
}

pub(super) fn control(w: &AppWindow, id: &str) -> Option<Box2> {
    let item = find(w, id)?;
    let item = if item.downcast::<TextInput>().is_some() {
        ancestors(item).find(|it| radius(it).is_some())?
    } else {
        item
    };
    visible(item, w.window().scale_factor())
}

pub(super) fn compact_controls(w: &AppWindow, target: f32, sidebar: bool) {
    card(w);
    let scale = w.window().scale_factor();
    let size = w.window().size().to_logical(scale);
    let frame = Box2(0., 0., size.width, size.height);
    check(
        (size.width - target).abs() <= 0.51
            && w.get_sidebar_visible() == sidebar
            && super::item(w, "sidebar-row:rachel").is_none(),
        &format!("settings use {target}px without changing the sidebar preference"),
    );
    for id in ["settings-scope", "modules-refresh", "module-installation"] {
        let area = control(w, id);
        check(
            frame.pad(-3.).shows(area, scale),
            &format!("{id} inside the {target}px window at {area:?}"),
        );
    }
    for (id, title) in [
        ("capture", "Intention capture"),
        ("idle", "Idle intention check"),
    ] {
        let heading = find(w, &format!("module-edit:{id}")).and_then(|button| {
            let card =
                ancestors(button.clone()).find(|p| radius(p).is_some() && rect(p).3 > 64.)?;
            let label = visible(label_item(&card, title)?, scale)?;
            let (_, line) = text_size(&card, title)?;
            Some((label, line, visible(button, scale)?.0))
        });
        check(
            heading.is_some_and(|(b, line, button)| {
                frame.shows(Some(b), scale) && b.3 <= 2. * line + 2. && b.0 + b.2 + 4. <= button
            }),
            &format!("{title} stays within two lines and clears Edit at {target}px: {heading:?}"),
        );
    }
}
