//! Organization skills with isolated display data. No network mutations.
use super::org_parts::{action, field, label, press, reveal, shows};
use super::*;
use crate::{AppWindow, OrgGovBridge};
use clarp_core::org_client::OrgSkill;
use clarp_core::tr;

fn ready(w: &AppWindow) -> bool {
    shows(w, "skills")
        && w.global::<OrgGovBridge>().get_is_governance_admin()
}

fn filter(w: &AppWindow, scope: &str, query: &str) {
    let b = w.global::<OrgGovBridge>();
    b.set_skills_scope_filter(scope.into());
    b.set_skills_search(query.into());
    b.invoke_filter_gov_skills();
}

fn only(w: &AppWindow, id: &str, what: &str) {
    let rows = w.global::<OrgGovBridge>().get_gov_skills();
    check(
        rows.row_count() == 1 && rows.row_data(0).is_some_and(|sk| sk.id == id),
        &format!("{what} finds only {id}"),
    );
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push(("open sample skills", Box::new(|_, w, _| {
        feeds::organization(w);
        w.global::<crate::OrgConsole>().set_role_label(tr!("Owner").into());
            org_parts::sample_groups(w);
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
        action(w, "org-skill-add", &tr!("Add skill…"));
        check(w.global::<OrgGovBridge>().get_gov_skills().row_count() == 3, "three sample skills");
        label(w, "org-skill-row:style", "Brand style");
        label(w, "org-skill-row:style", "1.2");
        label(
            w,
            "org-skill-row:style",
            &tr!("{0}, required", tr!("Everyone")),
        );
        filter(w, "group", "transfer");
    }));
    stages.push(feeds::capture(out, "org-skills-02-denied", ready, |w| {
        only(w, "transfer", "a word from the name");
        label(
            w,
            "org-skill-row:transfer",
            "Cross-border passenger transfer summary",
        );
        label(w, "org-skill-row:transfer", &tr!("Denied and disabled"));
        label(w, "org-skill-row:transfer", "Travel planning");
    }));
    stages.push(open_row_menu("open the skill's menu"));
    stages.push(pick_row_action("choose Delete", 0));
    stages.push(feeds::capture(out, "org-skills-03-question", ready, |w| {
        let b = w.global::<OrgGovBridge>();
        check(
            b.get_confirming() == "skill:transfer",
            "Delete asks in the row",
        );
        check(
            in_window(w, labelled(&tr!("Delete skill"))),
            "the button repeats the action",
        );
        b.set_confirming("".into());
        filter(w, "group", "absent");
    }));
    stages.push(feeds::capture(out, "org-skills-04-empty", ready, |w| {
        check(
            in_window(w, labelled(&tr!("No skills match these filters."))),
            "an empty search is explained",
        );
        for query in [
            tr!("skills.policy" => "Approved"),
            "approved".into(),
            "Design".into(),
        ] {
            filter(w, "all", &query);
            only(w, "brief", &query);
        }
        w.global::<OrgGovBridge>()
            .invoke_edit_gov_skill("transfer".into());
    }));
    stages.push(feeds::capture(out, "org-skills-05-edit", ready, |w| {
        let b = w.global::<OrgGovBridge>();
        check(
            b.get_skill_form()
                && b.get_skill_edit_id() == "transfer"
                && b.get_skill_version() == "v2.1"
                && b.get_skill_policy() == "denied"
                && !b.get_skill_enabled()
                && b.get_skill_scope() == "group:travel-planning",
            "the form holds the skill",
        );
        field(
            w,
            "org-skill-name",
            "Cross-border passenger transfer summary",
        );
        label(w, "org-skill-scope", "Travel planning");
    }));
    stages.push(reveal("org-skill-policy-denied"));
    stages.push(feeds::capture(out, "org-skills-06-policy", ready, |w| {
        let b = w.global::<OrgGovBridge>();
        for (code, text) in [
            ("required", tr!("skills.policy" => "Required")),
            ("denied", tr!("skills.policy" => "Denied")),
            ("approved", tr!("skills.policy" => "Approved")),
        ] {
            let id = format!("org-skill-policy-{code}");
            labels::chip(w, &id, &text);
            check(native_ui_checks::click(&id) && b.get_skill_policy() == code,
                &format!("localized policy selects {code}"));
        }
    }));
    stages.push(reveal("org-skill-save"));
    stages.push(feeds::capture(out, "org-skills-07-save", ready, |w| {
        action(w, "org-skill-save", &tr!("Update skill"));
        action(w, "org-skill-cancel", &tr!("Cancel"));
    }));
    stages.push(press("org-skill-cancel"));
    stages.push(feeds::capture(out, "org-skills-08-list", ready, |w| {
        let b = w.global::<OrgGovBridge>();
        check(!b.get_skill_form() && b.get_skill_edit_id().is_empty() && b.get_skill_policy() == "approved", "Cancel restores the defaults");
        check(b.get_skills_search() == "Design",
            "the search is still there after the form");
    }));
}
