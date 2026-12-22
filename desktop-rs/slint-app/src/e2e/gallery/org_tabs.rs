//! Exercise local Organization destinations without loading any remote data.
use super::*;
use crate::{AppWindow, OrgBridge, OrgConsole, OrgGovBridge};
use crate::org_view::check::item;
use clarp_core::tr;
use i_slint_core::{accessibility::AccessibleStringProperty, items::Flickable};

const TABS: [&str; 14] = [
    "connect", "members", "budgets", "compliance", "connectors", "rooms", "agents",
    "artifacts", "policies", "skills", "mcp", "routing", "managed-hosts", "audit",
];

fn inspect(w: &AppWindow, name: &str, active: &str, owner: bool) {
    let mut shown = 0;
    let mut previous = None;
    for tab in TABS {
        let for_member = matches!(tab, "connect" | "connectors" | "rooms" | "agents" | "artifacts" | "policies" | "audit");
        let button = item(w, &format!("org-{tab}"));
        check(button.is_some() == (owner || for_member), &format!("{name} {tab} availability"));
        let Some(button) = button else { continue };
        let label = button.accessible_string_property(AccessibleStringProperty::Label).unwrap_or_default();
        let r = row_overlap_checks::rect(&button);
        let text = errorbar::label_bounds(&button, label.as_str());
        let viewport = chrome_layout_checks::ancestors(button)
            .find(|it| it.downcast::<Flickable>().is_some())
            .map(|it| row_overlap_checks::rect(&it));
        let inside = in_window(w, Some(r)) && viewport.is_some_and(|v| within(&r, &v));
        println!("org strip {name} {tab} {label:?} rect {r:?} viewport {viewport:?} text {text:?} inside {inside}");
        if let Some(right) = previous {
            check(r.0 >= right - 1., &format!("{name} {tab} follows previous tab"));
        }
        previous = Some(r.0 + r.2);
        if inside {
            shown += 1;
        }
        if tab == active {
            println!("org selected {name} {tab} inside {inside}");
        }
    }
    check(shown > 0, &format!("{name} has a visible destination"));
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push(("open local Organization tabs", Box::new(|_, w, _| {
        feeds::organization(w);
        crate::org_view::check::gallery_members(w, Vec::new(), Vec::new());
        let org = w.global::<OrgBridge>();
        let weak = w.as_weak();
        org.on_select_tab(move |tab| {
            if let Some(w) = weak.upgrade() {
                w.global::<OrgBridge>().set_active_tab(tab);
            }
        });
        org.set_org_id("transit".into());
        org.set_org_name("Regional Rail".into());
        let gov = w.global::<OrgGovBridge>();
        gov.set_is_governance_admin(true);
        gov.set_is_org_admin(true);
        true
    })));
    for (name, tab) in [
        ("tabs-01-start", "connect"), ("tabs-02-members", "members"),
        ("tabs-03-budgets", "budgets"), ("tabs-04-settings", "compliance"),
        ("tabs-05-connectors", "connectors"), ("tabs-06-rooms", "rooms"),
        ("tabs-07-agents", "agents"), ("tabs-08-artifacts", "artifacts"),
        ("tabs-09-policies", "policies"), ("tabs-10-skills", "skills"),
        ("tabs-11-servers", "mcp"), ("tabs-12-routing", "routing"),
        ("tabs-13-hosts", "managed-hosts"), ("tabs-14-activity", "audit"),
        ("tabs-15-return", "connect"), ("tabs-16-member", "audit"),
    ] {
        let owner = name != "tabs-16-member";
        stages.push(("select local destination", Box::new(move |_, w, _| {
            let org = w.global::<OrgBridge>();
            if !owner {
                org.set_user_role("member".into());
                w.global::<OrgConsole>().set_role_label(tr!("Member").into());
                let gov = w.global::<OrgGovBridge>();
                gov.set_is_governance_admin(false);
                gov.set_is_org_admin(false);
            }
            org.invoke_select_tab(tab.into());
            true
        })));
        let out = out.to_owned();
        stages.push((name, Box::new(move |_, w, elapsed| {
            if elapsed < Duration::from_millis(350) || w.get_surface() != "organization" {
                return false;
            }
            check(w.global::<OrgBridge>().get_active_tab() == tab, &format!("{name} selected"));
            shot(&out, name);
            inspect(w, name, tab, owner);
            true
        })));
    }
}
