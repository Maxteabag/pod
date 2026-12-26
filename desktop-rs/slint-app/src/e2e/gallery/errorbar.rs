use super::*;
use crate::AppWindow;
use i_slint_core::{
    item_rendering::{RenderString, RenderText},
    item_tree::ItemRc,
    items::{ComplexText, SimpleText, TextWrap},
    lengths::LogicalLength,
    window::WindowInner,
};
use row_overlap_checks::{id_of, rect as bounds, visit};
use slint::platform::Key;

const COPY: &str = "error-action:copy_details:marker-u3";

fn find(root: &ItemRc, id: &str) -> Option<ItemRc> {
    let mut found = None;
    visit(root, &mut |item| {
        if found.is_some() || !item.is_visible() {
            return true;
        }
        if id_of(item).as_deref() == Some(id) {
            found = Some(item.clone());
            return true;
        }
        false
    });
    found
}

// An accessible name survives clipping. Shape the actual text in its own font.
pub(in crate::e2e) fn label_bounds(button: &ItemRc, label: &str) -> Option<Rect> {
    label_item(button, label).as_ref().map(bounds)
}

pub(in crate::e2e) fn label_item(button: &ItemRc, label: &str) -> Option<ItemRc> {
    let mut matched = None;
    visit(button, &mut |item| {
        let area = bounds(item);
        // `visible:` wraps its element in an item without a size. Rounding can
        // put that point just outside a list whose content is inside it, so
        // its children answer for themselves.
        if area.2 > 0. && area.3 > 0. && !item.is_visible() {
            return true;
        }
        let measure = |text: std::pin::Pin<&dyn RenderString>, wrap: TextWrap| {
            let width = (wrap != TextWrap::NoWrap).then(|| LogicalLength::new(area.2));
            item.window_adapter().is_some_and(|adapter| {
                let size = adapter.renderer().text_size(text, item, width, wrap);
                // Slint measures the advance of the space at a soft break
                // even though that trailing space paints no ink. Only allow
                // that one space on wrapped lines with no oversized word.
                // Delivery also checks both painted margins in the popup.
                let fits_width = size.width <= area.2 + 1.
                    || (wrap == TextWrap::WordWrap
                        && label.contains(' ')
                        && adapter.renderer().text_content_widths(text, item)
                            .is_some_and(|w| w.min.get() <= area.2 + 1.)
                        && size.width <= area.2 + 1.
                            + adapter.renderer().char_size(
                                text.font_request(item), text.line_height_factor(), ' '
                            ).width);
                let fits = within(&area, &bounds(button))
                    && fits_width && size.height <= area.3 + 1.;
                if !fits {
                    eprintln!("label overflow {label:?}, measured {size:?}, text box {area:?}, button {:?}", bounds(button));
                }
                fits
            })
        };
        if let Some(t) = item.downcast::<SimpleText>() {
            let t = t.as_pin_ref();
            if t.text() == label && measure(t, RenderText::wrap(t)) {
                matched = Some(item.clone());
            }
        } else if let Some(t) = item.downcast::<ComplexText>() {
            let t = t.as_pin_ref();
            if t.text() == label && measure(t, RenderText::wrap(t)) {
                matched = Some(item.clone());
            }
        }
        matched.is_some()
    });
    matched
}

fn inspect(w: &AppWindow, share: f32, scene: &str, copy_height: &Cell<Option<f32>>) {
    let root = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let pane = w
        .get_panes()
        .iter()
        .find(|p| p.shown && p.session == "rachel");
    let Some(pane) = pane else {
        return check(false, "missing Rachel pane");
    };
    check(
        (pane.width - share).abs() < 0.001,
        "Rachel has the requested split",
    );
    let Some(chat) = find(&root, &format!("chat:{}", pane.id)) else {
        return check(false, "missing chat");
    };
    let Some(card) = find(&chat, "error-card:marker-u3") else {
        return check(false, "missing failure card");
    };
    let sentence = find(&card, "error-sentence:marker-u3");
    let count = find(&card, "error-count:marker-u3");
    let words = card.accessible_string_property(
        i_slint_core::accessibility::AccessibleStringProperty::Label,
    ).unwrap_or_default();
    let text = sentence.as_ref().and_then(|s| label_bounds(s, &words));
    let badge = count.as_ref().map(bounds);
    check(
        text.zip(badge).is_some_and(|(t, b)| {
            within(&t, &bounds(&card)) && within(&b, &bounds(&card))
                && (t.0 + t.2 <= b.0 || b.1 + b.3 <= t.1)
        }),
        &format!("the full sentence {text:?} clears the repeat badge {badge:?} inside {:?}", bounds(&card)),
    );
    let mut buttons: Vec<Rect> = Vec::new();
    for (id, label) in [
        (
            "error-action:fresh_retry:marker-u3",
            "New session, try again",
        ),
        (
            "error-action:switch_model:marker-u3",
            "Switch provider or model",
        ),
        (COPY, "Copy diagnostics"),
        ("error-details:marker-u3", "Details"),
    ] {
        let Some(button) = find(&card, id) else {
            check(false, &format!("missing {id}"));
            continue;
        };
        let area = bounds(&button);
        let separate = buttons
            .iter()
            .all(|b| b.0 + b.2 <= area.0 || b.1 + b.3 <= area.1);
        check(
            separate
                && within(&area, &bounds(&card))
                && within(&area, &bounds(&chat))
                && label_bounds(&button, label).is_some(),
            &format!(
                "{label} fits its target {area:?}, card {:?} and chat {:?}",
                bounds(&card),
                bounds(&chat)
            ),
        );
        if scene == "errorbar-copied" && id == COPY {
            check(
                copy_height.get().is_some_and(|before| (before - area.3).abs() <= 1.),
                &format!("copy confirmation preserves button height {:?} to {}", copy_height.get(), area.3),
            );
        }
        if scene == "errorbar-narrow" && id == COPY && within(&area, &bounds(&chat)) {
            copy_height.set(Some(area.3));
            headless::click(area.0 + area.2 / 2., area.1 + area.3 / 2.);
        }
        buttons.push(area);
    }
    if scene == "errorbar-copied" {
        let note = find(&card, "error-note:marker-u3");
        check(
            note.is_some_and(|n| {
                within(&bounds(&n), &bounds(&card))
                    && n.accessible_string_property(
                        i_slint_core::accessibility::AccessibleStringProperty::Label,
                    )
                    .as_deref()
                        == Some("Diagnostics copied")
            }),
            "Copy responds inside the inspected pane",
        );
    }
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push((
        "load failed turn",
        Box::new(|_, _, _| {
            let turns = turn_error_checks::rows_through("marker-u3");
            check(
                control(
                    "/__control/turns",
                    &serde_json::json!({"session":"rachel", "turns":turns}),
                )
                .is_ok(),
                "load invalid_request failures",
            );
            true
        }),
    ));
    stages.push((
        "split failed turn",
        Box::new(|_, _, elapsed| {
            if native_ui_checks::element("error-card:marker-u3").is_none()
                && elapsed < Duration::from_secs(8)
            {
                return false;
            }
            headless::press_with(&[Key::Control, Key::Alt], "v");
            true
        }),
    ));
    let copy_height = Rc::new(Cell::new(None));
    for name in ["errorbar-half", "errorbar-narrow", "errorbar-copied"] {
        let copy_height = copy_height.clone();
        let out = out.to_owned();
        stages.push((
            name,
            Box::new(move |_, w, elapsed| {
                if elapsed < Duration::from_millis(400) {
                    return false;
                }
                shot(&out, name);
                inspect(w, if name == "errorbar-half" { 0.5 } else { 0.3 }, name, &copy_height);
                if name == "errorbar-half"
                    && let Some(split) = w.get_splits().row_data(0)
                {
                    w.invoke_resize_split(split.id, 0.3);
                }
                true
            }),
        ));
    }
}
