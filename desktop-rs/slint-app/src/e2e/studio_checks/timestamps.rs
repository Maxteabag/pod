//! Keep the first question and answer on screen and the tail below them.
//! No Host writes, pane switches or new messages during the theme changes.
use super::{PRESET, Stage, check, headless, shot};
use crate::e2e::{Rect, control, within};
use crate::{App, AppWindow, MessageRow, PaneView};
use clarp_core::prefs;
use i_slint_core::{
    accessibility::AccessibleStringProperty, item_tree::ItemRc, window::WindowInner,
};
use serde_json::json;
use slint::{ComponentHandle, Model};
use std::time::Duration;

const STUDIO: &str = "studio-dark";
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
            let turns: Vec<_> = (0..EXTRA)
                .map(|i| {
                    json!({
                        "id": format!("dated-{i}"),
                        "role": if i % 2 == 0 { "user" } else { "assistant" },
                        "timestamp": format!("2026-09-29T10:{:02}:00Z", i + 1),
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
        && (id.starts_with("row:") || id.starts_with("status:") || id.starts_with("chat:"))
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

fn check_clocks(app: &App, w: &AppWindow, visible: bool, when: &str) {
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
    let engine = app.engine.borrow();
    let Some(history) = engine.conversation("rachel") else {
        check(false, &format!("{when} lost the open chat"));
        return;
    };
    // The first two rows share a minute. The third must draw a different one.
    for id in ["r1", "r2", "dated-0"] {
        let row = named(&format!("row:{id}"));
        let status = named(&format!("status:{id}"));
        let time = history
            .rows()
            .iter()
            .find(|m| m.id == id)
            .map(|m| crate::view::message_stamp(&m.timestamp))
            .unwrap_or_default();
        let drawn = matches!((&chat[..], &row[..]), ([(chat, _)], [(row, _)])
            if row.2 > 0. && row.3 > 0. && within(row, chat));
        let correct = if visible {
            matches!((&row[..], &status[..]), ([(row, _)], [(stamp, label)])
                if stamp.2 > 0. && stamp.3 > 0.
                    && within(stamp, row) && *label == time.as_str())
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

pub(super) fn round_trip(out: String) -> Stage {
    // Write overrides only on a theme with the opposite default. Repeating
    // the write after a theme change would remove a newly matching default.
    let cases = [
        (STUDIO, None, false),
        (PRESET, None, true),
        (STUDIO, None, false),
        (STUDIO, Some(true), true),
        (PRESET, Some(true), true),
        (STUDIO, Some(true), true),
        (PRESET, Some(true), true),
        (PRESET, Some(false), false),
        (STUDIO, Some(false), false),
        (PRESET, Some(false), false),
        (PRESET, None, true),
        (STUDIO, None, false),
    ];
    let mut baseline: Option<(PaneView, Vec<MessageRow>)> = None;
    let mut step = 0;
    let mut frame = 0;
    let mut ready = Duration::from_millis(500);
    (
        "same-chat timestamp defaults and overrides",
        Box::new(move |app, w, elapsed| {
            if elapsed < ready || headless::frames_drawn() <= frame {
                return false;
            }
            let Some(view) = app.active_view() else {
                return false;
            };
            let report = app.active_report();
            let rows: Vec<_> = view.messages.iter().collect();
            let (pane, original) = baseline.get_or_insert_with(|| (view.clone(), rows.clone()));
            let (theme, stored, visible) = cases[step];
            let when = format!("step {step} {theme} override {stored:?}");
            let spec = prefs::find("timestamps").unwrap();
            {
                let engine = app.engine.borrow();
                check(
                    engine.reading_theme() == theme
                        && prefs::stored(engine.settings(), spec, theme)
                            == stored.map(serde_json::Value::Bool)
                        && app.prefs.borrow().timestamps == visible,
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
                    }),
                &format!(
                    "{when} updates clocks in place for the same messages, including off screen"
                ),
            );
            check_clocks(app, w, visible, &when);
            if let Some(name) = ["studio", "terminal", "studio-return"].get(step) {
                shot(&out, &format!("theme-clocks-{name}"));
            }
            step += 1;
            let Some(&(next, choice, _)) = cases.get(step) else {
                return true;
            };
            {
                let mut engine = app.engine.borrow_mut();
                if choice != stored {
                    match choice {
                        Some(on) => {
                            prefs::set(engine.settings_mut(), spec, theme, on.into()).unwrap()
                        }
                        None => prefs::reset(engine.settings_mut(), spec, theme),
                    }
                    engine.reload_preferences();
                } else {
                    engine.set_reading_theme(next);
                }
            }
            crate::pump();
            frame = headless::frames_drawn();
            // Let the captured themes settle before saving their frames.
            ready = if step < 3 {
                elapsed + Duration::from_millis(500)
            } else {
                elapsed
            };
            false
        }),
    )
}
