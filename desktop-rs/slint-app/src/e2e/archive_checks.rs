//! `--check archive`: the archive comes a page at a time, and "Show more" under it brings
//! the next page until there is none.

use serde_json::json;
use slint::Model;

use super::{Stage, check, control, native_ui_checks, run_stages, shot};

const MORE: &str = "archive-more";

fn archived(window: &crate::AppWindow) -> Vec<String> {
    window.get_archived().iter().map(|row| row.name.to_string()).collect()
}

pub fn archive_check(out: String) {
    let after = out.clone();
    let stages: Vec<Stage> = vec![
        ("live", Box::new(|app, window, _| {
            if window.get_chats().row_count() != 2 {
                return false;
            }
            for (session, name) in [("nina", "Nina"), ("omar", "Omar"), ("petra", "Petra")] {
                let made = control("/__control/add-agent", &json!({"session": session, "persona": name}));
                let put_away = control("/__control/agent", &json!({"session": session, "set": {"archived_at": 1790000000}}));
                check(made.is_ok() && put_away.is_ok(), &format!("{name} is archived"));
            }
            let paged = json!({"active_only": true, "archived_page": 2});
            check(control("/__control/roster-rows", &paged).is_ok(), "the Host gives its archive two at a time");
            app.engine.borrow_mut().reconnect();
            true
        })),
        ("counted", Box::new(|app, window, _| {
            if !app.engine.borrow().snapshot_without_archived() || window.get_archived_count() != 3 {
                return false;
            }
            check(native_ui_checks::element(MORE).is_none(), "the chats have no \"Show more\"");
            window.invoke_show_archive(true);
            true
        })),
        ("first page", Box::new(move |_, window, _| {
            if archived(window).len() != 2 || native_ui_checks::element(MORE).is_none() {
                return false;
            }
            shot(&out, "archive-01-first-page");
            check(native_ui_checks::click(MORE), "\"Show more\" is there to press");
            true
        })),
        ("the rest", Box::new(move |_, window, _| {
            if archived(window).len() != 3 {
                return false;
            }
            let mut names = archived(window);
            names.sort();
            check(names == ["Nina", "Omar", "Petra"], &format!("every archived agent is listed once: {names:?}"));
            shot(&after, "archive-02-all");
            true
        })),
        ("no more", Box::new(|_, _, _| native_ui_checks::element(MORE).is_none())),
    ];
    run_stages(stages);
}
