//! Isolated policy summaries and unsaved drafts. No access or policy changes.
use super::*;
use crate::{AppWindow, OrgBridge, OrgDirectoryUserItem, OrgSkillItem};
use clarp_core::{org_client::OrgSignedBundle, tr};

fn ready(w: &AppWindow) -> bool {
    w.get_surface() == "organization" && w.global::<OrgBridge>().get_active_tab() == "policies"
}

fn action(w: &AppWindow, scene: &str, id: &str) {
    let item = crate::org_view::check::item(w, id);
    let bounds = item.as_ref().map(row_overlap_checks::rect);
    let viewport = item.and_then(|it| {
        chrome_layout_checks::ancestors(it)
            .find(|outer| outer.downcast::<i_slint_core::items::Flickable>().is_some())
            .map(|outer| row_overlap_checks::rect(&outer))
    });
    println!("policy control {scene} {id} {bounds:?} in window {}", in_window(w, bounds));
    let visible = bounds.zip(viewport).is_some_and(|(r, v)| within(&r, &v));
    println!("policy viewport {scene} {id} {viewport:?} visible {visible}");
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
            .find(|outer| outer.downcast::<i_slint_core::items::Flickable>().is_some())
            .map(|outer| row_overlap_checks::rect(&outer));
        if let Some((left, top, _, height)) = viewport {
            let distance = top + height - 16. - y - h;
            println!("policy scroll {id} {x} {y} by {distance}");
            if distance < 0. || y < top {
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
        let org = w.global::<OrgBridge>();
        check(org.get_signed_in() && !org.get_user_email().is_empty(), "signed in without display name");
        org.set_user_display_name("Alexandra Louise Morgan-Sørensen".into());
        org.set_user_email("".into());
        org.set_user_groups_label("regional-timetable-planning, station-accessibility".into());
        org.set_user_admin_groups_label("station-accessibility".into());
    }));
    stages.push(feeds::capture(out, "policies-03-name", ready, |w| {
        headers(w, "name");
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
        check(w.global::<OrgBridge>().get_bundle_revision() == "415", "loaded bundle");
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
        org.set_member_is_admin(true);
    }));
    stages.push(feeds::capture(out, "policies-06-draft", ready, |w| {
        action(w, "draft", "group-create");
        let org = w.global::<OrgBridge>();
        check(org.get_new_group_classification() == "confidential_local", "group draft classification");
    }));
    stages.push(reveal("group-add"));
    stages.push(feeds::capture(out, "policies-07-member", ready, |w| {
        action(w, "member", "group-add");
        let org = w.global::<OrgBridge>();
        check(org.get_member_is_admin(), "group administrator draft");
        org.set_directory_users(slint::ModelRc::new(slint::VecModel::from(vec![OrgDirectoryUserItem {
            id: "station-accessibility-coordinator".into(),
            display_name: "Alexandra Louise Morgan-Sørensen".into(),
            email: "alexandra.louise.morgan@example.org".into(),
            role: "org_admin".into(),
            active: true,
        }])));
    }));
    stages.push(reveal("policy-directory:0"));
    stages.push(feeds::capture(out, "policies-08-directory", ready, |w| {
        action(w, "directory", "policy-directory:0");
        check(w.global::<OrgBridge>().get_directory_users().row_count() == 1, "one directory member");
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
    stages.push(feeds::capture(out, "policies-10-approval", ready, |w| {
        action(w, "approval", "policy-save");
        check(w.global::<OrgBridge>().get_policy_rule_enforcement() == "approval_required", "rule draft");
    }));
    stages.push(reveal("skill-publish"));
    stages.push(feeds::capture(out, "policies-11-publish", ready, |w| {
        action(w, "publish", "skill-publish");
        let org = w.global::<OrgBridge>();
        org.set_skills(slint::ModelRc::new(slint::VecModel::from(vec![OrgSkillItem {
            name: "Passenger information and platform announcements".into(),
            version: "v2.1".into(),
            scope: "group:regional-timetable-planning".into(),
            ..Default::default()
        }])));
    }));
    stages.push(reveal("policy-shared:0"));
    stages.push(feeds::capture(out, "policies-12-shared", ready, |w| {
        action(w, "shared", "policy-shared:0");
        check(w.global::<OrgBridge>().get_skills().row_count() == 1, "one shared skill");
    }));
}
