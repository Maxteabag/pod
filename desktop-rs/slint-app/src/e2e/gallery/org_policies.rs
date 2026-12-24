//! Isolated rules, groups and unsaved drafts. No access or policy changes.
use super::org_parts::{action, field, label, press, reveal, shows};
use super::*;
use crate::{AppWindow, OrgBridge};
use clarp_core::{
    org_client::{OrgPolicyRule, OrgSignedBundle, OrgUserProfile, PolicyGap, StoredPolicy},
    tr,
};

const PERSON: &str = "Alexandra Louise Morgan-Sørensen";

fn ready(w: &AppWindow) -> bool {
    shows(w, "policies")
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push((
        "open isolated policies",
        Box::new(|_, w, _| {
            feeds::organization(w);
            // i18n: Organization header, role of the sample member.
            w.global::<crate::OrgConsole>()
                .set_role_label(tr!("Owner").into());
            org_parts::sample_groups(w);
            w.global::<OrgBridge>().set_active_tab("policies".into());
            true
        }),
    ));
    stages.push(feeds::capture(out, "policies-01-unloaded", ready, |w| {
        action(w, "policy-edit", &tr!("Edit rules…"));
        check(
            in_window(w, labelled(&tr!("Rules not loaded.")))
                || w.global::<OrgBridge>().get_bundle_revision().is_empty(),
            "no rules loaded",
        );
        crate::org_view::check::gallery_bundle(
            w,
            &OrgSignedBundle {
                effective_classification: "internal".into(),
                ..Default::default()
            },
        );
    }));
    stages.push(feeds::capture(out, "policies-02-plain", ready, |w| {
        label(w, "bundle-card", &tr!("org.policy" => "Internal"));
        check(
            errorbar::label_bounds(
                &crate::org_view::check::item(w, "bundle-card").unwrap(),
                &tr!("Blocked tools"),
            )
            .is_none(),
            "nothing is said about rules that are not set",
        );
        crate::org_view::check::gallery_bundle(
            w,
            &OrgSignedBundle {
                revision: 415,
                effective_classification: "confidential_local".into(),
                require_local_stt: true,
                denied_tools: vec!["publish-announcement".into(), "share-document".into()],
                denied_domains: vec![
                    "unpublished-timetables.invalid".into(),
                    "preview.invalid".into(),
                ],
                org_rules: vec![OrgPolicyRule {
                    id: "review-announcements".into(),
                    text: "Review service changes before publication.".into(),
                    enforcement: "approval_required".into(),
                    group_slug: None,
                }],
                ..Default::default()
            },
        );
    }));
    stages.push(feeds::capture(out, "policies-03-rules", ready, |w| {
        for text in [
            tr!("Confidential, stays on this computer"),
            tr!("Recognized on this computer"),
            "publish-announcement, share-document".into(),
            "unpublished-timetables.invalid, preview.invalid".into(),
            tr!(
                "{} (requires approval)",
                "Review service changes before publication."
            ),
        ] {
            label(w, "bundle-card", &text);
        }
    }));
    stages.push(reveal("group-member:travel-planning"));
    stages.push(feeds::capture(out, "policies-04-groups", ready, |w| {
        action(w, "group-member:travel-planning", &tr!("Add member…"));
        label(w, "org-group:travel-planning", "Travel planning");
        crate::org_view::check::gallery_people(
            w,
            vec![OrgUserProfile {
                id: "station-accessibility-coordinator".into(),
                display_name: PERSON.into(),
                email: "alexandra.louise.morgan@example.org".into(),
                role: "org_admin".into(),
                active: true,
                ..Default::default()
            }],
        );
    }));
    stages.push(press("group-member:travel-planning"));
    stages.push(feeds::capture(out, "policies-05-member", ready, |w| {
        check(
            w.global::<OrgBridge>().get_member_group_slug() == "travel-planning",
            "the form opens in its row",
        );
        w.global::<OrgBridge>().set_member_query("alexandra".into());
    }));
    stages.push(reveal("group-person-match:0"));
    stages.push(feeds::capture(out, "policies-06-matches", ready, |w| {
        label(w, "group-person-match:0", PERSON);
        crate::org_view::check::click(w, "group-person-match:0");
    }));
    stages.push(reveal("group-add"));
    stages.push(feeds::capture(out, "policies-07-person", ready, |w| {
        action(w, "group-add", &tr!("Add member"));
        let org = w.global::<OrgBridge>();
        check(
            org.get_member_user_id() == "station-accessibility-coordinator"
                && !org.get_member_is_admin(),
            "an ordinary membership for the chosen member",
        );
        org.set_member_group_slug("".into());
        org.set_new_group_name("Regional timetable planning".into());
        org.set_new_group_slug("regional-timetable-planning".into());
        org.set_new_group_classification("confidential_local".into());
        org.set_group_form(true);
    }));
    stages.push(feeds::capture(out, "policies-08-group", ready, |w| {
        field(w, "group-name", "Regional timetable planning");
        field(w, "group-slug", "regional-timetable-planning");
        action(w, "group-create", &tr!("Create group"));
        let org = w.global::<OrgBridge>();
        org.set_group_form(false);
        // The sample address is not a saved one: reading rules from it would
        // count as a change of server and sign the sample member out.
        org.set_server_url("".into());
    }));
    stages.push(reveal("policy-edit"));
    stages.push(press("policy-edit"));
    stages.push(feeds::capture(out, "policies-09-form", ready, |w| {
        label(w, "policy-scope", &tr!("Everyone"));
        let org = w.global::<OrgBridge>();
        check(
            org.get_policy_form() && !org.get_policy_loaded(),
            "nothing can be saved before the stored rules are read",
        );
        org.invoke_dismiss_banner();
        crate::org_view::check::compliance::gallery_policy(
            w,
            None,
            StoredPolicy {
                rules: vec![OrgPolicyRule {
                    id: "review-timetables".into(),
                    text: "Check a timetable twice before it is published.".into(),
                    enforcement: "instruction".into(),
                    group_slug: None,
                }],
                denied_tools: vec!["publish-announcement".into()],
                data_classification: Some("internal".into()),
                gap: PolicyGap::OwnGroups,
                ..Default::default()
            },
        );
    }));
    stages.push(feeds::capture(out, "policies-09-stored", ready, |w| {
        label(
            w,
            "policy-rule:review-timetables",
            "Check a timetable twice before it is published.",
        );
        label(
            w,
            "policy-replaces",
            &tr!("Saving replaces all rules set earlier for this choice."),
        );
        let org = w.global::<OrgBridge>();
        check(
            !org.get_policy_stt_known(),
            "an unknown speech rule is not guessed",
        );
        org.set_policy_rule_text("Review service changes before publication.".into());
        org.set_policy_rule_id("review-announcements".into());
        org.set_policy_rule_enforcement("approval_required".into());
        check(
            org.get_policy_denied_tools() == "publish-announcement",
            "the form starts from the stored rules",
        );
        org.invoke_choose_policy_scope("group:travel-planning".into());
        check(!org.get_policy_loaded(), "another choice has its own rules");
        org.invoke_dismiss_banner();
        crate::org_view::check::compliance::gallery_policy(
            w,
            Some("travel-planning"),
            StoredPolicy::default(),
        );
        check(
            org.get_policy_rules().row_count() == 0 && org.get_policy_denied_tools().is_empty(),
            "one choice's rules do not follow to the next",
        );
    }));
    stages.push(reveal("policy-speech-any"));
    stages.push(feeds::capture(out, "policies-10-speech", ready, |w| {
        labels::chip(
            w,
            "policy-speech-local",
            &tr!("Recognized on this computer"),
        );
        labels::chip(w, "policy-speech-any", &tr!("Any service"));
        let org = w.global::<OrgBridge>();
        check(
            org.get_policy_target() == "group" && org.get_policy_group_slug() == "travel-planning",
            "the group is chosen by name",
        );
        check(
            native_ui_checks::click("policy-speech-local")
                && org.get_group_policy_require_local_stt()
                && !org.get_policy_stt_known(),
            "a group's speech rule leaves the organization's alone",
        );
    }));
    stages.push(reveal("policy-save"));
    stages.push(feeds::capture(out, "policies-11-rule", ready, |w| {
        action(w, "policy-save", &tr!("Save rules"));
        field(
            w,
            "policy-rule-text",
            "Review service changes before publication.",
        );
        field(w, "policy-rule-id", "review-announcements");
    }));
    stages.push(press("policy-cancel"));
    stages.push(feeds::capture(out, "policies-12-closed", ready, |w| {
        check(
            !w.global::<OrgBridge>().get_policy_form(),
            "Cancel closes the form",
        );
        action(w, "policy-edit", &tr!("Edit rules…"));
    }));
}
