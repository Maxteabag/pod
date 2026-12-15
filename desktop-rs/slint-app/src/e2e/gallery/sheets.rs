//! Check the open keyboard reference and the six filters of a populated inspector.
use super::*;
use crate::{AppWindow, DialogsBridge, SkillsInspectorBridge};
use i_slint_core::{item_tree::ItemRc, window::WindowInner};
use slint::platform::Key;

fn help(w: &AppWindow) {
    let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let Some(card) = chrome_layout_checks::descendant(&tree, "help") else {
        return check(false, "key help missing");
    };
    let bounds = row_overlap_checks::rect(&card);
    let screen = row_overlap_checks::rect(&tree);
    check(
        within(&bounds, &screen),
        &format!("key help fits {bounds:?} in {screen:?}"),
    );
    let group = w
        .global::<DialogsBridge>()
        .get_help_groups()
        .row_data(0)
        .expect("key group");
    let mut starts = vec![];
    for hint in group.items.iter() {
        let label = errorbar::label_bounds(&card, &hint.label);
        let keys = errorbar::label_bounds(&card, &hint.keys);
        if let Some((a, b)) = keys.zip(label) {
            check(
                a.0 + a.2 + 7. <= b.0 && (a.1 - b.1).abs() <= 1.,
                &format!("key and action in separate columns {a:?} {b:?}"),
            );
            starts.push(b.0);
        }
    }
    check(
        starts.len() >= 2
            && starts
                .windows(2)
                .all(|pair| (pair[1] - pair[0]).abs() <= 1.),
        &format!("visible help actions align in one column {starts:?}"),
    );
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    let (keys, list, chosen) = (out.to_owned(), out.to_owned(), out.to_owned());
    stages.push((
        "key help",
        Box::new(|_, w, _| {
            run_command(w, "help-keys");
            true
        }),
    ));
    stages.push((
        "inspect key help",
        Box::new(move |_, w, elapsed| {
            if w.get_overlay() != "help" || elapsed < Duration::from_millis(350) {
                return false;
            }
            help(w);
            shot(&keys, "keys");
            headless::press(Key::Escape);
            true
        }),
    ));
    stages.push((
        "open tools",
        Box::new(|_, w, _| {
            if !w.get_overlay().is_empty() {
                return false;
            }
            run_command(w, "loaded-skills");
            true
        }),
    ));
    stages.push((
        "all skill sources",
        Box::new(move |_, w, elapsed| {
            let bridge = w.global::<SkillsInspectorBridge>();
            if w.get_overlay() != "skills-inspector"
                || bridge.get_loading()
                || elapsed < Duration::from_millis(450)
            {
                return false;
            }
            check(
                bridge.get_rows().row_count() == 5 && bridge.get_supported(),
                "four skills and one tool",
            );
            shot(&list, "tools");
            let screen = w.window().size().to_logical(w.window().scale_factor());
            for label in [
                "All (5)",
                "Organization (1)",
                "Group (1)",
                "Managed (1)",
                "Personal (1)",
                "MCP Tools (1)",
            ] {
                let area = labelled(label);
                check(
                    area.is_some_and(|a| within(&a, &(0., 0., screen.width, screen.height))),
                    &format!("filter {label:?} in bounds {area:?}"),
                );
            }
            if let Some((x, y, width, height)) = labelled("MCP Tools (1)") {
                headless::click(x + width / 2., y + height / 2.);
            }
            true
        }),
    ));
    stages.push((
        "the final tab responds",
        Box::new(move |_, w, elapsed| {
            if elapsed < Duration::from_millis(450) {
                return false;
            }
            let bridge = w.global::<SkillsInspectorBridge>();
            check(
                bridge.get_filter() == "mcp"
                    && bridge.get_rows().row_count() == 1
                    && bridge
                        .get_rows()
                        .row_data(0)
                        .is_some_and(|r| r.id == "timetable"),
                "the last filter selects the tool",
            );
            shot(&chosen, "tools-filtered");
            headless::press(Key::Escape);
            true
        }),
    ));
}
