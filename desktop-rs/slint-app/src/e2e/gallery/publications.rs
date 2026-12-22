//! Keyboard navigation of synthetic publication cards in the Updates feed.
use super::*;
use crate::org_view::check::item;
use crate::{AppWindow, UpdatesBridge};
use i_slint_core::items::Flickable;
use serde_json::json;
use slint::platform::Key;

fn populate() {
    let titles = [
        "Platform access",
        "Overnight changes at the mountain stations and regional connections",
        "Lift service",
        "Northbound departures",
        "Bus replacements",
        "Station map",
        "Passenger information for the winter timetable",
        "Ferry transfers",
        "Last departure",
    ];
    let cards = titles.iter().enumerate().map(|(i, title)| {
        let summary = if i % 3 == 1 {
            "Transfers at the central station take at least fifteen minutes. Use the entrance on the east side for step-free access to all platforms."
        } else {
            "Winter timetable"
        };
        json!({
            "artifact_id":format!("rail-{i}"), "session":"rachel", "agent_id":"a1",
            "type":"document", "status":"success", "title":title, "summary":summary,
            "content":"Local sample", "created_at":100-i, "updated_at":100-i
        })
    }).collect::<Vec<_>>();
    let now = chrono::Utc::now().timestamp_millis();
    let seeded = control("/__control/stream", &json!({
        "attention": [{
            "id":"winter", "decision_id":"winter", "revision":2, "kind":"decision",
            "session":"mike", "agent_name":"Mike", "title":"Include a ferry connection?",
            "question":"Should the route planner show a later departure when the train runs late?",
            "context":"The current plan allows eight minutes to transfer.",
            "yes_label":"Include fallback", "no_label":"Keep original"
        }],
        "jobs": [{
            "job_id":"routes", "agent_id":"a1", "session":"rachel", "status":"running",
            "kind":"watch", "title":"Check the overnight timetable",
            "detail":"18 of 24 departures verified", "metadata":{"completed":18,"total":24},
            "started_at":now-92000, "heartbeat_at":now-3000, "updated_at":now
        }],
        "seed":cards
    }));
    check(seeded.is_ok(), "local Updates feed seeded");
}

fn inspect(w: &AppWindow, name: &str, index: i32) {
    let u = w.global::<UpdatesBridge>();
    let actual = u.get_selected_artifact();
    check(actual == index, &format!("{name} selection"));
    check(w.get_updates_focused(), &format!("{name} keyboard focus"));
    let items = u.get_artifacts();
    check(items.row_count() == 9 && items.iter().enumerate().all(|(i, card)| {
        card.id.as_str() == format!("rail-{i}") && card.session == "rachel"
    }), &format!("{name} publication order"));
    println!("publication index {name} {actual} rows {}", items.row_count());
    for (i, card) in items.iter().enumerate() {
        let node = item(w, &format!("updates-publication:{i}"));
        check(node.is_some() == (name != "walk-13-jobs"), &format!("{name} card {i} presence"));
        let Some(node) = node else { continue };
        let r = row_overlap_checks::rect(&node);
        let view = chrome_layout_checks::ancestors(node.clone())
            .find(|it| it.downcast::<Flickable>().is_some())
            .map(|it| row_overlap_checks::rect(&it));
        println!("publication card {name} {i} {:?} {r:?} view {view:?} title {:?}", card.id, card.title);
    }
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push(("open local Updates", Box::new(|_, w, _| {
        populate();
        let u = w.global::<UpdatesBridge>();
        u.on_delete_artifact(|_, _| check(false, "unexpected publication deletion"));
        u.on_open_report(|_, _| check(false, "unexpected report open"));
        u.on_cancel_job(|_| check(false, "unexpected job cancellation"));
        u.on_resolve_decision(|_, _, _| check(false, "unexpected decision"));
        headless::press_with(&[Key::Control], "2");
        true
    })));
    for (name, key, filter, expected) in [
        ("walk-01-all", None, "", -1),
        ("walk-02-first", Some(Key::DownArrow), "", 0),
        ("walk-03-next", Some(Key::DownArrow), "", 1),
        ("walk-04-last", Some(Key::End), "", 8),
        ("walk-05-back", Some(Key::UpArrow), "", 7),
        ("walk-06-filter", None, "artifacts", -1),
        ("walk-07-home", Some(Key::Home), "", 0),
        ("walk-08-second", Some(Key::DownArrow), "", 1),
        ("walk-09-third", Some(Key::DownArrow), "", 2),
        ("walk-10-fourth", Some(Key::DownArrow), "", 3),
        ("walk-11-end", Some(Key::End), "", 8),
        ("walk-12-previous", Some(Key::UpArrow), "", 7),
        ("walk-13-jobs", None, "jobs", -1),
        ("walk-14-return", None, "all", -1),
    ] {
        let mut key = key;
        stages.push(("move through publications", Box::new(move |_, w, elapsed| {
            let u = w.global::<UpdatesBridge>();
            if elapsed < Duration::from_millis(150) || w.get_surface() != "updates"
                || !w.get_updates_focused() || u.get_loading() || u.get_artifacts().row_count() != 9
                || u.get_jobs().row_count() != 1 || u.get_attention().row_count() != 1
            {
                return false;
            }
            if !filter.is_empty() {
                check(native_ui_checks::click(&format!("updates-filter-{filter}")), "choose Updates section");
            } else if let Some(key) = key.take() {
                headless::press(key);
            }
            true
        })));
        let out = out.to_owned();
        stages.push((name, Box::new(move |_, w, elapsed| {
            if elapsed < Duration::from_millis(450) {
                return false;
            }
            if name == "walk-13-jobs" {
                check(w.global::<UpdatesBridge>().get_selected_artifact() == -1, "filter clears selection");
                headless::press(Key::DownArrow);
                check(w.global::<UpdatesBridge>().get_selected_artifact() == -1, "arrow ignores hidden publications");
            }
            shot(&out, name);
            inspect(w, name, expected);
            true
        })));
    }
}
