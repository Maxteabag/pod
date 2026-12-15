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

fn end_of_help(w: &AppWindow) {
    let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let Some(panel) = chrome_layout_checks::descendant(&tree, "help") else {
        return check(false, "End kept the help visible");
    };
    let dialog = w.global::<DialogsBridge>();
    let groups = dialog.get_help_groups();
    let last = groups.row_data(groups.row_count() - 1).expect("last group");
    let item = last
        .items
        .row_data(last.items.row_count() - 1)
        .expect("last action");
    let footer = errorbar::label_bounds(&panel, &dialog.get_help_footer());
    let action = errorbar::label_bounds(&panel, &item.label);
    check(
        footer
            .zip(action)
            .is_some_and(|(f, a)| a.1 + a.3 <= f.1 + 1.),
        &format!("End reveals the last action {action:?} and the footer {footer:?}"),
    );
}

/// The form leaves one gap above its actions, even when the last line
/// is a short field. Measure the actual input inside that field.
pub(in crate::e2e) fn form(name: &str, last: &str) {
    let box_of = |id: &str| native_ui_checks::element(id).as_ref().map(rect);
    let field = box_of(last);
    let button = box_of(&format!("{name}-submit"));
    let card = box_of(&format!("{name}-contact"));
    let fits = field.zip(button).zip(card).is_some_and(|((f, b), c)| {
        let gap = b.1 - f.1 - f.3;
        within(&f, &c) && within(&b, &c) && (8.0..=36.0).contains(&gap)
    });
    check(
        fits,
        &format!("{name} field {field:?} and action {button:?} fit the card {card:?}"),
    );
}

fn required_skill(w: &AppWindow) -> Option<String> {
    let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let rows = w.global::<SkillsInspectorBridge>().get_rows();
    let mut active = None;
    for entry in rows.iter().take(2) {
        let id = format!("skill-row:{}", entry.id);
        let row = chrome_layout_checks::descendant(&tree, &id)?;
        edges::gutter(&row);
        let name = errorbar::label_bounds(&row, &entry.name);
        let provenance = errorbar::label_bounds(&row, &entry.badge_label);
        check(
            name.zip(provenance)
                .is_some_and(|(n, p)| n.0 + n.2 + 4. <= p.0 || n.1 + n.3 + 3. <= p.1),
            &format!(
                "{} name {name:?} fits beside or above {} {provenance:?}",
                entry.name, entry.badge_label
            ),
        );
        if entry.locked && entry.name == "Brand style" {
            active = Some(id);
        }
    }
    active
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    let [keys, last, list, detail, chosen] = std::array::from_fn(|_| out.to_owned());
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
            headless::press(Key::PageDown);
            true
        }),
    ));
    stages.push((
        "jump to the last group",
        Box::new(|_, _, _| {
            headless::press(Key::End);
            true
        }),
    ));
    stages.push((
        "inspect the end of help",
        Box::new(move |_, w, elapsed| {
            if elapsed < Duration::from_millis(300) {
                return false;
            }
            end_of_help(w);
            if w.window()
                .size()
                .to_logical(w.window().scale_factor())
                .height
                < 600.
            {
                shot(&last, "keys-end");
            }
            headless::press(Key::Home);
            true
        }),
    ));
    stages.push((
        "back to the first group",
        Box::new(|_, w, elapsed| {
            if elapsed < Duration::from_millis(300) {
                return false;
            }
            help(w);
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
            let container = native_ui_checks::element("skills-filters")
                .as_ref()
                .map(rect);
            for (id, label) in [
                ("all", "All (5)"),
                ("org", "Organization (1)"),
                ("group", "Group (1)"),
                ("managed", "Managed (1)"),
                ("personal", "Personal (1)"),
                ("mcp", "MCP Tools (1)"),
            ] {
                labels::chip(w, &format!("skills-filter:{id}"), label);
                let area = labelled(label);
                check(
                    area.zip(container).is_some_and(|(a, c)| {
                        within(&a, &c) && within(&c, &(0., 0., screen.width, screen.height))
                    }),
                    &format!("filter {label:?} in bounds {area:?}"),
                );
            }
            let right = labelled("MCP Tools (1)").zip(container);
            check(
                right.is_some_and(|(a, c)| (a.0 + a.2 - c.0 - c.2).abs() <= 10.),
                &format!("filter columns span the search area {right:?}"),
            );
            check(
                required_skill(w).is_some_and(|id| native_ui_checks::click(&id)),
                "click the required skill in the list",
            );
            true
        }),
    ));
    stages.push((
        "inspect the required skill",
        Box::new(move |_, w, elapsed| {
            let bridge = w.global::<SkillsInspectorBridge>();
            if elapsed < Duration::from_millis(400) {
                return false;
            }
            let selected = bridge.get_selected_row();
            check(
                bridge.get_has_selection() && selected.locked && selected.name == "Brand style",
                "the required skill opens its detail view",
            );
            shot(&detail, "tools-detail");
            let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
            let card = chrome_layout_checks::descendant(&tree, "skill-detail");
            for words in [
                "Brand style",
                "Organization",
                "Required",
                "Identifier",
                "Policy",
            ] {
                check(
                    card.as_ref()
                        .is_some_and(|c| errorbar::label_bounds(c, words).is_some()),
                    &format!("detail text fits: {words}"),
                );
            }
            check(native_ui_checks::click("skills-back"), "click Back to list");
            true
        }),
    ));
    stages.push((
        "choose the last filter",
        Box::new(|_, w, elapsed| {
            if elapsed < Duration::from_millis(300) {
                return false;
            }
            check(
                !w.global::<SkillsInspectorBridge>().get_has_selection(),
                "Back returned to the list",
            );
            check(
                native_ui_checks::click("skills-filter:mcp"),
                "click the last filter",
            );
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
            let row = native_ui_checks::element("skill-row:timetable")
                .as_ref()
                .map(rect);
            check(
                row.is_some_and(|r| r.3 > 0. && r.3 <= 165.),
                &format!("a lone server stays content-sized {row:?}"),
            );
            shot(&chosen, "tools-filtered");
            headless::press(Key::Escape);
            true
        }),
    ));
}
