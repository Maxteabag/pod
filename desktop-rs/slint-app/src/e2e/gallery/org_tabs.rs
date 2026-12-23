//! Exercise local Organization destinations without loading any remote data.
use super::*;
use crate::{AppWindow, OrgBridge, OrgConsole, OrgGovBridge};
use crate::org_view::check::item;
use clarp_core::tr;
use i_slint_core::{
    accessibility::AccessibleStringProperty,
    items::Flickable};

const PAGES: [&str; 15] = [
    "connect", "rooms", "agents",
    "artifacts",
    "connectors",
    "members",
    "budgets", "policies", "skills", "mcp", "routing",
    "compliance",
    "setup", "managed-hosts", "audit",
];

fn for_member(page: &str) -> bool {
    matches!(
        page,
        "connect"
            | "rooms"
            | "agents"
            | "artifacts"
            | "connectors"
            | "policies"
            | "setup"
            | "audit"
    )
}

fn text(node: &i_slint_core::item_tree::ItemRc, what: AccessibleStringProperty) -> String {
    node.accessible_string_property(what)
        .unwrap_or_default()
        .to_string()
}

fn inspect(w: &AppWindow, name: &str, active: &str, owner: bool) {
    // Without room for the list, one menu names the open page.
    if let Some(menu) = item(w, "org-page-menu") {
        check(
            item(w, "org-pages").is_none(),
            &format!("{name} shows the menu instead of the list"),
        );
        let value = text(&menu, AccessibleStringProperty::Value);
        check(
            !value.is_empty() && errorbar::label_bounds(&menu, &value).is_some(),
            &format!("{name} menu names the open page"),
        );
        return;
    }
    let mut shown = 0;
    let mut previous = None;
    for page in PAGES {
        let entry = item(w, &format!("org-{page}"));
        check(entry.is_some() == (owner || for_member(page)), &format!("{name} {page} availability"));
        let Some(entry) = entry else { continue };
        let label = text(&entry, AccessibleStringProperty::Label);
        let r = row_overlap_checks::rect(&entry);
        let view = chrome_layout_checks::ancestors(entry.clone())
            .find(|it| it.downcast::<Flickable>().is_some())
            .map(|it| row_overlap_checks::rect(&it));
        println!("org page {name} {page} {label:?} rect {r:?} view {view:?}");
        if in_window(w, Some(r)) && view.is_some_and(|v| within(&r, &v)) {
            shown += 1;
            check(
                errorbar::label_bounds(&entry, &label).is_some(),
                &format!("{name} {page} full caption"),
            );
        }
        if let Some(bottom) = previous {
            check(
                r.1 >= bottom - 1.,
                &format!("{name} {page} follows the page before it"),
            );
        }
        previous = Some(r.1 + r.3);
        check(
            entry
                .accessible_string_property(AccessibleStringProperty::ItemSelected)
                .is_some_and(|s| (s == "true") == (page == active)),
            &format!("{name} {page} selection"),
        );
    }
    check(shown > 0, &format!("{name} has a visible destination"));
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push(("open local Organization pages", Box::new(|_, w, _| {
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
        org_parts::sample_groups(w);
        true
    })));
    for (name, page) in [
        ("tabs-01-start", "connect"), ("tabs-02-members", "members"),
        ("tabs-03-budgets", "budgets"), ("tabs-04-settings", "compliance"),
        ("tabs-05-connectors", "connectors"), ("tabs-06-rooms", "rooms"),
        ("tabs-07-agents", "agents"), ("tabs-08-artifacts", "artifacts"),
        ("tabs-09-policies", "policies"), ("tabs-10-skills", "skills"),
        ("tabs-11-servers", "mcp"), ("tabs-12-routing", "routing"),
        ("tabs-13-hosts", "managed-hosts"), ("tabs-14-activity", "audit"),
        ("tabs-15-setup", "setup"), ("tabs-16-member", "audit"),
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
                // The list takes a click; the menu is walked by the settings check.
                let entry = item(w, "org-rooms").map(|it| row_overlap_checks::rect(&it));
                if name == "tabs-06-rooms" && in_window(w, entry) {
                    crate::org_view::check::click(w, "org-rooms");
                    headless::pointer_exit();
                } else {
            org.invoke_select_tab(page.into());
                }
            true
        })));
        let out = out.to_owned();
        stages.push((name, Box::new(move |_, w, elapsed| {
            if elapsed < Duration::from_millis(350) || w.get_surface() != "organization" {
                return false;
            }
            check(w.global::<OrgBridge>().get_active_tab() == page, &format!("{name} selected"));
            shot(&out, name);
            inspect(w, name, page, owner);
            true
        })));
    }
}
