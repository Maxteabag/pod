//! Render local budget and usage examples without saving a limit or refreshing the console.
use super::*;
use crate::{AppWindow, OrgBridge, OrgConsole};
use crate::org_view::check::{gallery_spending, item};
use clarp_core::{org_client::console::{Budget, Enforcement, Member, Person, Target, Usage}, tr};
use i_slint_core::items::{Clip, Flickable};

const GROUP: &str = "regional-passenger-information-and-accessible-station-announcements";
const MEMBER: &str = "member-418";

fn ready(w: &AppWindow) -> bool {
    w.get_surface() == "organization"
        && w.global::<OrgBridge>().get_active_tab() == "budgets"
        && w.global::<OrgConsole>().get_allowed()
}

fn populate(w: &AppWindow, service: &str, combined: bool) {
    let member = Member {
        person: Person {
            id: MEMBER.into(),
            name: "Isabella Nystad Fernández".into(),
            email: "isabella.nystad.fernandez@example.org".into(),
            role: "member".into(),
            groups: vec![GROUP.into()],
        },
        active: true,
        created_at: 1_797_800_000_000,
        host_id: None,
        host_name: None,
    };
    let budgets = vec![
        Budget {
            target: Target::Group(GROUP.into()),
            monthly: 12_345_678.90,
            spent: 12_345_679.01,
            mode: Enforcement::Soft,
            exceeded: true,
        },
        Budget {
            target: Target::User(MEMBER.into()),
            monthly: 0.0,
            spent: 0.0,
            mode: Enforcement::Hard,
            exceeded: false,
        },
    ];
    let usage = Usage {
        user_id: MEMBER.into(),
        group: (service != "tts").then(|| GROUP.to_owned()),
        service: service.into(),
        input: 1_234_567_890,
        output: 98_765_432,
        cached: 1_123_456_789,
        usd: 12_345.123456,
        nok: 125_431.75,
    };
    let mut entries = vec![usage];
    if combined {
        entries.push(Usage {
            user_id: MEMBER.into(),
            group: None,
            service: "tts".into(),
            input: 800,
            output: 120,
            cached: 0,
            usd: 3.25,
            nok: 32.50,
        });
    }
    gallery_spending(w, vec![member], budgets, entries);
}

fn choose(w: &AppWindow, row: usize) {
    let c = w.global::<OrgConsole>();
    let Some(cap) = c.get_caps().row_data(row) else {
        return check(false, "missing spending example");
    };
    c.invoke_choose_target(cap.index);
    check(c.get_target_index() == cap.index && c.get_hard() == cap.hard,
        "selected local spending example");
}

fn measure(w: &AppWindow, scene: &str) {
    let c = w.global::<OrgConsole>();
    println!("budget state {scene} amount={:?} hard={} selected={} caps={} services={} total={:?}",
        c.get_amount(), c.get_hard(), c.get_target_index(), c.get_caps().row_count(),
        c.get_usage().row_count(), c.get_total());
    for id in ["budget-target", "budget-amount", "budget-soft", "budget-hard",
        "budget-refresh", "budget-save", "budget-editor", "budget-limits", "budget-usage"]
    {
        // The editor and its fields exist only while the form is open.
        let form = !matches!(id, "budget-refresh" | "budget-limits" | "budget-usage");
        if form && !c.get_budget_open() {
            check(
                item(w, id).is_none(),
                &format!("{scene} {id} waits for New budget"),
            );
            continue;
        }
        let Some(node) = item(w, id) else {
            check(false, &format!("missing {id}"));
            continue;
        };
        let bounds = row_overlap_checks::rect(&node);
        let viewport = chrome_layout_checks::ancestors(node.clone())
            .find(|it| it.downcast::<Flickable>().is_some())
            .map(|it| row_overlap_checks::rect(&it));
        println!("budget control {scene} {id} {bounds:?} viewport {viewport:?}");
        if id == "budget-amount" {
            let clip = chrome_layout_checks::ancestors(node.clone())
                .find(|it| it.downcast::<Clip>().is_some_and(|c| c.as_pin_ref().clip()))
                .map(|it| row_overlap_checks::rect(&it));
            println!("budget input {scene} {bounds:?} clip {clip:?}");
            if matches!(scene, "group" | "zero" | "draft" | "readonly") {
                check(in_window(w, Some(bounds))
                    && viewport.is_some_and(|r| within(&bounds, &r))
                    && clip.is_some_and(|r| bounds.0 >= r.0 - 1.
                        && bounds.0 + bounds.2 <= r.0 + r.2 + 1.),
                    &format!("{scene} complete budget amount"));
            }
        }
        let visible = |r: Option<Rect>| {
            in_window(w, r) && r.zip(viewport).is_some_and(|(a, v)| within(&a, &v))
        };
        if id == "budget-save" && matches!(scene, "group" | "zero" | "draft" | "readonly" | "actions") {
            check(visible(Some(bounds)), &format!("{scene} save visible"));
        }
        if id == "budget-usage" && c.get_usage().row_count() == 1 {
            measure_service(w, scene, 0);
        }
        if id == "budget-limits" {
            for (i, cap) in c.get_caps().iter().enumerate() {
                let edit = item(w, &format!("budget-edit:{}", cap.index));
                let action = edit.as_ref().map(row_overlap_checks::rect);
                // i18n: Usage and budgets, load this limit in the editor above
                let caption = edit.as_ref().and_then(|button| errorbar::label_bounds(button, &tr!("Edit")));
                println!("budget edit {scene} {i} {action:?} caption {caption:?} viewport {viewport:?}");
                if scene == "limits" {
                    check(visible(action) && caption.zip(action).is_some_and(|(r, a)| within(&r, &a)),
                        &format!("{i} budget edit visible"));
                }
                for (part, text) in [("target", &cap.target), ("spend", &cap.spend)] {
                    let label = errorbar::label_bounds(&node, text.as_str());
                    println!("budget cap {scene} {i} {part} {text:?} {label:?}");
                    if scene == "limits" {
                        check(visible(label), &format!("{i} {part} limit text visible"));
                    }
                }
            }
        }
    }
}

// A single service costs the same as the total. Measure within the row
// so the card heading cannot satisfy a missing or clipped cost assertion.
fn measure_service(w: &AppWindow, scene: &str, index: usize) {
    let rows = w.global::<OrgConsole>().get_usage();
    let Some(entry) = rows.row_data(index) else {
        return check(false, "missing usage example");
    };
    let Some(row) = item(w, &format!("budget-service:{index}")) else {
        return check(false, "missing service row");
    };
    let viewport = chrome_layout_checks::ancestors(row.clone())
        .find(|it| it.downcast::<Flickable>().is_some())
        .map(|it| row_overlap_checks::rect(&it));
    let column = row_overlap_checks::rect(&row);
    let mut bottom = column.1;
    for (part, text) in [
        ("service", &entry.service), ("user", &entry.user), ("group", &entry.group),
        ("units", &entry.units), ("cost", &entry.cost),
    ] {
        let label = errorbar::label_bounds(&row, text.as_str());
        println!("budget usage {scene} {part} {text:?} {label:?}");
        if matches!(scene, "usage" | "ungrouped" | "custom" | "combined" | "second") {
            check(in_window(w, label) && label.zip(viewport).is_some_and(|(r, v)| {
                within(&r, &v) && r.1 >= bottom - 1. && r.2 >= column.2 - 1.
            }), &format!("{scene} {part} full usage line"));
            if let Some(r) = label {
                bottom = r.1 + r.3;
            }
        }
    }
}

fn reveal(id: &'static str) -> Stage {
    (id, Box::new(move |_, w, elapsed| {
        if !ready(w) || elapsed < Duration::from_millis(300) {
            return false;
        }
        let Some(card) = item(w, id) else {
            check(false, &format!("missing {id}"));
            return true;
        };
        let (_, y, _, _) = row_overlap_checks::rect(&card);
        let viewport = chrome_layout_checks::ancestors(card)
            .find(|it| it.downcast::<Flickable>().is_some())
            .map(|it| row_overlap_checks::rect(&it));
        if let Some((left, top, _, height)) = viewport {
            headless::wheel(left + 4., top + height * 0.6, top - y);
        } else {
            check(false, "missing budget viewport");
        }
        true
    }))
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push(("open local usage examples", Box::new(|_, w, _| {
        feeds::organization(w);
        let c = w.global::<OrgConsole>();
        // i18n: Organization header, role of the sample member
        c.set_role_label(tr!("Owner").into());
        c.on_save_cap(|| check(false, "unexpected budget submission"));
        w.global::<OrgBridge>().set_active_tab("budgets".into());
        gallery_spending(w, vec![], vec![], vec![]);
        c.set_loading(true);
        true
    })));
    stages.push(feeds::capture(out, "spend-01-loading", ready, |w| {
        measure(w, "loading");
        w.global::<OrgConsole>().set_loading(false);
    }));
    stages.push(feeds::capture(out, "spend-02-empty", ready, |w| {
        measure(w, "empty");
        check(item(w, "budget-new").is_some(), "New budget opens the form");
    }));
    stages.push(reveal("budget-usage"));
    stages.push(feeds::capture(out, "spend-03-no-usage", ready, |w| {
        measure(w, "no-usage");
        populate(w, "llm", false);
        w.global::<OrgConsole>().set_budget_open(true);
    }));
    stages.push(reveal("budget-editor"));
    stages.push(feeds::capture(out, "spend-04-unselected", ready, |w| {
        measure(w, "unselected");
        choose(w, 0);
    }));
    stages.push(feeds::capture(out, "spend-05-group", ready, |w| {
        measure(w, "group");
        choose(w, 1);
    }));
    stages.push(feeds::capture(out, "spend-06-zero", ready, |w| {
        measure(w, "zero");
        let c = w.global::<OrgConsole>();
        check(c.get_amount() == "0" && c.get_hard(), "hard zero limit retained");
        c.set_amount("1234567890.123456".into());
        c.set_hard(false);
    }));
    stages.push(feeds::capture(out, "spend-07-draft", ready, |w| {
        measure(w, "draft");
        let c = w.global::<OrgConsole>();
        c.set_budget_writable(false);
        // i18n: Usage and budgets, directory unavailable but usage and caps are still visible
        c.set_error(tr!("Some groups may be missing. Reload to edit budgets.").into());
    }));
    stages.push(feeds::capture(out, "spend-08-readonly", ready, |w| {
        measure(w, "readonly");
        let c = w.global::<OrgConsole>();
        c.set_error("".into());
        c.set_budget_writable(true);
        choose(w, 0);
    }));
    stages.push(reveal("budget-save"));
    stages.push(feeds::capture(out, "spend-09-actions", ready, |w| {
        measure(w, "actions");
    }));
    stages.push(reveal("budget-limits"));
    stages.push(feeds::capture(out, "spend-10-limits", ready, |w| {
        measure(w, "limits");
    }));
    stages.push(reveal("budget-usage"));
    stages.push(feeds::capture(out, "spend-11-usage", ready, |w| {
        measure(w, "usage");
        populate(w, "tts", false);
    }));
    stages.push(reveal("budget-usage"));
    stages.push(feeds::capture(out, "spend-12-ungrouped", ready, |w| {
        measure(w, "ungrouped");
        populate(w, "regional-passenger-information-and-accessibility-translation-service", false);
    }));
    stages.push(reveal("budget-usage"));
    stages.push(feeds::capture(out, "spend-13-custom", ready, |w| {
        measure(w, "custom");
    }));
    stages.push(reveal("budget-editor"));
    stages.push(feeds::capture(out, "spend-14-return", ready, |w| {
        measure(w, "return");
        check(w.global::<OrgConsole>().get_caps().row_count() == 2, "two local caps retained");
        populate(w, "llm", true);
    }));
    stages.push(reveal("budget-usage"));
    stages.push(feeds::capture(out, "spend-15-combined", ready, |w| {
        let c = w.global::<OrgConsole>();
        let total = c.get_total();
        let card = item(w, "budget-usage");
        let label = card.as_ref().and_then(|node| errorbar::label_bounds(node, total.as_str()));
        let viewport = card.and_then(|node| chrome_layout_checks::ancestors(node)
            .find(|it| it.downcast::<Flickable>().is_some())
            .map(|it| row_overlap_checks::rect(&it)));
        check(c.get_usage().row_count() == 2
            && c.get_usage().iter().all(|entry| entry.cost != total)
            && in_window(w, label) && label.zip(viewport).is_some_and(|(r, v)| within(&r, &v)),
            "combined usage total visible");
        measure_service(w, "combined", 0);
    }));
    stages.push(reveal("budget-service:1"));
    stages.push(feeds::capture(out, "spend-16-second", ready, |w| {
        measure_service(w, "second", 1);
    }));
}
