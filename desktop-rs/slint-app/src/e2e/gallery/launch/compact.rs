//! Exercise the actual launch sheet when an error competes with the contact list.
use super::*;
use crate::AppWindow;
use i_slint_core::{
    accessibility::AccessibleStringProperty as Property,
    item_tree::ItemRc,
    items::{ComplexText, Flickable, SimpleText},
    window::WindowInner,
};
use slint::platform::Key;

fn viewport_of(w: &AppWindow) -> Rect {
    let size = w.window().size().to_logical(w.window().scale_factor());
    (0., 0., size.width, size.height)
}

// A name can survive clipping. Read the item and every enclosing scroll area.
fn region(w: &AppWindow, matches: impl Fn(&ItemRc) -> bool) -> Option<(Rect, Vec<Rect>)> {
    let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let mut bounds = None;
    row_overlap_checks::visit(&root, &mut |item| {
        if bounds.is_some() {
            return true;
        }
        if matches(item) && item.is_visible() {
            let clips: Vec<_> = chrome_layout_checks::ancestors(item.clone())
                .filter(|p| p.downcast::<Flickable>().is_some())
                .map(|p| row_overlap_checks::rect(&p))
                .collect();
            if !clips.is_empty() {
                bounds = Some((row_overlap_checks::rect(item), clips));
            }
        }
        bounds.is_some()
    });
    bounds
}

fn contact(w: &AppWindow, index: usize) {
    let hub = w.global::<LaunchHub>();
    let card = hub.get_rows().row_data(index).expect("fixture contact");
    let bounds = region(w, |item| {
        item.accessible_string_property(Property::Label).as_ref() == Some(&card.name)
    });
    check(
        hub.get_current() == index as i32
            && bounds.as_ref().is_some_and(|(row, clips)| {
                row.3 > 0.
                    && within(row, &viewport_of(w))
                    && clips.iter().all(|clip| within(row, clip))
            }),
        &format!("selected contact {index} clears the scrolling edges {bounds:?}"),
    );
}

fn error_edge(w: &AppWindow, end: bool) {
    let message = w.global::<LaunchHub>().get_error();
    let bounds = region(w, |item| {
        item.downcast::<SimpleText>()
            .is_some_and(|t| t.as_pin_ref().text() == message)
            || item
                .downcast::<ComplexText>()
                .is_some_and(|t| t.as_pin_ref().text() == message)
    });
    let clip = bounds.as_ref().map(|(_, clips)| clips[0]);
    check(
        bounds.as_ref().is_some_and(|(text, clips)| {
            let viewport = clips[0];
            let delta = text.1 - viewport.1 + if end { text.3 - viewport.3 } else { 0. };
            message.ends_with("10 of 10. Choose a writable project folder.")
                && text.3 > viewport.3
                && viewport.3 >= 20.
                && delta.abs() <= 1.
                && within(&viewport, &viewport_of(w))
        }),
        &format!(
            "scrolling the long error reaches its {} {bounds:?}",
            if end { "last line" } else { "first line" }
        ),
    );
    if !end && let Some((x, y, width, height)) = clip {
        headless::wheel(x + width / 2., y + height / 2., -1600.);
    }
}

fn focus(w: &AppWindow, label: &str) {
    let inner = WindowInner::from_pub(w.window());
    let focused = inner.focus_item.borrow().upgrade();
    check(
        focused.is_some_and(|item| {
            let field = row_overlap_checks::rect(&item);
            let ancestry = || chrome_layout_checks::ancestors(item.clone());
            within(&field, &viewport_of(w))
                && ancestry().any(|p| {
                    p.accessible_string_property(Property::Label).as_deref() == Some(label)
                })
                && ancestry()
                    .filter(|p| p.downcast::<Flickable>().is_some())
                    .all(|p| within(&field, &row_overlap_checks::rect(&p)))
        }),
        &format!(
            "visible keyboard focus on {label}: {}",
            crate::platform::keyboard::focus_described(w.window())
        ),
    );
}

fn actions(w: &AppWindow) -> Option<Rect> {
    let label = w.global::<LaunchHub>().get_confirm_label();
    let actions = labelled("Cancel").zip(labelled(&label));
    let screen = viewport_of(w);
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
                        .is_some_and(|(b, p)| within(&b, &p) && within(&p, &viewport_of(w))),
                    &format!("{id} {target:?} in {panel:?}"),
                );
            }
            if let Some((x, y, width, height)) = panel {
                headless::wheel(x + width / 2., y + height * 0.75, -1800.);
            }
        },
    ));
    stages.push((
        "last starter",
        Box::new(|_, w, t| {
            if t < Duration::from_millis(400) {
                return false;
            }
            let bounds = region(w, |item| {
                row_overlap_checks::id_of(item).as_deref() == Some("instant-starter-4")
            });
            check(
                bounds.as_ref().is_some_and(|(starter, clips)| {
                    let stage = clips[0];
                    within(starter, &stage) && stage.0 + stage.2 >= starter.0 + starter.2 + 10.
                }),
                &format!("scrolling reveals the last starter clear of the track {bounds:?}"),
            );
            check(
                native_ui_checks::click("instant-more-options"),
                "open the full sheet",
            );
            true
        }),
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
            actions(w);
            error_edge(w, false);
        },
    ));
    stages.push(capture(
        out,
        "error-end",
        |_| true,
        |w| {
            contact(w, 3);
            error_edge(w, true);
            actions(w);
            headless::press_with(&[Key::Shift], Key::Backtab);
        },
    ));
    stages.push((
        "shorten the sheet with Effort focused",
        Box::new(|_, w, t| {
            if t < Duration::from_millis(300) {
                return false;
            }
            w.window()
                .set_size(slint::LogicalSize::new(viewport_of(w).2, 350.));
            true
        }),
    ));
    stages.push((
        "tab back into search",
        Box::new(|_, w, t| {
            if t < Duration::from_millis(350) {
                return false;
            }
            focus(w, "Effort");
            headless::press(Key::Tab);
            true
        }),
    ));
    stages.push((
        "keep the active contact with search",
        Box::new(|_, w, t| {
            if t < Duration::from_millis(350) {
                return false;
            }
            focus(w, "Search contacts");
            contact(w, 3);
            if let Some(b) = actions(w) {
                headless::click(b.0 + b.2 / 2., b.1 + b.3 / 2.);
            }
            true
        }),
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
