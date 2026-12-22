//! Exercise local Organization destinations without loading any remote data.
use super::*;
use crate::{AppWindow, OrgBridge, OrgConsole, OrgGovBridge};
use crate::org_view::check::item;
use clarp_core::tr;
use i_slint_core::{
    accessibility::AccessibleStringProperty,
    items::{ComplexText, Flickable, SimpleText},
};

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
        // A tab's origin can sit outside the strip even when its inset
        // caption is entirely visible. Measure the rendered text itself.
        let mut caption = None;
        row_overlap_checks::visit(&button, &mut |child| {
            if child.is_visible()
                && (child.downcast::<SimpleText>().is_some()
                    || child.downcast::<ComplexText>().is_some())
            {
                caption = Some(child.clone());
            }
            caption.is_some()
        });
        let viewport = chrome_layout_checks::ancestors(button.clone())
            .find(|it| it.downcast::<Flickable>().is_some())
            .map(|it| row_overlap_checks::rect(&it));
        let inside = in_window(w, Some(r)) && viewport.is_some_and(|v| within(&r, &v));
        // Only fully exposed tabs promise an unabridged label. Check
        // partial tabs against their exposed area below.
        let text = caption.as_ref()
            .filter(|_| inside)
            .and_then(|node| errorbar::label_bounds(node, label.as_str()))
            .filter(|t| within(t, &r) && viewport.is_some_and(|v| within(t, &v)));
        println!("org strip {name} {tab} {label:?} rect {r:?} viewport {viewport:?} text {text:?} inside {inside}");
        if let Some(view) = viewport {
            if inside {
                check(text.is_some(), &format!("{name} {tab} full caption"));
            } else if r.0 < view.0 + view.2 && r.0 + r.2 > view.0 {
                // Partial neighbors can elide but never paint past the track.
                let caption = caption.as_ref().map(row_overlap_checks::rect);
                println!("org edge {name} {tab} caption {caption:?}");
                let exposed = (r.0 + r.2).min(view.0 + view.2) - r.0.max(view.0);
                check(
                    caption.map_or(exposed < 2. * r.3, |b| within(&b, &view) && within(&b, &r)),
                    &format!("{name} {tab} edge caption contained"),
                );
            }
        }
        if let Some(right) = previous {
            check(r.0 >= right - 1., &format!("{name} {tab} follows previous tab"));
        }
        previous = Some(r.0 + r.2);
        if inside {
            shown += 1;
        }
        if tab == active {
            check(
                inside && !label.is_empty() && text.is_some_and(|t| within(&t, &r)),
                &format!("{name} selected tab and label visible"),
            );
            println!("org selected {name} {tab} inside {inside}");
        }
    }
    check(shown > 0, &format!("{name} has a visible destination"));
}

// Browse a clipped strip without changing the selected destination. Only
// dispatch a pointer event when its target is fully inside the window.
fn browse() -> Stage {
    let mut step = 0;
    let mut start = 0.;
    let mut since = Duration::ZERO;
    ("browse Organization tabs", Box::new(move |_, w, elapsed| {
        if elapsed - since < Duration::from_millis(300) {
            return false;
        }
        let rect = |id| item(w, id).as_ref().map(row_overlap_checks::rect);
        let Some(first) = rect("org-connect") else {
            check(false, "missing Overview");
            return true;
        };
        let click = |target: Option<Rect>| {
            if let Some((x, y, width, height)) = target.filter(|r| in_window(w, Some(*r))) {
                headless::click(x + width / 2., y + height / 2.);
                headless::pointer_exit();
            } else {
                check(false, "navigation target outside window");
            }
        };
        let org = w.global::<OrgBridge>();
        if step < 5 {
            check(org.get_active_tab() == "connect", "scrolling keeps Overview selected");
        }
        println!("org browse step {step} first {first:?}");
        match step {
            0 => {
                start = first.0;
                if let Some(right) = rect("org-tabs-right") {
                    let left = rect("org-tabs-left");
                    check(left.is_some_and(|r| r.0 + r.2 <= first.0), "arrows flank the tabs");
                    click(Some(right));
                } else {
                    check(in_window(w, rect("org-audit")) && rect("org-tabs-left").is_none(),
                        "all tabs fit without arrows");
                    step = 4;
                    click(rect("org-members"));
                }
            }
            1 => {
                check(first.0 < start - 1., "right arrow reveals later tabs");
                click(rect("org-tabs-left"));
            }
            2 => {
                check((first.0 - start).abs() <= 1., "left arrow restores Overview");
                headless::wheel(start + first.2 / 2., first.1 + first.3 / 2., -180.);
            }
            3 => {
                check(first.0 < start - 1., "mouse wheel reveals later tabs");
                headless::wheel(start + first.2 / 2., first.1 + first.3 / 2., 180.);
            }
            4 => {
                check((first.0 - start).abs() <= 1., "reverse wheel restores Overview");
                click(rect("org-members"));
            }
            _ => {
                check(org.get_active_tab() == "members", "pointer opens Members after browsing");
                return true;
            }
        }
        since = elapsed;
        step += 1;
        false
    }))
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
        if !owner {
            stages.push(browse());
        }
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
