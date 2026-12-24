//! A draft only styles the sample. Applying it atomically replaces the
//! saved document and selection before publishing the new Studio slot.
use crate::control::bindings::*;
use std::{cell::RefCell, rc::Rc};

use clarp_core::{
    reading_theme::{self, CUSTOM_ID},
    settings::StudioSnapshot,
};
use beauty_compiler::fault::{Fault, fault};
use clarp_core::tr;
use clarp_engine::Change;
use slint::ComponentHandle;

use crate::{App, AppWindow, Studio, commands, with_window};

// i18n-screen: settings

const OVERLAY: &str = "theme-studio";

thread_local! {
    static BASELINE: RefCell<Option<StudioSnapshot>> = const { RefCell::new(None) };
}

pub fn open(app: &Rc<App>, window: &AppWindow) {
    let id = app.engine.borrow().reading_theme();
    open_theme(app, window, &id);
}

pub(crate) fn open_theme(app: &Rc<App>, window: &AppWindow, id: &str) {
    let mut spec = reading_theme::effective(id).into_owned();
    spec.insert("id".into(), CUSTOM_ID.into());
    if id != CUSTOM_ID {
        let name = tr!(
            // i18n: Theme studio, name of your own copy of a theme; {} is the theme's name
            "{} (Custom)",
            spec["label"].as_str().unwrap_or_default()
        );
        spec.insert("label".into(), name.into());
    }
    let studio = window.global::<Studio>();
    let snapshot = app.engine.borrow().settings().studio_snapshot();
    studio.set_has_overrides(snapshot.has_overrides());
    studio.set_memory_only(app.engine.borrow().settings().path().is_none());
    BASELINE.with_borrow_mut(|baseline| *baseline = Some(snapshot));
    studio.set_epoch(studio.get_epoch().wrapping_add(1));
    set_source(window, serde_json::to_string_pretty(&spec).unwrap());
    commands::open_overlay(app, window, OVERLAY);
}

pub(crate) fn set_source(window: &AppWindow, source: String) {
    window.global::<Studio>().set_source(source.clone().into());
    preview(window, &source);
}

fn preview(window: &AppWindow, source: &str) {
    show_result(window, beauty_compiler::parse(source));
}

/// Why the draft cannot be used and what to change. The names are the ones
/// in the document being edited; the measured numbers stay in the build.
fn plain(error: &str) -> String {
    match fault(error) {
        Fault::Syntax { line: Some(line) } => {
            // i18n: Settings, Theme Studio, the document cannot be read; {} is a line number
            tr!("The theme can’t be read. Check line {}.", line)
        }
        // i18n: Settings, Theme Studio, the document cannot be read; keep both format names
        Fault::Syntax { line: None } => tr!("The theme can’t be read. Paste a complete JSON or TOML theme."),
        Fault::Unreadable { ink, paper } => {
            // i18n: Settings, Theme Studio, two colours are too alike to read text in
            let advice = tr!("The text is too hard to read on this background. Make the text darker or the background lighter.");
            // i18n: Settings, Theme Studio, after the sentence about hard to read text; {0} and {1} are the names of the two colours in the document
            format!("{advice} {}", tr!("Change {0} or {1}.", ink, paper))
        }
        Fault::Value { names } if names.is_empty() => {
            // i18n: Settings, Theme Studio, something in the document is missing or not allowed
            tr!("A value in this theme can’t be used. Compare it with a theme that works.")
        }
        // i18n: Settings, Theme Studio, a value in the document is not allowed; {} is its name in the document, or two names
        Fault::Value { names } => tr!("This theme can’t be used yet. Change {}.", clarp_core::i18n::format::and_list(clarp_core::i18n::current(), &names)),
    }
}

fn show_result(window: &AppWindow, result: Result<beauty_compiler::Verified, String>) {
    let studio = window.global::<Studio>();
    studio.set_pending(false);
    studio.set_save_failed(false);
    match result {
        Ok(theme) => {
            studio.set_valid(true);
            studio.set_feedback("".into());
            studio.set_sample(crate::catalogue::themes::preview(&theme.spec));
            studio.set_name(theme.spec["label"].as_str().unwrap().into());
        }
        Err(error) => {
            studio.set_valid(false);
            studio.set_feedback(plain(&error).into());
        }
    }
}

fn apply(app: &Rc<App>, window: &AppWindow) {
    if window.get_overlay() != OVERLAY {
        return;
    }
    let studio = window.global::<Studio>();
    if studio.get_pending() || !studio.get_valid() {
        return;
    }
    let source = studio.get_source();
    let Ok(verified) = beauty_compiler::parse(&source) else {
        preview(window, &source);
        return;
    };
    let value = serde_json::Value::Object(verified.spec);
    let Some((result, has_overrides)) = BASELINE.with_borrow_mut(|slot| {
        let baseline = slot.as_mut()?;
        let result = app.engine.borrow_mut().settings_mut().apply_studio(
            &value,
            baseline,
            studio.get_has_overrides(),
        );
        Some((result, baseline.has_overrides()))
    }) else {
        return;
    };
    if let Err(error) = result {
        studio.set_has_overrides(has_overrides);
        studio.set_save_failed(true);
        studio.set_feedback(error.into());
        return;
    }
    BASELINE.with_borrow_mut(|slot| *slot = None);
    commands::close_overlay(app, window);
    app.refresh(&[Change::Panes, Change::Preferences]);
    crate::pump_now(app);
    crate::settings_view::show(app, window);
}

fn load_error(window: &AppWindow, error: String) {
    let studio = window.global::<Studio>();
    studio.set_save_failed(true);
    studio.set_valid(false);
    studio.set_feedback(
        // i18n: Settings, Theme Studio, a file could not be opened, {} is the reason
        clarp_core::tr!(
            "Could not open the file. Your draft is unchanged. Edit it to resume. {}",
            error
        )
        .into(),
    );
}

fn read_theme(path: &std::path::Path) -> Result<beauty_compiler::Verified, String> {
    if !std::fs::metadata(path)
        .map_err(|e| e.to_string())?
        .is_file()
    {
        // i18n: Theme studio, why a chosen file could not be opened: it is a folder or a device
        return Err(tr!("That is not a theme file."));
    }
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    // Stream JSON so an accidentally selected array or binary is rejected
    // before reading the entire file. TOML needs its original source spans.
    if path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("json"))
    {
        let object = serde_json::from_reader(std::io::BufReader::new(file))
            .map_err(|e| format!("JSON: {e}"))?;
        beauty_compiler::validate(object)
    } else {
        beauty_compiler::parse(&std::io::read_to_string(file).map_err(|e| e.to_string())?)
    }
}

fn edited(app: &App, window: &AppWindow, source: slint::SharedString) {
    let studio = window.global::<Studio>();
    let epoch = studio.get_epoch().wrapping_add(1);
    studio.set_epoch(epoch);
    studio.set_pending(true);
    let source = source.to_string();
    let handle = app.engine.borrow().runtime();
    handle.spawn_blocking(move || {
        let result = beauty_compiler::parse(&source);
        let _ = slint::invoke_from_event_loop(move || {
            with_window(|_, window| {
                if window.get_overlay() == OVERLAY && window.global::<Studio>().get_epoch() == epoch
                {
                    show_result(window, result);
                }
            });
        });
    });
}

fn load(window: &AppWindow) {
    let studio = window.global::<Studio>();
    let epoch = studio.get_epoch().wrapping_add(1);
    studio.set_epoch(epoch);
    if studio.get_pending() {
        preview(window, &studio.get_source());
    }
    let before = studio.get_source().to_string();
    let result = std::thread::Builder::new()
        .name("theme-file".into())
        .spawn(move || {
            let Some(path) = rfd::FileDialog::new()
                .add_filter("Theme", &["json", "toml"])
                .pick_file()
            else {
                return;
            };
            let source = read_theme(&path).and_then(|verified| {
                let text =
                    serde_json::to_string_pretty(&verified.spec).map_err(|e| e.to_string())?;
                Ok((text, verified))
            });
            let _ = slint::invoke_from_event_loop(move || {
                with_window(|_, window| {
                    let studio = window.global::<Studio>();
                    if window.get_overlay() != OVERLAY
                        || studio.get_epoch() != epoch
                        || studio.get_source() != before
                    {
                        return;
                    }
                    match source {
                        Ok((source, verified)) => {
                            studio.set_source(source.into());
                            show_result(window, Ok(verified));
                        }
                        Err(e) => load_error(window, format!("{}: {e}", path.display())),
                    }
                });
            });
        });
    if let Err(e) = result {
        load_error(window, e.to_string());
    }
}

pub fn wire(window: &AppWindow) {
    let studio = window.global::<Studio>();
    studio.bind_edited(|source| with_window(|app, window| edited(app, window, source)));
    studio.bind_apply(|| with_window(apply));
    studio.bind_load(|| with_window(|_, window| load(window)));
    studio.bind_cancel(|| with_window(|app, window| commands::close_overlay(app, window)));
}
