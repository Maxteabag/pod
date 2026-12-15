//! Two real setting values share every character up to the final qualifier.
//! Exercise adjustment in place against the isolated switcher fixture.
use super::*;
use beauty_compiler::geometry::Box2;
use clarp_core::transcription::{ENGINE_GEMINI_SMART, ENGINE_GEMINI_VERBATIM, SETTINGS_PATH};
use i_slint_core::{item_tree::ItemRc, items::Flickable, window::WindowInner};
use slint::platform::Key;

fn bounds((x, y, width, height): Rect) -> Box2 {
    Box2(x, y, width, height)
}

fn name_and_value(w: &crate::AppWindow, name: &str, value: &str) {
    let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let id = format!("switcher-value:{}", w.get_switcher_current());
    let Some(chip) = chrome_layout_checks::descendant(&tree, &id) else {
        return check(false, "the engine value is visible");
    };
    let area = bounds(row_overlap_checks::rect(&chip));
    let scale = w.window().scale_factor();
    // Only accept a narrower chip if the actual renderer can fit the complete
    // string with wrapping, two lines of height and both original insets.
    if let Some((width, height)) = options::text_size(&chip, value)
        && width + 16. > area.2
    {
        let label = errorbar::label_bounds(&chip, value).map(bounds);
        check(
            chip.is_visible()
                && label.is_some_and(|b| {
                    area.shows_choice(b, 8., scale) && area.fits_choice((b.2, 2. * height))
                }),
            &format!("the full wrapped {value:?} {label:?} fits in {area:?}"),
        );
    } else {
        labels::chip(w, &id, value);
    }
    let Some(list) =
        chrome_layout_checks::ancestors(chip).find(|node| node.downcast::<Flickable>().is_some())
    else {
        return check(false, "the value belongs to the results list");
    };
    let viewport = bounds(row_overlap_checks::rect(&list));
    let name_area = errorbar::label_bounds(&list, name).map(bounds);
    let steps = errorbar::label_bounds(&list, "−  +").map(bounds);
    check(
        name_area.zip(steps).is_some_and(|(a, b)| {
            a.separates(area, 4.)
                && b.separates(area, 4.)
                && a.separates(b, 0.)
                && [a, b, area].into_iter().all(|item| {
                    viewport.shows(Some(item), scale)
                        && bounds(row_overlap_checks::rect(&tree)).shows(Some(item), scale)
                })
        }),
        &format!(
            "the full setting name {name_area:?}, hints {steps:?} and {value:?} {area:?} fit in {viewport:?}"
        ),
    );
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push((
        "open the palette with both choices available",
        Box::new(|app, _, _| {
            let ready = {
                let engine = app.engine.borrow();
                engine.parsed_transcription_capabilities().engine == ENGINE_GEMINI_VERBATIM
            };
            if ready {
                headless::press_with(&[Key::Control], "k");
            }
            ready
        }),
    ));
    stages.push((
        "filter the full catalog",
        Box::new(|_, w, elapsed| {
            if !w.get_switcher_open() || elapsed < Duration::from_millis(250) {
                return false;
            }
            headless::type_text("transcription engine");
            true
        }),
    ));
    let plain = "Gemini Transcribe 1";
    let smart = "Gemini Transcribe 1 (Smart)";
    for (frame, value, requested, writes_expected) in [
        ("value-01", plain, ENGINE_GEMINI_VERBATIM, 0),
        ("value-02", smart, ENGINE_GEMINI_SMART, 1),
        ("value-03-compact", smart, ENGINE_GEMINI_SMART, 1),
        ("value-04-compact", plain, ENGINE_GEMINI_VERBATIM, 2),
    ] {
        let compact = frame.ends_with("-compact");
        if frame == "value-03-compact" {
            // Shrinking a list can leave its old offset between rows. Keep
            // the same setting selected below two other matching engines.
            stages.push((
                "select a later match before resizing",
                Box::new(|_, w, elapsed| {
                    let Some(index) = w
                        .get_switcher_rows()
                        .iter()
                        .position(|item| item.label == "Transcription engine")
                        .and_then(|i| i32::try_from(i).ok())
                    else {
                        return false;
                    };
                    if elapsed < Duration::from_millis(250) || index == 0 {
                        return false;
                    }
                    if w.get_switcher_current() != index {
                        headless::press(if w.get_switcher_current() < index {
                            Key::DownArrow
                        } else {
                            Key::UpArrow
                        });
                        return false;
                    }
                    w.window().set_size(slint::LogicalSize::new(400., 520.));
                    true
                }),
            ));
        }
        let out = out.to_owned();
        stages.push((
            frame,
            Box::new(move |app, w, elapsed| {
                let Ok(index) = usize::try_from(w.get_switcher_current()) else {
                    return false;
                };
                let Some(selected) = w.get_switcher_rows().row_data(index) else {
                    return false;
                };
                if !w.get_switcher_open()
                    || selected.value != value
                    || app.engine.borrow().host_status_loading()
                    || elapsed < Duration::from_millis(450)
                {
                    return false;
                }
                let query_matches = if compact {
                    index > 0 && w.get_switcher_query() == "engine"
                } else {
                    index == 0 && w.get_switcher_query() == "transcription engine"
                };
                check(
                    selected.adjustable
                        && query_matches
                        && selected.label == "Transcription engine",
                    "the same engine setting is selected",
                );
                name_and_value(w, &selected.label, value);
                shot(&out, frame);
                let writes = posts(SETTINGS_PATH);
                check(
                    writes.len() == writes_expected
                        && writes
                            .last()
                            .is_none_or(|entry| entry["body"]["engine"] == requested)
                        && app
                            .engine
                            .borrow()
                            .parsed_transcription_capabilities()
                            .engine
                            == requested,
                    "only the adjustment keys change the displayed engine on the private Host",
                );
                match frame {
                    "value-01" => headless::press("+"),
                    "value-02" => {
                        headless::press_with(&[Key::Control], "a");
                        headless::type_text("engine");
                    }
                    "value-03-compact" => headless::press("-"),
                    _ => headless::press(Key::Escape),
                }
                true
            }),
        ));
    }
}
