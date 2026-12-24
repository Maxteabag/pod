//! Two real setting values share every character up to the final qualifier.
//! Exercise adjustment in place against the isolated switcher fixture.
mod query;

use super::*;
use beauty_compiler::geometry::Box2;
use clarp_core::transcription::{ENGINE_GEMINI_SMART, ENGINE_GEMINI_VERBATIM, SETTINGS_PATH};
use i_slint_core::{
    item_tree::ItemRc,
    items::{Clip, Flickable},
    window::WindowInner,
};
use slint::platform::Key;

const PLAIN: &str = "Gemini Transcribe 1";
const SMART: &str = "Gemini Transcribe 1 (Smart)";

fn bounds((x, y, width, height): Rect) -> Box2 {
    Box2(x, y, width, height)
}

fn fully_visible(item: &ItemRc, scale: f32) -> Option<Box2> {
    let area = bounds(row_overlap_checks::rect(item));
    chrome_layout_checks::ancestors(item.clone())
        .filter(|node| {
            node.downcast::<Clip>()
                .is_some_and(|c| c.as_pin_ref().clip())
        })
        .all(|clip| bounds(row_overlap_checks::rect(&clip)).shows(Some(area), scale))
        .then_some(area)
}

/// The engine changes behind the open palette, as it does on another device.
fn next_engine(app: &crate::App, w: &crate::AppWindow, delta: i32) {
    use crate::catalogue::setting;
    let row = app.switcher.borrow().items[w.get_switcher_current() as usize].clone();
    let id = row.target.trim_start_matches("settingpicker:").to_owned();
    check(setting(&id).is_some(), "the row is a setting");
    crate::settings_view::change(&app_now(), w, &id, delta);
    crate::commands::refresh_switcher(app, w);
}

fn name_and_value(w: &crate::AppWindow, name: &str, value: &str) {
    let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let id = format!("switcher-value:{}", w.get_switcher_current());
    let Some(chip) = chrome_layout_checks::descendant(&tree, &id) else {
        return check(false, "the engine value is visible");
    };
    let scale = w.window().scale_factor();
    let Some(area) = fully_visible(&chip, scale) else {
        return check(false, "the full engine chip clears every clip");
    };
    let visible_label =
        |owner: &ItemRc, text: &str| fully_visible(&errorbar::label_item(owner, text)?, scale);
    let label = visible_label(&chip, value);
    // The short name fits a single line down to the 320px gallery case.
    // Only the qualified name may wrap, with both original insets.
    if value == SMART
        && let Some((width, height)) = options::text_size(&chip, value)
        && width + 16. > area.2
    {
        check(
            chip.is_visible()
                && label.is_some_and(|b| {
                    area.shows_choice(b, 8., scale) && area.fits_choice((b.2, 2. * height))
                }),
            &format!("the full wrapped {value:?} {label:?} fits in {area:?}"),
        );
    } else {
        check(
            label.is_some(),
            "the complete one-line value clears every clip",
        );
        labels::chip(w, &id, value);
    }
    // The final delegate root before the list contains the whole result,
    // including the value.
    let Some(row) = chrome_layout_checks::ancestors(chip.clone())
        .take_while(|node| node.downcast::<Flickable>().is_none())
        .filter(ItemRc::is_root)
        .last()
    else {
        return check(false, "the value belongs to a result row");
    };
    let Some(list) = chrome_layout_checks::ancestors(row.clone())
        .find(|node| node.downcast::<Flickable>().is_some())
    else {
        return check(false, "the value belongs to the results list");
    };
    let viewport = bounds(row_overlap_checks::rect(&list));
    let Some(frame) = fully_visible(&row, scale) else {
        return check(false, "the selected engine row clears every clip");
    };
    let offset = list
        .downcast::<Flickable>()
        .unwrap()
        .as_pin_ref()
        .content_y()
        .get();
    let index = w.get_switcher_current();
    let scrolled = (index + 1) as f32 * frame.3 > viewport.3 + 1.;
    check(
        viewport.shows(Some(frame), scale)
            && bounds(row_overlap_checks::rect(&tree)).shows(Some(frame), scale)
            && (!scrolled || offset < -1.),
        &format!("selected row {index} {frame:?} inside {viewport:?} at offset {offset}"),
    );
    let name_area = visible_label(&row, name);
    check(
        visible_label(&row, "−  +").is_none(),
        "a list of engines has no minus and plus",
    );
    check(
        name_area.is_some_and(|a| {
            a.separates(area, 4.)
                && [a, area]
                    .into_iter()
                    .all(|item| frame.shows(Some(item), scale))
        }),
        &format!("the full setting name {name_area:?} and {value:?} {area:?} fit in {viewport:?}"),
    );
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str, fit: bool) {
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
    if fit {
        query::stages(stages, out);
    }
    for (frame, value, requested, writes_expected) in [
        ("value-01", PLAIN, ENGINE_GEMINI_VERBATIM, 0),
        ("value-02", SMART, ENGINE_GEMINI_SMART, 1),
        ("value-03-compact", SMART, ENGINE_GEMINI_SMART, 1),
        ("wide list", SMART, ENGINE_GEMINI_SMART, 1),
        ("narrow list again", SMART, ENGINE_GEMINI_SMART, 1),
        ("value-short", SMART, ENGINE_GEMINI_SMART, 1),
        ("value-04-compact", PLAIN, ENGINE_GEMINI_VERBATIM, 2),
    ] {
        let multiple = !matches!(frame, "value-01" | "value-02");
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
                    if elapsed < Duration::from_millis(250) || index < 2 {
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
        if frame == "value-04-compact" {
            stages.push((
                "move back to the engine before stepping it down",
                Box::new(|app, w, elapsed| {
                    if elapsed < Duration::from_millis(250) {
                        return false;
                    }
                    let rows = w.get_switcher_rows();
                    let next = (w.get_switcher_current() + 1) as usize;
                    if rows
                        .row_data(next)
                        .is_none_or(|row| row.label != "Transcription engine")
                    {
                        return false;
                    }
                    headless::press(Key::DownArrow);
                    check(
                        w.get_switcher_current() as usize == next,
                        "Down returns to the engine",
                    );
                    next_engine(app, w, -1);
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
                let query_matches = if multiple {
                    index >= 2 && w.get_switcher_query() == "engine"
                } else {
                    index == 0 && w.get_switcher_query() == "transcription engine"
                };
                check(
                    selected.setting
                        && !selected.adjustable
                        && query_matches
                        && selected.label == "Transcription engine",
                    "the same engine setting is selected",
                );
                name_and_value(w, &selected.label, value);
                if frame.starts_with("value-") {
                    shot(&out, frame);
                }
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
                    "only the change itself reaches the private Host",
                );
                match frame {
                    "value-01" => next_engine(app, w, 1),
                    "value-02" => {
                        headless::press_with(&[Key::Control], "a");
                        headless::type_text("engine");
                    }
                    "value-03-compact" => w.window().set_size(slint::LogicalSize::new(1280., 800.)),
                    "wide list" => w.window().set_size(slint::LogicalSize::new(400., 520.)),
                    "narrow list again" => w.window().set_size(slint::LogicalSize::new(400., 300.)),
                    "value-short" => headless::press(Key::UpArrow),
                    _ => headless::press(Key::Escape),
                }
                true
            }),
        ));
    }
}
