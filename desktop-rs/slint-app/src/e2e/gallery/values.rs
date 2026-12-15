//! Two real setting values share every character up to the final qualifier.
//! Exercise adjustment in place against the isolated switcher fixture.
use super::*;
use clarp_core::transcription::{ENGINE_GEMINI_SMART, ENGINE_GEMINI_VERBATIM, SETTINGS_PATH};
use slint::platform::Key;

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
    for (frame, value, requested) in [
        ("value-01", "Gemini Transcribe 1", ENGINE_GEMINI_VERBATIM),
        (
            "value-02",
            "Gemini Transcribe 1 (Smart)",
            ENGINE_GEMINI_SMART,
        ),
    ] {
        let out = out.to_owned();
        stages.push((
            frame,
            Box::new(move |app, w, elapsed| {
                let Some(first) = w.get_switcher_rows().row_data(0) else {
                    return false;
                };
                if !w.get_switcher_open()
                    || first.value != value
                    || app.engine.borrow().host_status_loading()
                    || elapsed < Duration::from_millis(450)
                {
                    return false;
                }
                check(
                    first.adjustable
                        && w.get_switcher_current() == 0
                        && w.get_switcher_query() == "transcription engine"
                        && first.label == "Transcription engine",
                    "the same engine setting is selected",
                );
                labels::chip(w, "switcher-value:0", value);
                shot(&out, frame);
                let writes = posts(SETTINGS_PATH);
                if requested == ENGINE_GEMINI_VERBATIM {
                    check(
                        writes.is_empty(),
                        "browsing the engine setting makes no change",
                    );
                    headless::press("+");
                } else {
                    check(
                        writes.len() == 1
                            && writes[0]["body"]["engine"] == requested
                            && app
                                .engine
                                .borrow()
                                .parsed_transcription_capabilities()
                                .engine
                                == requested,
                        "one adjustment selected the displayed engine on the private Host",
                    );
                    headless::press(Key::Escape);
                }
                true
            }),
        ));
    }
}
