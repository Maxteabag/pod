//! Follow the focused query as the switcher narrows, including an edit
//! after a pointer hit in text that initially lay beyond the right inset.
use super::*;
use chrome_layout_checks::ancestors;
use i_slint_core::items::{TextCursorAffinity, TextInput};
use row_overlap_checks::rect;

const QUERY: &str = "transcription engine";

fn measure(w: &crate::AppWindow, text: &str, at: usize) -> Option<(f32, f32, bool)> {
    let node = WindowInner::from_pub(w.window())
        .focus_item
        .borrow()
        .upgrade()?;
    let field = node.downcast::<TextInput>()?;
    let input = field.as_pin_ref();
    if !input.has_focus() || input.text() != text || w.get_switcher_query() != text {
        return None;
    }
    let font = input.font_size().get();
    check(
        (font - 14. * 1.8).abs() < 0.01,
        &format!("focused query uses 180% of the 14 px control font, got {font}"),
    );
    let pos = rect(&node);
    let mut clips = ancestors(node.clone())
        .filter(|p| p.downcast::<Clip>().is_some_and(|c| c.as_pin_ref().clip()));
    let view = rect(&clips.next()?);
    let outer = rect(&clips.next()?);
    let adapter = node.window_adapter()?;
    let cursor = |i| {
        let box_ = adapter.renderer().text_input_cursor_rect_for_byte_offset(
            input,
            &node,
            i,
            TextCursorAffinity::NextCharacter,
        );
        (
            pos.0 + box_.origin.x,
            pos.1 + box_.origin.y,
            box_.size.width,
            box_.size.height,
        )
    };
    let caret = cursor(at);
    let narrow = w
        .window()
        .size()
        .to_logical(w.window().scale_factor())
        .width
        == 320.;
    let pan = view.0 - pos.0;
    check(
        if narrow && at != 0 {
            pan > 1.
        } else {
            pan.abs() < 0.51
        },
        &format!("query text shifted by {pan} at byte {at} inside {view:?}"),
    );
    let selection = input.selection_anchor_and_cursor();
    check(
        selection == (at, at)
            && within(&caret, &view)
            && view.0 >= outer.0 + 29.5
            && view.0 + view.2 <= outer.0 + outer.2 - 35.5,
        &format!(
            "query selection {selection:?} at byte {at}, caret {caret:?} inside {view:?} clear of search and clear controls {outer:?}"
        ),
    );
    // This fixture is ASCII. Measure a different four-letter span at
    // Home so the first and last characters must both be reachable.
    let start = if at == 0 { 0 } else { text.len() - 4 };
    let left = cursor(start);
    let right = cursor(start + 4);
    let scale = w.window().scale_factor();
    let px = |x: f32| (x * scale).round() as u32;
    let edges = std::array::from_fn(|i| px(cursor(start + i).0));
    let omit = px(caret.0).saturating_sub(1)..px(caret.0 + caret.2.max(1.)) + 1;
    let palette = w.global::<crate::Palette>();
    let rgb = |color: slint::Color| [color.red(), color.green(), color.blue()];
    let span = (left.0, left.1, right.0 - left.0, left.3);
    let fits = within(&span, &view);
    check(
        fits && field_ink::painted(
            &headless::frame_rgb(),
            edges,
            px(left.1)..px(left.1 + left.3),
            omit,
            rgb(palette.get_control()),
            rgb(palette.get_text()),
        ),
        &format!(
            "query shows all four letters of {:?} at {span:?} in {view:?}",
            &text[start..start + 4]
        ),
    );
    Some((left.0 + 0.5, left.1 + left.3 / 2., fits))
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push((
        "shrink the active query",
        Box::new(|_, w, t| {
            if t < Duration::from_millis(350) || measure(w, QUERY, QUERY.len()).is_none() {
                return false;
            }
            let size = w.window().size().to_logical(w.window().scale_factor());
            check(
                size.width == 480.
                    && size.height == 480.
                    && preset() == "hacker"
                    && (w.global::<crate::Look>().get_unit() - 1.8).abs() < 0.001,
                "Hacker starts at 480 by 480 with 180% interface text",
            );
            w.window().set_size(slint::LogicalSize::new(320., 560.));
            true
        }),
    ));
    for (name, text, at) in [
        ("query-shrunk", QUERY, QUERY.len()),
        ("query-home", QUERY, 0),
        ("query-end", QUERY, QUERY.len()),
        ("query-edited", "transcription engin", QUERY.len() - 1),
        ("query-retyped", QUERY, QUERY.len()),
    ] {
        let out = out.to_owned();
        stages.push((
            name,
            Box::new(move |_, w, t| {
                if t < Duration::from_millis(350) {
                    return false;
                }
                let Some((x, y, fits)) = measure(w, text, at) else {
                    return false;
                };
                let size = w.window().size().to_logical(w.window().scale_factor());
                check(
                    size.width == 320. && size.height == 560.,
                    "the narrow query window is 320 by 560",
                );
                shot(&out, name);
                match name {
                    "query-shrunk" => headless::press(Key::Home),
                    "query-home" => headless::press(Key::End),
                    "query-end" => headless::press(Key::Backspace),
                    "query-edited" => {
                        headless::press_with(&[Key::Control], "a");
                        headless::type_text(QUERY);
                    }
                    _ => {
                        // A failed geometry check must not click outside the popup.
                        if fits {
                            headless::click(x, y);
                            headless::type_text("x");
                            check(
                                w.get_switcher_query() == "transcription enxgine",
                                "a click in the visible suffix inserts at its original offset",
                            );
                            headless::press(Key::Backspace);
                        }
                        headless::press(Key::End);
                        w.window().set_size(slint::LogicalSize::new(480., 480.));
                    }
                }
                true
            }),
        ));
    }
    stages.push((
        "verify the restored query",
        Box::new(|_, w, t| {
            t >= Duration::from_millis(350) && measure(w, QUERY, QUERY.len()).is_some()
        }),
    ));
}
