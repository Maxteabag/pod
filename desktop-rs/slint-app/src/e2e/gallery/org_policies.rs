//! Isolated policy summaries and unsaved drafts. No access or policy changes.
use super::*;
use i_slint_core::items::{Clip, Flickable};
use crate::{AppWindow, OrgBridge};
use crate::org_view::check::{gallery_directory_item, gallery_shared_skill};
use clarp_core::{org_client::OrgSignedBundle, tr};

fn ready(w: &AppWindow) -> bool {
    w.get_surface() == "organization" && w.global::<OrgBridge>().get_active_tab() == "policies"
}

// Check the painted input against its own clip, not just the outer field.
// A correct value in the model can still have its last characters hidden.
fn visible_field(w: &AppWindow, id: &str) {
    let Some(input) = crate::org_view::check::item(w, id) else {
        return check(false, &format!("missing {id}"));
    };
    let field = row_overlap_checks::rect(&input);
    let clip = chrome_layout_checks::ancestors(input.clone())
        .find(|it| it.downcast::<Clip>().is_some_and(|c| c.as_pin_ref().clip()))
        .map(|it| row_overlap_checks::rect(&it));
    let viewport = chrome_layout_checks::ancestors(input)
        .find(|it| it.downcast::<Flickable>().is_some())
        .map(|it| row_overlap_checks::rect(&it));
    println!("policy field {id} {field:?} clip {clip:?} viewport {viewport:?}");
    check(in_window(w, Some(field))
        && clip.is_some_and(|r| field.0 >= r.0 - 1. && field.0 + field.2 <= r.0 + r.2 + 1.)
        && viewport.is_some_and(|r| within(&field, &r)),
        &format!("{id} value visible without panning"));
}

fn label(w: &AppWindow, id: &str, value: &str) {
    let Some(card) = crate::org_view::check::item(w, id) else {
        return check(false, &format!("missing {id}"));
    };
    let text = errorbar::label_bounds(&card, value);
    let viewport = chrome_layout_checks::ancestors(card)
        .find(|it| it.downcast::<Flickable>().is_some())
        .map(|it| row_overlap_checks::rect(&it));
    println!("policy label {id} {value:?} {text:?} panel {viewport:?}");
    check(in_window(w, text) && text.zip(viewport).is_some_and(|(t, v)| within(&t, &v)),
        &format!("{id} complete label"));
}

fn action(w: &AppWindow, scene: &str, id: &str) {
    let item = crate::org_view::check::item(w, id);
    let bounds = item.as_ref().map(row_overlap_checks::rect);
    let viewport = item.and_then(|it| {
        chrome_layout_checks::ancestors(it)
            .find(|outer| outer.downcast::<Flickable>().is_some())
            .map(|outer| row_overlap_checks::rect(&outer))
    });
    println!("policy control {scene} {id} {bounds:?} in window {}", in_window(w, bounds));
    let visible = bounds.zip(viewport).is_some_and(|(r, v)| within(&r, &v));
    println!("policy viewport {scene} {id} {viewport:?} visible {visible}");
    check(visible && in_window(w, bounds), &format!("{scene} {id} fits"));
    let caption = match id {
        // i18n: Organization, reload the profile or policy bundle.
        "profile-reload" | "bundle-reload" => tr!("Refresh"),
        // i18n: Organization, button to create a group.
        "group-create" => tr!("Create Group"),
        // i18n: Organization, button to add a member.
        "group-add" => tr!("Add Member"),
        // i18n: Organization, save the current policy.
        "policy-save" => tr!("Save Policy"),
        // i18n: Organization, publish a skill.
        "skill-publish" => tr!("Publish Skill"),
        _ => return,
    };
    label(w, id, &caption);
}

// Wait for the layout to settle after adding rows. Scroll over the gutter
// to avoid sending a wheel event to the nested skill editor.
fn reveal(id: &'static str) -> Stage {
    (id, Box::new(move |_, w, elapsed| {
        if !ready(w) || elapsed < Duration::from_millis(300) {
            return false;
        }
        let Some(item) = crate::org_view::check::item(w, id) else {
            check(false, &format!("missing policy target {id}"));
            return true;
        };
        let (x, y, _, h) = row_overlap_checks::rect(&item);
        let viewport = chrome_layout_checks::ancestors(item)
            .find(|outer| outer.downcast::<Flickable>().is_some())
            .map(|outer| row_overlap_checks::rect(&outer));
        if let Some((left, top, _, height)) = viewport {
            let distance = top + height - 16. - y - h;
            println!("policy scroll {id} {x} {y} by {distance}");
            // The group identifier precedes the speech toggle. If we arrive
            // from Save, the toggle can already be visible right at the top.
            // Align its lower edge so both controls fit in the same frame.
            if distance < 0. || y < top
                || (id == "policy-speech" && w.global::<OrgBridge>().get_policy_target() == "group")
            {
                headless::wheel(left + 4., top + height * 0.6, distance);
            }
        } else {
            check(false, &format!("missing policy panel {id}"));
        }
        true
    }))
}

fn headers(w: &AppWindow, scene: &str) {
    action(w, scene, "profile-reload");
    action(w, scene, "bundle-reload");
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push(("open isolated policies", Box::new(|_, w, _| {
        feeds::organization(w);
        // i18n: Organization header, role of the sample member.
        w.global::<crate::OrgConsole>().set_role_label(tr!("Owner").into());
        let org = w.global::<OrgBridge>();
        org.set_active_tab("policies".into());
        org.set_user_id("alex".into());
        true
    })));
    stages.push(feeds::capture(out, "policies-01-unloaded", ready, |w| {
        headers(w, "unloaded");
        // i18n: Active policies, state before the bundle is loaded.
        label(w, "bundle-card", &tr!("No policy details loaded."));
        let org = w.global::<OrgBridge>();
        check(org.get_bundle_revision().is_empty(), "no policy bundle loaded");
        org.set_user_display_name("".into());
        crate::org_view::check::gallery_bundle(w, &OrgSignedBundle {
            effective_classification: "internal".into(),
            ..Default::default()
        });
    }));
    stages.push(feeds::capture(out, "policies-02-email", ready, |w| {
        headers(w, "email");
        label(w, "profile-card", "alex@example.org");
        label(w, "bundle-card", "v0");
        let org = w.global::<OrgBridge>();
        check(org.get_signed_in() && !org.get_user_email().is_empty(), "signed in without display name");
        org.set_user_display_name("Alexandra Louise Morgan-Sørensen".into());
        org.set_user_email("".into());
        org.set_user_groups_label("regional-timetable-planning, station-accessibility".into());
        org.set_user_admin_groups_label("station-accessibility".into());
    }));
    stages.push(feeds::capture(out, "policies-03-name", ready, |w| {
        headers(w, "name");
        label(w, "profile-card", "Alexandra Louise Morgan-Sørensen");
        let org = w.global::<OrgBridge>();
        org.set_user_email("alexandra.louise.morgan@example.org".into());
        org.set_user_id("station-accessibility-coordinator".into());
        crate::org_view::check::gallery_bundle(w, &OrgSignedBundle {
            revision: 415,
            effective_classification: "confidential_local".into(),
            require_local_stt: true,
            denied_tools: vec!["publish-announcement".into(), "share-document".into()],
            denied_domains: vec!["unpublished-timetables.invalid".into(), "preview.invalid".into()],
            ..Default::default()
        });
    }));
    stages.push(feeds::capture(out, "policies-04-bundle", ready, |w| {
        headers(w, "bundle");
        label(w, "profile-card", "alexandra.louise.morgan@example.org");
        label(w, "bundle-card", "v415");
        check(w.global::<OrgBridge>().get_bundle_revision() == "415", "loaded bundle");
    }));
    stages.push(reveal("policy-summary"));
    stages.push(feeds::capture(out, "policies-04-summary", ready, |w| {
        let org = w.global::<OrgBridge>();
        let summary = org.get_bundle_summary();
        check(summary.contains("unpublished-timetables.invalid") && summary.contains("share-document"),
            "policy summary preserves values");
        label(w, "bundle-card", &summary);
    }));
    stages.push(reveal("group-create"));
    stages.push(feeds::capture(out, "policies-05-group", ready, |w| {
        action(w, "group", "group-create");
        let org = w.global::<OrgBridge>();
        org.set_new_group_name("Regional timetable planning".into());
        org.set_new_group_slug("regional-timetable-planning".into());
        org.set_new_group_classification("confidential_local".into());
        org.set_member_group_slug("regional-timetable-planning".into());
        org.set_member_user_id("station-accessibility-coordinator".into());
        org.set_member_is_admin(false);
    }));
    stages.push(feeds::capture(out, "policies-06-draft", ready, |w| {
        action(w, "draft", "group-create");
        visible_field(w, "group-slug");
        visible_field(w, "group-name");
        let org = w.global::<OrgBridge>();
        check(org.get_new_group_classification() == "confidential_local", "group draft classification");
    }));
    stages.push(reveal("group-add"));
    stages.push(feeds::capture(out, "policies-06-standard", ready, |w| {
        check(!w.global::<OrgBridge>().get_member_is_admin(), "ordinary membership draft");
        // i18n: Membership editor when the draft has no administrative rights.
        label(w, "policy-admin", &tr!("Group administrator · No"));
        // Only toggle the local draft. Do not submit the membership.
        crate::org_view::check::click(w, "policy-admin");
    }));
    stages.push(feeds::capture(out, "policies-07-member", ready, |w| {
        // i18n: Membership editor when the draft has administrative rights.
        label(w, "policy-admin", &tr!("Group administrator · Yes"));
        action(w, "member", "group-add");
        visible_field(w, "member-slug");
        visible_field(w, "member-user");
        let org = w.global::<OrgBridge>();
        check(org.get_member_is_admin(), "group administrator draft");
        org.set_directory_users(slint::ModelRc::new(slint::VecModel::from(vec![gallery_directory_item(clarp_core::org_client::OrgUserProfile {
            id: "station-accessibility-coordinator".into(),
            display_name: "Alexandra Louise Morgan-Sørensen".into(),
            email: "alexandra.louise.morgan@example.org".into(),
            role: "org_admin".into(),
            active: true,
            ..Default::default()
        })])));
    }));
    stages.push(reveal("policy-directory:0"));
    stages.push(feeds::capture(out, "policies-08-directory", ready, |w| {
        action(w, "directory", "policy-directory:0");
        label(w, "policy-directory:0", "alexandra.louise.morgan@example.org");
        // i18n: Organization, directory role for an administrator.
        label(w, "policy-directory:0", &tr!("Organization admin"));
        check(w.global::<OrgBridge>().get_directory_users().row_count() == 1, "one directory member");
    }));
    stages.push(reveal("policy-speech"));
    stages.push(feeds::capture(out, "policies-08-speech", ready, |w| {
        // i18n: Policy editor when the stored requirement has not been read.
        label(w, "policy-speech", &tr!("Choose local speech policy"));
    }));
    stages.push(reveal("policy-save"));
    stages.push(feeds::capture(out, "policies-09-rule", ready, |w| {
        action(w, "rule", "policy-save");
        let org = w.global::<OrgBridge>();
        org.set_policy_target("group".into());
        org.set_policy_group_slug("regional-timetable-planning".into());
        org.set_policy_rule_id("review-announcements".into());
        org.set_policy_rule_text("Review service changes before publication.".into());
        org.set_policy_rule_enforcement("approval_required".into());
    }));
    stages.push(reveal("policy-speech"));
    stages.push(feeds::capture(out, "policies-09-target", ready, |w| {
        visible_field(w, "policy-target-group");
        // i18n: Group policy, speech recognition can run elsewhere.
        label(w, "policy-speech", &tr!("Local speech recognition optional"));
    }));
    stages.push(reveal("policy-save"));
    stages.push(feeds::capture(out, "policies-10-approval", ready, |w| {
        action(w, "approval", "policy-save");
        visible_field(w, "policy-rule-id");
        visible_field(w, "policy-rule-text");
        check(w.global::<OrgBridge>().get_policy_rule_enforcement() == "approval_required", "rule draft");
    }));
    stages.push(reveal("skill-publish"));
    stages.push(feeds::capture(out, "policies-11-publish", ready, |w| {
        action(w, "publish", "skill-publish");
        // i18n: Instructions field label in the publishing form.
        label(w, "policy-publish-card", &tr!("Skill instructions"));
        let org = w.global::<OrgBridge>();
        org.set_skills(slint::ModelRc::new(slint::VecModel::from(vec![gallery_shared_skill(clarp_presenter::org::OrgSkillVm {
            name: "Passenger information and platform announcements".into(),
            version: "v2.1".into(),
            scope: "group:regional-timetable-planning".into(),
            ..Default::default()
        })])));
    }));
    stages.push(reveal("policy-shared:0"));
    stages.push(feeds::capture(out, "policies-12-shared", ready, |w| {
        action(w, "shared", "policy-shared:0");
        label(w, "policy-shared:0", "Passenger information and platform announcements v2.1");
        // i18n: Shared skill audience, exact group slug.
        label(w, "policy-shared:0", &tr!("Group · {}", "regional-timetable-planning"));
        let skill = w.global::<OrgBridge>().get_skills().row_data(0).unwrap();
        check(skill.scope == "group:regional-timetable-planning" && skill.version == "v2.1",
            "original scope and version retained");
        check(w.global::<OrgBridge>().get_skills().row_count() == 1, "one shared skill");
    }));
}
