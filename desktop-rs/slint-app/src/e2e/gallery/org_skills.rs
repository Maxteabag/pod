//! Organization skills with isolated display data. No network mutations.
use super::*;
use crate::{AppWindow, OrgBridge, OrgGovBridge};
use clarp_core::org_client::OrgSkill;
use clarp_core::tr;
use i_slint_core::{item_tree::ItemRc, window::WindowInner};

fn wheel(bottom: bool) {
    let (width, height, _) = headless::size_from_env();
    headless::wheel(width as f32 * 0.6, height as f32 * 0.8, if bottom { -2400. } else { 2400. });
}

fn record_action(w: &AppWindow, scene: &str, label: &str) {
    let bounds = labelled(label);
    println!("org action {scene} {label:?} {bounds:?} in window {}", in_window(w, bounds));
    check(in_window(w, bounds), &format!("{scene} action in view"));
}

// Measure each card when it is the first result. In a short window the
// remaining rows can be entirely below the scroll viewport.
fn inspect_row(w: &AppWindow, id: &str, title: &str, scope: &str, policy: &str) {
    let rows = w.global::<OrgGovBridge>().get_gov_skills();
    check(rows.row_count() == 1 && rows.row_data(0).is_some_and(|sk| sk.id == id),
        &format!("{id} is the only result"));
    let tree = ItemRc::new_root(WindowInner::from_pub(w.window()).component());
    let row = chrome_layout_checks::descendant(&tree, &format!("org-skill-row:{id}"));
    let fits = |label: &str| {
        let bounds = row.as_ref().and_then(|r| errorbar::label_bounds(r, label));
        println!("org label {id} {label:?} {bounds:?}");
        in_window(w, bounds)
    };
    check(fits(title) && fits(scope) && fits(policy), &format!("{id} title and metadata fit"));
    if id == "transfer" {
        check(fits(&tr!("Disabled")), "disabled listed independently of policy");
    }
}

fn ready(w: &AppWindow) -> bool {
    w.get_surface() == "organization"
        && w.global::<OrgBridge>().get_active_tab() == "skills"
        && w.global::<OrgGovBridge>().get_is_governance_admin()
}

fn filter(w: &AppWindow, scope: &str, query: &str) {
    let b = w.global::<OrgGovBridge>();
    b.set_skills_scope_filter(scope.into());
    b.set_skills_search(query.into());
    b.invoke_filter_gov_skills();
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push(("open sample skills", Box::new(|_, w, _| {
        feeds::organization(w);
        w.global::<crate::OrgConsole>().set_role_label(tr!("Owner").into());
        let skills = [
            ("style", "Brand style", "1.2", "org", "required"),
            ("brief", "Trip briefs", "", "group:design", "approved"),
            ("transfer", "Cross-border passenger transfer summary", "v2.1", "group:travel-planning", "denied"),
        ].into_iter().map(|(id, name, version, scope, policy)| OrgSkill {
            id: id.into(), name: name.into(), version: version.into(), scope: scope.into(),
            policy: policy.into(), enabled: policy != "denied", locked: policy == "required",
            description: format!("{name} for rail and ferry journeys."),
            content: "Include changes of train and the walking time between platforms.".into(),
            ..Default::default()
        }).collect();
        crate::org_view::check::gallery_skills(w, skills);
        true
    })));
    stages.push(feeds::capture(out, "org-skills-01-list", ready, |w| {
        record_action(w, "list", &tr!("Refresh"));
        check(w.global::<OrgGovBridge>().get_gov_skills().row_count() == 3, "three sample skills");
        wheel(true);
    }));
    stages.push(feeds::capture(out, "org-skills-02-create", ready, |w| {
        record_action(w, "create", &tr!("Save Skill"));
        let b = w.global::<OrgGovBridge>();
        for (code, label) in [
            ("required", tr!("skills.policy" => "Required")),
            ("denied", tr!("skills.policy" => "Denied")),
            ("approved", tr!("skills.policy" => "Approved")),
        ] {
            let id = format!("org-skill-policy-{code}");
            labels::chip(w, &id, &label);
            check(native_ui_checks::click(&id) && b.get_skill_policy() == code,
                &format!("localized policy selects {code}"));
        }
        b.invoke_edit_gov_skill("transfer".into());
        wheel(true);
    }));
    stages.push(feeds::capture(out, "org-skills-03-edit", ready, |w| {
        record_action(w, "edit", &tr!("Update Skill"));
        let b = w.global::<OrgGovBridge>();
        check(b.get_skill_edit_id() == "transfer" && b.get_skill_version() == "v2.1"
            && b.get_skill_policy() == "denied"
            && !b.get_skill_enabled() && b.get_skill_scope() == "group:travel-planning",
            "editor retains the disabled skill and its policy");
        b.invoke_clear_skill_form();
        filter(w, "group", "");
        wheel(false);
    }));
    stages.push(feeds::capture(out, "org-skills-04-groups", ready, |w| {
        record_action(w, "groups", &tr!("Refresh"));
        let b = w.global::<OrgGovBridge>();
        check(b.get_skill_edit_id().is_empty() && b.get_skill_policy() == "approved"
            && b.get_gov_skills().row_count() == 2, "cancel restores defaults and group filter");
        b.set_skills_group_filter("design".into());
        filter(w, "group", "brief");
    }));
    stages.push(feeds::capture(out, "org-skills-05-match", ready, |w| {
        let rows = w.global::<OrgGovBridge>().get_gov_skills();
        check(rows.row_count() == 1 && rows.row_data(0).is_some_and(|sk| sk.id == "brief"),
            "named group finds its skill");
        filter(w, "group", "absent");
    }));
    stages.push(feeds::capture(out, "org-skills-06-empty", ready, |w| {
        check(w.global::<OrgGovBridge>().get_gov_skills().row_count() == 0, "unmatched group search");
        filter(w, "org", "");
        w.global::<OrgGovBridge>().invoke_edit_gov_skill("style".into());
    }));
    stages.push(feeds::capture(out, "org-skills-07-org", ready, |w| {
        inspect_row(w, "style", "Brand style v1.2", &tr!("Organization"), &tr!("skills.policy" => "Required"));
        let b = w.global::<OrgGovBridge>();
        check(b.get_gov_skills().row_count() == 1 && b.get_skill_policy() == "required",
            "organization skill retains its required policy");
        wheel(true);
    }));
    stages.push(feeds::capture(out, "org-skills-08-required", ready, |w| {
        record_action(w, "required", &tr!("Update Skill"));
        w.global::<OrgGovBridge>().invoke_clear_skill_form();
        filter(w, "all", &tr!("skills.policy" => "Approved"));
        wheel(false);
    }));
    stages.push(feeds::capture(out, "org-skills-09-localized", ready, |w| {
        inspect_row(w, "brief", "Trip briefs", &tr!("Group · {}", "design"), &tr!("skills.policy" => "Approved"));
        let b = w.global::<OrgGovBridge>();
        println!("org search localized {} | {}", b.get_skills_search(), b.get_gov_skills().row_count());
        let rows = b.get_gov_skills();
        check(rows.row_count() == 1 && rows.row_data(0).is_some_and(|sk| sk.id == "brief"),
            "localized policy finds the approved skill");
        filter(w, "all", &tr!("Group · {}", "design"));
        let rows = b.get_gov_skills();
        check(rows.row_count() == 1 && rows.row_data(0).is_some_and(|sk| sk.id == "brief"),
            "localized scope finds the design skill");
        filter(w, "all", "approved");
    }));
    stages.push(feeds::capture(out, "org-skills-10-english", ready, |w| {
        let rows = w.global::<OrgGovBridge>().get_gov_skills();
        check(rows.row_count() == 1 && rows.row_data(0).is_some_and(|sk| sk.id == "brief"),
            "English policy finds the approved skill");
        filter(w, "all", &tr!("skills.policy" => "Denied"));
    }));
    stages.push(feeds::capture(out, "org-skills-11-disabled", ready, |w| {
        inspect_row(w, "transfer", "Cross-border passenger transfer summary v2.1",
            &tr!("Group · {}", "travel-planning"), &tr!("skills.policy" => "Denied"));
    }));
}
