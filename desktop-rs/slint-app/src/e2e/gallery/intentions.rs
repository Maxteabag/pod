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
        |w| select(w, "Tasks (1)"),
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
            select(w, "Q&A (2)");
        },
    ));
    stages.push(capture(
        out,
        "intentions-04-questions",
        |b| b.get_kind() == "question" && !b.get_has_selected(),
        |w| select(w, "Done (1)"),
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
