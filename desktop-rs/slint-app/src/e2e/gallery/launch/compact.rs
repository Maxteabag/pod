//! Exercise the actual launch sheet when an error competes with the contact list.
use super::*;
use crate::AppWindow;
use i_slint_core::{
    accessibility::AccessibleStringProperty as Property, item_tree::ItemRc, items::Flickable,
    window::WindowInner,
};
use slint::platform::Key;

fn viewport(w: &AppWindow) -> Rect {
    let size = w.window().size().to_logical(w.window().scale_factor());
    (0., 0., size.width, size.height)
}

// An accessible name can survive a partial clip. The whole selected row
// needs to be visible, including after the keyboard moves down the list.
fn contact(w: &AppWindow, index: usize) {
    let hub = w.global::<LaunchHub>();
    let card = hub.get_rows().row_data(index).expect("fixture contact");
    let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let mut bounds = None;
    row_overlap_checks::visit(&root, &mut |item| {
        if item.accessible_string_property(Property::Label).as_ref() == Some(&card.name)
            && item.is_visible()
        {
            let row = row_overlap_checks::rect(item);
            let clips: Vec<_> = chrome_layout_checks::ancestors(item.clone())
                .filter(|p| p.downcast::<Flickable>().is_some())
                .map(|p| row_overlap_checks::rect(&p))
                .collect();
            if !clips.is_empty() {
                bounds = Some((row, clips));
            }
        }
        bounds.is_some()
    });
    check(
        hub.get_current() == index as i32
            && bounds.as_ref().is_some_and(|(row, clips)| {
                row.3 > 0.
                    && within(row, &viewport(w))
                    && clips.iter().all(|clip| within(row, clip))
            }),
        &format!("selected contact {index} clears the scrolling edges {bounds:?}"),
    );
}

fn actions(w: &AppWindow) -> Option<Rect> {
    let label = w.global::<LaunchHub>().get_confirm_label();
    let actions = labelled("Cancel").zip(labelled(&label));
    let screen = viewport(w);
    check(
        actions.is_some_and(|(cancel, submit)| {
            [cancel, submit]
                .iter()
                .all(|b| within(b, &screen) && b.3 >= 28. && b.1 + b.3 <= screen.3 - 26.)
                && cancel.0 + cancel.2 + 5. <= submit.0
        }),
        &format!("Cancel and {label} fit side by side above the lower rim {actions:?}"),
    );
    actions.map(|(cancel, _)| cancel)
}

pub(in crate::e2e::gallery) fn stages(stages: &mut Vec<Stage>, out: &str) {
    fixture(stages);
    stages.push(capture(
        out,
        "new-chat",
        |w| w.global::<LaunchHub>().get_instant_open(),
        |w| {
            let panel = native_ui_checks::element("instant-new-chat-canvas").map(|e| rect(&e));
            for id in [
                "instant-harness-pill",
                "instant-directory-pill",
                "instant-more-options",
                "instant-close",
            ] {
                let target = native_ui_checks::element(id).map(|e| rect(&e));
                check(
                    target
                        .zip(panel)
                        .is_some_and(|(b, p)| within(&b, &p) && within(&p, &viewport(w))),
                    &format!("{id} {target:?} in {panel:?}"),
                );
            }
            check(
                native_ui_checks::click("instant-more-options"),
                "open the full sheet",
            );
        },
    ));
    stages.push((
        "open model settings",
        Box::new(|_, w, t| {
            let hub = w.global::<LaunchHub>();
            if t < Duration::from_millis(250)
                || w.get_overlay() != "new-session"
                || hub.get_rows().row_count() < 4
            {
                return false;
            }
            hub.invoke_choose_provider(1);
            hub.invoke_toggle_edit_model();
            hub.invoke_model_chosen(1);
            true
        }),
    ));
    stages.push(capture(
        out,
        "contacts",
        |w| w.global::<LaunchHub>().get_editing_model(),
        |w| {
            contact(w, 0);
            actions(w);
            for _ in 0..3 {
                headless::press(Key::DownArrow);
            }
        },
    ));
    stages.push((
        "show a long launch error",
        Box::new(|_, w, t| {
            if t < Duration::from_millis(300) {
                return false;
            }
            contact(w, 3);
            // Only the error text is injected. Keep the chosen contact, model
            // editor and keyboard focus while the viewport shortens.
            w.global::<LaunchHub>().set_error(
                (1..=10)
                    .map(|i| format!("Check {i:02} of 10. Choose a writable project folder."))
                    .collect::<Vec<_>>()
                    .join("\n")
                    .into(),
            );
            true
        }),
    ));
    stages.push(capture(
        out,
        "launch-error",
        |_| true,
        |w| {
            check(
                !w.global::<LaunchHub>().get_error().is_empty(),
                "error still visible",
            );
            contact(w, 3);
            if let Some(b) = actions(w) {
                headless::wheel(b.0, b.1 - 28., -1600.);
            }
        },
    ));
    stages.push(capture(
        out,
        "error-end",
        |_| true,
        |w| {
            contact(w, 3);
            if let Some(b) = actions(w) {
                headless::click(b.0 + b.2 / 2., b.1 + b.3 / 2.);
            }
        },
    ));
    stages.push((
        "confirm pointer dismissal",
        Box::new(|_, w, t| {
            if t < Duration::from_millis(350) {
                return false;
            }
            check(
                w.get_overlay().is_empty(),
                "Cancel remains clickable after scrolling the error",
            );
            true
        }),
    ));
}
