//! Inspect skill sources and a tool with the fake Host's five loaded entries.
use super::*;
use clarp_core::tr;
use crate::SkillsInspectorBridge;
use i_slint_core::{item_tree::ItemRc, window::WindowInner};

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push(("open loaded skills", Box::new(|_, w, _| {
        run_command(w, "loaded-skills");
        true
    })));
    for (filter, name, expected, detail) in [
        ("all", "skills-01-all", "Brand style", None),
        ("org", "skills-02-org", "Brand style", Some("skills-03-required")),
        ("group", "skills-04-group", "Trip briefs", Some("skills-05-approved")),
        ("managed", "skills-06-managed", "Meeting notes", Some("skills-07-builtin")),
        ("personal", "skills-08-personal", "Travel receipts", None),
        ("mcp", "skills-09-tool", "Timetable", Some("skills-10-connection")),
    ] {
        let dir = out.to_owned();
        stages.push(("choose source", Box::new(move |_, w, elapsed| {
            let b = w.global::<SkillsInspectorBridge>();
            if elapsed < Duration::from_millis(350) || w.get_overlay() != "skills-inspector"
                || b.get_loading() || b.get_has_selection() || b.get_all_count() != 5
            {
                return false;
            }
            check(b.get_supported() && b.get_error().is_empty(), "loaded skills available");
            check(native_ui_checks::click(&format!("skills-filter:{filter}")), &format!("click {filter}"));
            true
        })));
        stages.push((name, Box::new(move |_, w, elapsed| {
            let b = w.global::<SkillsInspectorBridge>();
            if elapsed < Duration::from_millis(350) || b.get_filter() != filter {
                return false;
            }
            let rows = b.get_rows();
            let Some(first) = rows.row_data(0) else { return false };
            check(
                rows.row_count() == (if filter == "all" { 5 } else { 1 })
                    && first.name == expected && first.locked == (expected == "Brand style"),
                &format!("{name} expected source and item"),
            );
            println!("inspector row {filter} {} | {} | {} | {}", first.name, first.badge_label, first.scope_label, first.policy);
            let badge = match filter {
                "all" | "org" => tr!("Organization"),
                "group" => tr!("Group · {}", "design"),
                "managed" => tr!("Managed"),
                "personal" | "mcp" => tr!("Personal"),
                _ => unreachable!(),
            };
            let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
            let row = chrome_layout_checks::descendant(&tree, &format!("skill-row:{}", first.id));
            check(
                first.badge_label == badge.as_str()
                    && row.as_ref().is_some_and(|item| errorbar::label_bounds(item, &badge).is_some()),
                &format!("{name} localized badge fits"),
            );
            shot(&dir, name);
            if detail.is_some() {
                check(native_ui_checks::click(&format!("skill-row:{}", first.id)), "open entry details");
            }
            true
        })));
        if let Some(scene) = detail {
            let dir = out.to_owned();
            stages.push((scene, Box::new(move |_, w, elapsed| {
                let b = w.global::<SkillsInspectorBridge>();
                if elapsed < Duration::from_millis(350) || !b.get_has_selection() {
                    return false;
                }
                let selected = b.get_selected_row();
                check(selected.name == expected && (selected.kind == "mcp") == (filter == "mcp"),
                    &format!("{scene} selected item"));
                let (scope, policy) = match filter {
                    "org" => (tr!("Organization"), tr!("skills.policy" => "Required")),
                    "group" => (tr!("Group · {}", "design"), tr!("skills.policy" => "Approved")),
                    "managed" => (tr!("Managed by Pod"), String::new()),
                    "mcp" => (tr!("Personal"), String::new()),
                    _ => unreachable!(),
                };
                check(
                    selected.scope_label == scope.as_str() && selected.policy == policy.as_str()
                        && (filter != "mcp" || (selected.id == "timetable" && selected.meta == "HTTP")),
                    &format!("{scene} localized detail metadata"),
                );
                shot(&dir, scene);
                check(native_ui_checks::click("skills-back"), "return to skills list");
                true
            })));
        }
    }
    for (name, query) in [
        ("skills-11-missing", "no matching crossing".to_owned()),
        ("skills-12-localized", tr!("Organization")),
        ("skills-13-english", "Organization".to_owned()),
    ] {
        let dir = out.to_owned();
        stages.push(("search skill sources", Box::new(move |_, w, elapsed| {
            let b = w.global::<SkillsInspectorBridge>();
            if elapsed < Duration::from_millis(350) || b.get_has_selection() {
                return false;
            }
            b.invoke_set_filter("all".into());
            b.invoke_set_query(query.clone().into());
            check(b.get_query() == query.as_str(), "search field matches request");
            true
        })));
        stages.push((name, Box::new(move |_, w, elapsed| {
            let b = w.global::<SkillsInspectorBridge>();
            if elapsed < Duration::from_millis(350) || b.get_filter() != "all" {
                return false;
            }
            let rows = b.get_rows();
            println!("inspector search {name} {} | {}", b.get_query(), rows.row_count());
            if name == "skills-11-missing" {
                check(rows.row_count() == 0, "unmatched search has no results");
            } else {
                check(rows.row_count() == 1 && rows.row_data(0).is_some_and(|row| row.name == "Brand style"),
                    if name == "skills-13-english" {
                        "English source search finds required skill"
                    } else {
                        "localized source search finds required skill"
                    });
            }
            shot(&dir, name);
            true
        })));
    }
}
