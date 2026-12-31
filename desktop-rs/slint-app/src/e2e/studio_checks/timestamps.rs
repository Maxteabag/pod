//! Keep the first question and answer on screen and the tail below them.
//! Only after checking the reading position, exercise a cached chat return.
use super::{PRESET, Stage, check, headless, shot};
use crate::e2e::{Rect, control, within};
use crate::{App, AppWindow, MessageRow, PaneView};
use chrono::{Local, TimeZone, Timelike};
use clarp_core::chat_key::ChatKey;
use clarp_core::chat_key::Session;
use clarp_core::{prefs, settings::Settings};
use i_slint_core::{
    accessibility::AccessibleStringProperty, item_tree::ItemRc, window::WindowInner,
};
use serde_json::json;
use slint::{ComponentHandle, Model, platform::Key};
use std::time::Duration;

const STUDIO: &str = "studio-dark";
const TACTILE: &str = "teenage-tactile";
const EXTRA: usize = 36;

pub(super) fn seed() -> Stage {
    (
        "load dated history",
        Box::new(|app, _, _| {
            if app.engine.borrow().connection_state() != "live"
                || !app.active_report().composer_focused
                || app.active_session() != "rachel"
                || app.active_messages().is_none_or(|m| m.row_count() != 2)
            {
                return false;
            }
            // The first clock case exercises Studio Dark regardless of the app default.
            app.engine.borrow_mut().set_reading_theme(STUDIO);
            let today = Local::now()
                .date_naive()
                .and_hms_opt(18, 10, 0)
                .unwrap()
                .and_local_timezone(Local)
                .earliest()
                .unwrap();
            check(control("/__control/agent", &json!({"session":"mike", "set":{
                "last_message":"Hello", "last_activity":today.timestamp_millis(), "busy":false, "latest_state":"idle"
            }})).is_ok(), "seed an idle same-day sidebar clock");
            let turns: Vec<_> = (0..EXTRA)
                .map(|i| {
                    let timestamp = if i == EXTRA - 1 {
                        Local
                            .with_ymd_and_hms(2026, 9, 30, 18, 10, 0)
                            .unwrap()
                            .to_rfc3339()
                    } else {
                        format!("2026-09-29T10:{:02}:00Z", i + 1)
                    };
                    json!({
                        "id": format!("dated-{i}"),
                        "role": if i % 2 == 0 { "user" } else { "assistant" },
                        "timestamp": timestamp,
                        "text": format!("Follow-up {}", i + 1),
                    })
                })
                .collect();
            let result = control(
                "/__control/upsert",
                &json!({"session":"rachel", "turns": turns}),
            );
            check(
                result.is_ok(),
                &format!("seed dated rows once ({result:?})"),
            );
            true
        }),
    )
}

pub(super) fn scroll_up() -> Stage {
    (
        "read the first exchange",
        Box::new(|app, _, elapsed| {
            if app
                .active_messages()
                .is_none_or(|m| m.row_count() != EXTRA + 2)
                || !app.active_report().reading_the_end()
                || elapsed < Duration::from_millis(500)
            {
                return false;
            }
            app.scroll_pages(-100.);
            true
        }),
    )
}

// Inspect visible items once, independent of how many debug element names
// refer to an inlined Text. Off-screen measurement copies have empty IDs.
fn collect(item: &ItemRc, items: &mut Vec<(String, Rect, String)>) {
    if !item.is_visible() {
        return;
    }
    if let Some(id) = item.accessible_string_property(AccessibleStringProperty::Id)
        && (id.starts_with("row:")
            || id.starts_with("status:")
            || id.starts_with("day:")
            || id.starts_with("chat:"))
    {
        let g = item.geometry();
        let p = item.map_to_window(g.origin);
        let bounds = (p.x, p.y, g.size.width, g.size.height);
        let label = item
            .accessible_string_property(AccessibleStringProperty::Label)
            .unwrap_or_default();
        items.push((id.to_string(), bounds, label.to_string()));
    }
    let mut child = item.first_child();
    while let Some(current) = child {
        collect(&current, items);
        child = current.next_sibling();
    }
}

// Independent of the app formatter. ICU may separate AM/PM with a narrow space.
fn english(timestamp: &str, h24: bool) -> String {
    let t = chrono::DateTime::parse_from_rfc3339(timestamp)
        .unwrap()
        .with_timezone(&Local);
    if h24 {
        format!("{:02}:{:02}", t.hour(), t.minute())
    } else {
        let (pm, hour) = t.hour12();
        format!("{hour}:{:02} {}", t.minute(), if pm { "PM" } else { "AM" })
    }
}

fn normalized(stamp: &str) -> String {
    stamp.replace(['\u{202f}', '\u{a0}'], " ")
}

fn check_clocks(app: &App, w: &AppWindow, visible: bool, h24: bool, when: &str) {
    let mut items = Vec::new();
    collect(
        &ItemRc::new_root(WindowInner::from_pub(w.window()).component()),
        &mut items,
    );
    let named = |id: &str| {
        items
            .iter()
            .filter(|(key, _, _)| key == id)
            .map(|(_, bounds, label)| (*bounds, label.as_str()))
            .collect::<Vec<_>>()
    };
    let chat = named(&format!("chat:{}", app.active_id()));
    // A wide log draws its clock to the left of the reading lane.
    // It must still fit the chat and the vertical span of its own row.
    let in_gutter = |row: &Rect, stamp: &Rect| {
        w.global::<crate::Design>().get_log()
            && matches!(&chat[..], [(bounds, _)] if stamp.0 + stamp.2 < row.0
                && within(stamp, &(bounds.0, row.1, row.0 - bounds.0, row.3)))
    };
    let engine = app.engine.borrow();
    let Some(history) = engine.conversation("rachel") else {
        check(false, &format!("{when} lost the open chat"));
        return;
    };
    // A day is named above its first row only, inside that row and clear of
    // the chat's edges, and nowhere while timestamps are off.
    let model = crate::e2e::rows(w);
    let days: Vec<_> = items
        .iter()
        .filter(|(id, ..)| id.starts_with("day:"))
        .collect();
    let first = model.first().map(|r| r.id.to_string()).unwrap_or_default();
    check(
        if visible {
            days.iter().any(|(id, ..)| *id == format!("day:{first}"))
                && days.iter().all(|(id, line, label)| {
                    let id = &id["day:".len()..];
                    model.iter().any(|r| r.id == id && r.day == label.as_str())
                        && matches!(&named(&format!("row:{id}"))[..], [(row, _)] if line.3 > 0. && within(line, row))
                })
        } else {
            days.is_empty() && model.iter().all(|r| r.day.is_empty())
        },
        &format!("{when} draws day lines {days:?}, expected={visible}"),
    );
    // The first two rows share a minute. The third must draw a different one.
    for id in ["r1", "r2", "dated-0"] {
        let row = named(&format!("row:{id}"));
        let status = named(&format!("status:{id}"));
        let time = history
            .rows()
            .iter()
            .find(|m| m.id == id)
            .map(|m| english(&m.timestamp, h24))
            .unwrap_or_default();
        let drawn = matches!((&chat[..], &row[..]), ([(chat, _)], [(row, _)])
            if row.2 > 0. && row.3 > 0. && within(row, chat));
        let correct = if visible {
            matches!((&row[..], &status[..]), ([(row, _)], [(stamp, label)])
                if stamp.2 > 0. && stamp.3 > 0.
                    && (within(stamp, row) || in_gutter(row, stamp)) && normalized(label) == time)
        } else {
            status.is_empty()
        };
        check(
            drawn && !time.is_empty() && correct,
            &format!(
                "{when} row {id} visible={drawn}, stamp {time} expected={visible}, drawn {status:?}"
            ),
        );
    }
}

#[derive(Clone, Copy, Debug)]
enum Action {
    Start,
    Theme,
    Shortcut,
    Toggle,
    Delete,
    Section,
    Format,
}

fn check_saved(settings: &Settings, stored: Option<bool>, h24: bool, when: &str) {
    let matches = |s: &Settings| {
        s.get("conversation/timestampsVisible") == stored.map(serde_json::Value::Bool).as_ref()
            // A 12-hour clock is the English default, or the user's own choice.
            && match s.get("conversation/clock") {
                Some(clock) => *clock == json!(if h24 { "24h" } else { "12h" }),
                None => !h24,
            }
    };
    check(
        matches(settings)
            && settings
                .path()
                .is_some_and(|path| matches(&Settings::at(path))),
        &format!("{when} saves both choices or removes their keys on reset"),
    );
}

// Change format while Rachel's cached blocks are out of the pane. The pane
// deliberately follows the latest on a chat switch, unlike a preference edit.
fn stash_return(app: &App, w: &AppWindow, original: &[MessageRow]) {
    app.engine.borrow_mut().select(&Session::new("mike"));
    crate::pump();
    let handle = crate::e2e::app_now();
    check(
        app.active_session() == "mike" && app.chat_stash.borrow().contains_key(&ChatKey::Agent(Session::new("rachel"))),
        "Rachel is stashed before the format switch",
    );
    crate::settings_view::pick(&handle, w, "timeformat", "24h");
    check(
        app.chat_stash.borrow().contains_key(&ChatKey::Agent(Session::new("rachel"))),
        "the format switch keeps the stashed transcript",
    );
    app.engine.borrow_mut().select(&Session::new("rachel"));
    crate::pump();
    let rows = crate::e2e::rows(w);
    check(
        app.active_session() == "rachel"
            && rows.len() == original.len()
            && rows
                .iter()
                .zip(original)
                .all(|(r, old)| r.id == old.id && r.blocks == old.blocks)
            && rows.last().is_some_and(|r| r.stamp == "18:10"),
        "return reuses Rachel's blocks and shows the new 24-hour clock",
    );
    crate::settings_view::reset(&handle, w, "timeformat", false);
    check(
        crate::e2e::rows(w)
            .last()
            .is_some_and(|r| normalized(&r.stamp) == "6:10 PM"),
        "reset returns to the default clock after stash reuse",
    );
    check_saved(app.engine.borrow().settings(), None, false, "before Studio");
    app.engine.borrow_mut().set_reading_theme(STUDIO);
    crate::pump();
    app.focus_composer();
}

pub(super) fn round_trip(out: String) -> Vec<Stage> {
    use Action::*;
    use std::{
        cell::{Cell, OnceCell},
        rc::Rc,
    };
    // Action, resulting theme, saved visibility, displayed visibility, 24-hour clock.
    let cases = [
        (Start, STUDIO, None, false, false),
        (Theme, PRESET, None, true, false),
        (Theme, STUDIO, None, false, false),
        (Shortcut, STUDIO, Some(true), true, false),
        (Theme, PRESET, Some(true), true, false),
        (Theme, STUDIO, Some(true), true, false),
        (Theme, PRESET, Some(true), true, false),
        (Delete, PRESET, None, true, false),
        (Format, PRESET, None, true, true),
        (Format, PRESET, None, true, false),
        (Theme, TACTILE, None, true, false),
        (Delete, TACTILE, None, true, false),
        (Toggle, TACTILE, Some(false), false, false),
        (Theme, STUDIO, Some(false), false, false),
        (Theme, TACTILE, Some(false), false, false),
        (Delete, TACTILE, None, true, false),
        (Toggle, TACTILE, Some(false), false, false),
        (Format, TACTILE, Some(false), false, true),
        (Section, TACTILE, None, true, false),
        (Theme, STUDIO, None, false, false),
        (Theme, TACTILE, None, true, false),
    ];
    // Each key or theme transition has the same deadline as other UI
    // operations. Twenty-one actions share the original chat and scroll anchor.
    let baseline = Rc::new(OnceCell::<(PaneView, Vec<MessageRow>)>::new());
    let frame = Rc::new(Cell::new(0));
    let mut stages: Vec<Stage> = Vec::new();
    for (step, (action, theme, stored, visible, h24)) in cases.iter().copied().enumerate() {
        let baseline = baseline.clone();
        let frame = frame.clone();
        let out = out.clone();
        let next = cases.get(step + 1).copied();
        let unchanged = step > 0 && cases[step - 1].3 == visible
            && (!visible || cases[step - 1].4 == h24);
        let mut ready = if step < 3 {
            Duration::from_millis(500)
        } else {
            Duration::ZERO
        };
        stages.push((
            "same-chat timestamp defaults and overrides",
            Box::new(move |app, w, elapsed| {
                if elapsed < ready || headless::frames_drawn() <= frame.get() {
                    return false;
                }
                let when = format!("step {step} {action:?} {theme} override {stored:?} h24={h24}");
                let evening = match (visible, h24) {
                    (false, _) => "",
                    (true, true) => "18:10",
                    (true, false) => "6:10 PM",
                };
                if w.get_surface() == "settings" {
                    if !w.get_settings_focused() {
                        return false;
                    }
                    let id = if matches!(action, Format) { "timeformat" } else { "timestamps" };
                    let current = w.get_setting_rows().row_data(w.get_setting_current() as usize);
                    if !current.is_some_and(|r| r.id == id) {
                        check(false, &format!("{when} did not focus {id}"));
                        return true;
                    }
                    let before = crate::view::sync_stats();
                    match action {
                        Toggle => headless::press(" "),
                        Delete => headless::press(Key::Delete),
                        Section => headless::press_with(&[Key::Shift], Key::Delete),
                        Format => headless::press(Key::Return),
                        _ => unreachable!(),
                    }
                    // Closing Settings forces a Conversation update. It must not
                    // mask a missing Preferences update or stale presentation key.
                    let after = crate::view::sync_stats();
                    if id == "timeformat" {
                        let stamp = w.get_chats().iter().find(|r| r.session == "mike").map(|r| normalized(&r.stamp));
                        check(stamp.as_deref() == Some(if h24 {"18:10"} else {"6:10 PM"}),
                            &format!("idle sidebar clock changed with transcript: {stamp:?}"));
                    }
                    check(
                        crate::e2e::rows(w).last().is_some_and(|r| normalized(&r.stamp) == evening)
                            && before.1 == after.1
                            && (!unchanged || before == after),
                        &format!("{when} projects before leaving Settings, row counts {before:?} → {after:?}"),
                    );
                    if id == "timestamps" {
                        check(
                            w.get_setting_rows().iter().any(|r| r.id == id && r.on == visible),
                            &format!("{when} shows the effective toggle in Settings"),
                        );
                    }
                    crate::commands::run(&crate::e2e::app_now(), w, "chats");
                    frame.set(headless::frames_drawn());
                    ready = elapsed + Duration::from_millis(200);
                    return false;
                }
                let Some(view) = app.active_view() else {
                    return false;
                };
                let report = app.active_report();
                let rows: Vec<_> = view.messages.iter().collect();
                let (pane, original) = baseline.get_or_init(|| (view.clone(), rows.clone()));
                {
                    let engine = app.engine.borrow();
                    check_saved(engine.settings(), stored, h24, &when);
                    check(
                        engine.reading_theme() == theme
                            && app.prefs.borrow().timestamps == visible
                            && prefs::choice_of(engine.settings(), "timeformat")
                                == if h24 { "24h" } else { "12h" },
                        &format!("{when} resolves timestamps to {visible}"),
                    );
                }
                check(
                    view.session == "rachel"
                        && view.id == pane.id
                        && view.to_latest == pane.to_latest
                        && !report.follows
                        && !report.at_end
                        && report.top == 0
                        && !view.news,
                    &format!(
                        "{when} keeps the reader at the start without news ({report:?}, news={})",
                        view.news
                    ),
                );
                check(
                    rows.len() == EXTRA + 2
                        && rows.len() == original.len()
                        && rows.iter().zip(original.iter()).all(|(row, old)| {
                            row.id == old.id
                                && row.blocks == old.blocks
                                && row.stamp.is_empty() != visible
                        })
                        && rows.last().is_some_and(|r| normalized(&r.stamp) == evening),
                    &format!("{when} updates clocks in place, including the off-screen evening message"),
                );
                check_clocks(app, w, visible, h24, &when);
                if let Some(name) = ["studio", "terminal", "studio-return", "studio-days"].get(step) {
                    shot(&out, &format!("theme-clocks-{name}"));
                } else if matches!(action, Format) && visible {
                    shot(&out, if h24 { "theme-clocks-24h" } else { "theme-clocks-12h" });
                }
                let Some((next, target, ..)) = next else {
                    stash_return(app, w, original);
                    return true;
                };
                match next {
                    Theme => app.engine.borrow_mut().set_reading_theme(target),
                    Shortcut => {
                        crate::commands::run(&crate::e2e::app_now(), w, "setting:timestampsVisible");
                    }
                    Format => {
                        // A queued return to the chat must not take keys from
                        // a Settings page opened in the same event loop turn.
                        app.focus_composer();
                        crate::settings_view::open_searched(app, w, "time format", &["timeformat"]);
                    }
                    Toggle | Delete | Section => {
                        crate::settings_view::open_searched(app, w, "timestamps", &["timestamps"]);
                    }
                    Start => unreachable!(),
                }
                crate::pump();
                frame.set(headless::frames_drawn());
                true
            }),
        ));
    }
    stages
}
