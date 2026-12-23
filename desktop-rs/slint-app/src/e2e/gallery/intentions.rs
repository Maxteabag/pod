//! Open real task and answer drawers with an isolated Host.
use super::*;
use crate::{AppWindow, IntentionsBridge};

fn select(w: &AppWindow, label: &str) {
    let Some((x, y, width, height)) = labelled(label) else {
        check(false, &format!("missing {label}"));
        return;
    };
    check(
        in_window(w, Some((x, y, width, height))),
        &format!("{label} fits the window"),
    );
    click_at(w, x + width / 2., y + height / 2.);
}

fn capture(
    out: &str,
    name: &'static str,
    ready: fn(&IntentionsBridge<'_>) -> bool,
    next: fn(&AppWindow),
) -> Stage {
    let out = out.to_owned();
    let mut since = None;
    (
        name,
        Box::new(move |_, w, elapsed| {
            let bridge = w.global::<IntentionsBridge>();
            if w.get_surface() != "intentions" || bridge.get_loading() || !ready(&bridge) {
                since = None;
                return false;
            }
            if elapsed - *since.get_or_insert(elapsed) < Duration::from_millis(300) {
                return false;
            }
            shot(&out, name);
            next(w);
            true
        }),
    )
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    if std::env::var("CLARP_NATIVE_RAIL").as_deref() == Ok("1") && std::env::var("CLARP_TEST_PRIVATE_X11").as_deref() == Ok("1") {
        return native(stages, out);
    }
    stages.push((
        "open intentions",
        Box::new(|app, w, _| {
            crate::intentions_view::open(app, w);
            true
        }),
    ));
    stages.push(capture(
        out,
        "intentions-01-open",
        |b| b.get_count_tasks() == 1 && b.get_count_questions() == 2,
        |w| w.global::<IntentionsBridge>().invoke_choose_kind("task".into()),
    ));
    stages.push(capture(
        out,
        "intentions-02-tasks",
        |b| b.get_kind() == "task" && b.get_items().row_count() == 1,
        |w| w.global::<IntentionsBridge>().invoke_select("route".into()),
    ));
    stages.push(capture(
        out,
        "intentions-03-progress",
        |b| b.get_sel_id() == "route" && b.get_sel_progress() > 0.,
        |w| {
            check(
                in_window(w, labelled("Close details")),
                "task detail close button fits",
            );
            w.global::<IntentionsBridge>()
                .invoke_choose_kind("question".into());
        },
    ));
    stages.push(capture(
        out,
        "intentions-04-questions",
        |b| b.get_kind() == "question" && !b.get_has_selected(),
        |w| {w.global::<IntentionsBridge>()
                .invoke_set_filter("done".into())
        },
    ));
    stages.push(capture(
        out,
        "intentions-05-answered",
        |b| b.get_filter() == "done" && b.get_items().row_count() == 1,
        |w| {
            let b = w.global::<IntentionsBridge>();
            let row = b.get_items().row_data(0).expect("one answered question");
            check(
                row.question && row.id == "platform",
                "the answer belongs to the question",
            );
            b.invoke_select(row.id);
        },
    ));
    stages.push(capture(
        out,
        "intentions-06-answer",
        |b| b.get_sel_id() == "platform" && !b.get_sel_answer().is_empty(),
        |w| {
            let b = w.global::<IntentionsBridge>();
            check(
                b.get_sel_prompts().row_count() == 1 && b.get_sel_evidence().row_count() == 1,
                "the drawer keeps the prompt and evidence",
            );
            select(w, "Close details");
        },
    ));
    stages.push((
        "return to answered questions",
        Box::new(|_, w, _| {
            let b = w.global::<IntentionsBridge>();
            if b.get_has_selected() {
                return false;
            }
            check(
                b.get_kind() == "question" && b.get_filter() == "done",
                "closing preserves the selected filters",
            );
            b.invoke_set_query("no matching route".into());
            true
        }),
    ));
    stages.push(capture(
        out,
        "intentions-07-empty",
        |b| {
            !b.get_has_selected()
                && b.get_items().row_count() == 0
                && b.get_query() == "no matching route"
        },
        |_| {},
    ));
}

fn native_shot(out: &str, name: &str) {
    verify_theme(name, &preset());
    let display = std::env::var("DISPLAY").unwrap();
    let saved = std::process::Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "x11grab",
            "-draw_mouse",
            "0",
            "-video_size",
            "1280x800",
            "-i",
            &display,
            "-frames:v",
            "1",
            &format!("{out}/{name}.png"),
        ])
        .status();
    check(saved.is_ok_and(|s| s.success()), name);
}

fn native(stages: &mut Vec<Stage>, out: &str) {
    stages.push((
        "open native intentions",
        Box::new(|app, w, _| {
            w.window().set_size(slint::PhysicalSize::new(1280, 800));
            w.window().set_position(slint::PhysicalPosition::new(0, 0));
            w.set_nav_rail_visible(true);
            w.set_sidebar_visible(false);
            crate::intentions_view::open(app, w);
            true
        }),
    ));
    stages.push((
        "select task",
        Box::new(|_, w, _| {
            let b = w.global::<IntentionsBridge>();
            if b.get_count_tasks() != 1 || b.get_loading() {
                return false;
            }
            b.invoke_select("route".into());
            true
        }),
    ));
    let path = out.to_owned();
    stages.push((
        "capture task",
        Box::new(move |_, w, elapsed| {
            w.set_nav_rail_visible(true);
            w.set_attention(17);
            if elapsed.as_secs() < 2 || w.global::<IntentionsBridge>().get_sel_id() != "route" {
                return false;
            }
            native_shot(&path, "intentions");
            true
        }),
    ));

    stages.push((
        "customize rail",
        Box::new(|_, w, _| {
            w.invoke_run_command("nav/settings/activity".into());
            let nav = w.global::<crate::NavBridge>();
            for id in ["oracle", "new", "questions", "decisions", "jobs"] {
                nav.invoke_edit_activity("pin".into(), id.into());
                let index = nav.get_pinned().iter().position(|t| t.id == id);
                check(index.is_some(), &format!("pinned {id}"));
                for _ in 1..index.unwrap_or(0) {
                    nav.invoke_edit_activity("up".into(), id.into());
                }
            }
            true
        }),
    ));
    let path = out.to_owned();
    stages.push((
        "capture editor",
        Box::new(move |_, w, elapsed| {
            if elapsed.as_secs() < 2 || w.get_settings_category() != "activity" {
                return false;
            }
            native_shot(&path, "activity");
            let nav = w.global::<crate::NavBridge>();
            check(
                nav.get_primary_items()
                    .row_data(1)
                    .is_some_and(|r| r.id == "jobs"),
                "custom order on rail",
            );
            nav.invoke_edit_activity("down".into(), "jobs".into());
            nav.invoke_edit_activity("remove".into(), "jobs".into());
            check(
                !nav.get_pinned().iter().any(|t| t.id == "jobs"),
                "removed jobs",
            );
            w.invoke_run_command("activity/questions".into());
            check(
                w.get_surface() == "intentions"
                    && w.global::<IntentionsBridge>().get_kind() == "question",
                "Q&A opens the question filter",
            );
            w.invoke_run_command("activity/decisions".into());
            check(
                w.get_surface() == "updates" && nav.get_update_filter() == "decisions",
                "Decisions opens filtered Updates",
            );
            nav.invoke_edit_activity("reset".into(), "".into());
            check(
                !nav.get_pinned().iter().any(|t| t.id == "questions"),
                "reset defaults",
            );
            true
        }),
    ));
}
