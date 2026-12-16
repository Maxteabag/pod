//! Real sidebar rows projected from a fake Host with durable read cursors.

use std::time::Duration;

use serde_json::{Value, json};
use slint::{ComponentHandle, Model};

use super::{
    Stage, app_now, check, control, native_ui_checks, rect, run_stages, shot, spinners, within,
};
use crate::{AppWindow, ChatLook, Palette, headless};

fn send(path: &str, body: Value) {
    let result = control(path, &body);
    check(result.is_ok(), &format!("{path}: {result:?}"));
}

fn fields(session: &str, set: Value) {
    send("/__control/agent", json!({"session": session, "set": set}));
}

fn value(id: &str) -> Option<String> {
    native_ui_checks::element(id)?
        .accessible_value()
        .map(|n| n.to_string())
}

fn assert_row(w: &AppWindow) {
    let Some(row) = native_ui_checks::element("sidebar-row:cameron") else {
        return check(false, "Cameron's row is visible");
    };
    let name = native_ui_checks::element("sidebar-name:cameron")
        .as_ref()
        .map(rect);
    let work = native_ui_checks::element("fold-helpers:cameron");
    let badge = native_ui_checks::element("sidebar-unread-count:cameron");
    let work_box = work.as_ref().map(rect);
    let badge_box = badge.as_ref().map(rect);
    check(
        matches!((name, work_box, badge_box), (Some(n), Some(t), Some(b))
        if within(&n, &rect(&row)) && within(&t, &rect(&row)) && within(&b, &rect(&row))
            && n.2 > 20. && n.0 + n.2 <= t.0 + 0.01 && t.0 + t.2 <= b.0 + 0.01),
        &format!(
            "the name, single work chevron, and unread badge fit in order: {name:?}, {work_box:?}, {badge_box:?}"
        ),
    );
    if let Some((x, y, width, height)) = name {
        let ink = headless::frame_ink((x, y, width.min(14.), height), w.window().scale_factor());
        check(
            ink.iter().any(|pixel| *pixel > 25),
            "shimmering ink stays on the same leading rail as idle names",
        );
    }
    check(
        value("sidebar-work-count:cameron").as_deref() == Some("4")
            && work
                .and_then(|e| e.accessible_description())
                .is_some_and(|s| {
                    s.contains("3 sub-agents running") && s.contains("1 background job running")
                }),
        "one work count combines three helpers and one process",
    );
    check(
        value("sidebar-unread-count:cameron").as_deref() == Some("2")
            && row
                .accessible_description()
                .is_some_and(|s| s.contains("Working") && s.contains("Unread messages")),
        "the busy name and count of two are both exposed",
    );
    check(
        value("sidebar-unread-count:idle-news").as_deref() == Some("1")
            && value("sidebar-unread-count:mike").is_none(),
        "the idle unread row has its own badge and a busy read row has none",
    );
    check(
        !spinners(true)
            .iter()
            .chain(&spinners(false))
            .any(|s| within(s, &rect(&row))),
        "no spinner in the busy chat row",
    );

    if let Some(b) = badge_box {
        let scale = w.window().scale_factor();
        let frame = headless::frame_rgb();
        let accent = w.global::<Palette>().get_accent();
        let ink = w.global::<Palette>().get_accent_text();
        let has_pixel = |color: slint::Color| {
            let x = ((b.0 + 3.) * scale).ceil() as u32;
            let y = ((b.1 + 3.) * scale).ceil() as u32;
            let rgb = [color.red(), color.green(), color.blue()];
            (y..((b.1 + b.3 - 3.) * scale) as u32).any(|y| {
                (x..((b.0 + b.2 - 3.) * scale) as u32).any(|x| {
                    frame.get_pixel_checked(x, y).is_some_and(|pixel| {
                        pixel
                            .0
                            .into_iter()
                            .zip(rgb)
                            .all(|(a, b)| a.abs_diff(b) <= 32)
                    })
                })
            })
        };
        check(
            has_pixel(accent) && has_pixel(ink),
            "the unread badge paints its fill and numeral",
        );
    }
}

pub(super) fn run(out: String) {
    let mut stages: Vec<Stage> = vec![(
        "seed sidebar chats",
        Box::new(|app, w, _| {
            if app.engine.borrow().connection_state() != "live" || w.get_chats().row_count() < 2 {
                return false;
            }
            headless::pointer_exit();
            send(
                "/__control/roster-rows",
                json!({"fields": true, "row": true}),
            );
            app.engine.borrow_mut().reconnect();
            for (key, value) in [
                ("interactionmode", "standard"),
                ("minimalui", "off"),
                ("density", "comfortable"),
                ("reducedmotion", "off"),
                ("explorerwidth", "380"),
            ] {
                crate::look::set_pref(&app_now(), w, key, value);
            }
            for (session, persona) in [
                ("cameron", "Cameron 2"),
                ("idle-news", "Idle with news"),
                ("helper-anna", "Anna"),
                ("helper-ben", "Ben"),
                ("helper-chris", "Chris"),
            ] {
                send(
                    "/__control/add-agent",
                    json!({"session": session, "persona": persona, "announce": false}),
                );
            }
            for session in ["helper-anna", "helper-ben", "helper-chris"] {
                fields(
                    session,
                    json!({"role": "helper", "parent_agent_id": "cameron-id",
                "busy": true, "latest_state": "working", "helper_state": "running"}),
                );
            }
            let now = chrono::Utc::now().timestamp_millis() - 60_000;
            fields(
                "rachel",
                json!({"busy": false, "latest_state": "idle", "last_activity": now + 1}),
            );
            fields(
                "mike",
                json!({"persona": "Neon Fixer", "busy": true, "latest_state": "working",
            "last_activity": now + 700, "chat_cursor": {"latest": 4, "read_through": 4}}),
            );
            fields(
                "idle-news",
                json!({"last_activity": now + 800, "last_message": "Review ready",
            "chat_cursor": {"latest": 9, "read_through": 8}}),
            );
            fields(
                "cameron",
                json!({"busy": true, "latest_state": "working", "last_activity": now + 900,
            "last_message": "Checking the build", "chat_cursor": {"latest": 7, "read_through": 5}}),
            );
            let job = json!({"job_id": "sidebar-calm-watch", "agent_id": "cameron-id",
            "session": "cameron", "status": "running", "kind": "watch", "title": "Watch the build"});
            send(
                "/__control/jobs",
                json!({"jobs": [job], "event": {"type": "background-job-updated", "job": job}}),
            );
            true
        }),
    )];
    for theme in [
        "zen-dark",
        "zen-light",
        "obsidian-frost-dark",
        "studio-light",
    ] {
        for compact in [false, true] {
            let folder = out.clone();
            let mut first_ink = None;
            let mut started = false;
            stages.push((
                "capture themed sidebar",
                Box::new(move |app, w, elapsed| {
                    if !started {
                        app.engine.borrow_mut().set_reading_theme(theme);
                        crate::look::set_pref(
                            &app_now(),
                            w,
                            "compactexplorer",
                            if compact { "on" } else { "off" },
                        );
                        crate::pump();
                        started = true;
                        return false;
                    }
                    if elapsed < Duration::from_millis(400)
                        || w.get_explorer_compact() != compact
                        || app.engine.borrow().reading_theme() != theme
                        || !w.get_chats().iter().any(|r| {
                            r.session == "cameron"
                                && r.busy
                                && r.unread
                                && r.running_helpers == 3
                                && r.running_processes == 1
                                && r.folded
                        })
                    {
                        return false;
                    }
                    let Some(name) = native_ui_checks::element("sidebar-name:cameron") else {
                        return false;
                    };
                    let ink = headless::frame_ink(rect(&name), w.window().scale_factor());
                    if first_ink.is_none() {
                        first_ink = Some(ink);
                        return false;
                    }
                    if first_ink.as_ref() == Some(&ink) && elapsed < Duration::from_secs(2) {
                        return false;
                    }
                    check(
                        !ink.is_empty() && first_ink.as_ref() != Some(&ink),
                        "working name changes ink across frames",
                    );
                    assert_row(w);
                    shot(
                        &folder,
                        &format!("{theme}-{}", if compact { "compact" } else { "regular" }),
                    );
                    true
                }),
            ));
        }
    }
    let rest: Vec<Stage> = vec![
        (
            "expand work",
            Box::new(|_, _, _| {
                check(
                    native_ui_checks::click("fold-helpers:cameron"),
                    "expand the unified work chevron",
                );
                true
            }),
        ),
        (
            "open nested background jobs",
            Box::new(|_, w, _| {
                if native_ui_checks::element("sidebar-background-jobs:cameron").is_none() {
                    return false;
                }
                check(
                    native_ui_checks::element("sidebar-row:helper-anna").is_some(),
                    "the helper appears under Cameron",
                );
                check(
                    native_ui_checks::click("sidebar-background-jobs:cameron")
                        && w.get_overlay() == "processes",
                    "the nested background jobs open the work popover",
                );
                headless::press(slint::platform::Key::Escape);
                true
            }),
        ),
        (
            "resize badge from a cursor patch",
            Box::new(|_, w, _| {
                if !w.get_overlay().is_empty() {
                    return false;
                }
                crate::look::set_pref(&app_now(), w, "reducedmotion", "on");
                send(
                    "/__control/roster-event",
                    json!({"session": "cameron", "kind": "mute-changed",
                "set": {"muted": false, "chat_cursor": {"latest": 8, "read_through": 5}}}),
                );
                true
            }),
        ),
        (
            "ignore stale cursor patch",
            Box::new(|_, w, _| {
                if value("sidebar-unread-count:cameron").as_deref() != Some("3") {
                    return false;
                }
                check(
                    w.global::<ChatLook>().get_reduced_motion(),
                    "reduced motion is enabled",
                );
                send(
                    "/__control/roster-event",
                    json!({"session": "cameron", "kind": "mute-changed",
                "set": {"muted": false, "chat_cursor": {"latest": 7, "read_through": 5}}}),
                );
                true
            }),
        ),
        (
            "read clears the counted badge",
            Box::new(|_, _, elapsed| {
                if elapsed < Duration::from_millis(300) {
                    return false;
                }
                check(
                    value("sidebar-unread-count:cameron").as_deref() == Some("3"),
                    "a stale patch leaves the count intact",
                );
                send(
                    "/__control/event",
                    json!({"session": "cameron", "agent_id": "cameron-id", "type": "chat-read",
                "chat_cursor": {"latest": 8, "read_through": 8}}),
                );
                true
            }),
        ),
        (
            "still working after the read",
            Box::new(|_, w, _| {
                if !w
                    .get_chats()
                    .iter()
                    .any(|r| r.session == "cameron" && r.busy && !r.unread && r.unread_count == 0)
                {
                    return false;
                }
                send(
                    "/__control/roster-event",
                    json!({"session": "cameron", "kind": "mute-changed",
                    "set": {"muted": true, "chat_cursor": {"latest": 118, "read_through": 8}}}),
                );
                true
            }),
        ),
        (
            "muted chat suppresses the unread count",
            Box::new(|_, w, _| {
                let Some(row) = w
                    .get_chats()
                    .iter()
                    .find(|r| r.session == "cameron" && r.muted)
                else {
                    return false;
                };
                check(
                    !row.unread && row.unread_count == 0,
                    "muting suppresses the counted badge",
                );
                send(
                    "/__control/roster-event",
                    json!({"session": "cameron", "kind": "mute-changed",
                    "set": {"muted": false}}),
                );
                true
            }),
        ),
        (
            "unmuting restores the unread count",
            Box::new(|_, _, _| {
                if value("sidebar-unread-count:cameron").as_deref() != Some("99+") {
                    return false;
                }
                let job = json!({"job_id": "sidebar-calm-solo", "agent_id": "a2",
                    "session": "mike", "status": "running", "kind": "watch", "title": "Watch the tests"});
                send(
                    "/__control/jobs",
                    json!({"jobs": [job], "event": {"type": "background-job-updated", "job": job}}),
                );
                true
            }),
        ),
        (
            "work chevron without helpers",
            Box::new(|_, w, _| {
                if value("sidebar-work-count:mike").as_deref() != Some("1") {
                    return false;
                }
                check(
                    native_ui_checks::click("show-work:mike") && w.get_overlay() == "processes",
                    "the chevron opens the process popover directly when there are no foldable helpers",
                );
                true
            }),
        ),
    ];
    stages.extend(rest);
    run_stages(stages);
}
