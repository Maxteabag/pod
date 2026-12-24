//! Render display-only managed Hosts and unsaved drafts.
//! No discovery, registration, refresh or removal requests.
use super::org_parts::{action, field, label, press, reveal, shows};
use super::*;
use crate::{AppWindow, OrgGovBridge};
use clarp_core::{host_mode::HostMode, org_client::OrgManagedHost, tr};

fn ready(w: &AppWindow) -> bool {
    shows(w, "managed-hosts") && w.global::<OrgGovBridge>().get_is_org_admin()
}

fn examples() -> [OrgManagedHost; 4] {
    [
        OrgManagedHost {
            id: "central".into(),
            host_name: "Central station".into(),
            host_url: "https://central.invalid".into(),
            host_mode: HostMode::Managed,
            created_at_ms: 1_797_700_000_000,
            ..Default::default()
        },
        OrgManagedHost {
            id: "staff".into(),
            host_name: "Regional passenger information and accessibility desk".into(),
            host_url: "https://staff.invalid/regions/international-travel/passenger-information-and-accessibility".into(),
            user_id: Some("station-accessibility-coordinator".into()),
            host_mode: HostMode::Managed,
            updated_at_ms: 1_797_800_000_000,
            ..Default::default()
        },
        OrgManagedHost {
            id: "group".into(),
            host_name: "Schedule changes".into(),
            host_url: "https://planning.invalid/revised-timetables".into(),
            group_slug: Some("regional-timetable-planning".into()),
            host_mode: HostMode::Managed,
            ..Default::default()
        },
        OrgManagedHost {
            id: "local".into(),
            host_name: "Local transport".into(),
            host_url: "https://local.invalid".into(),
            user_id: Some("alex".into()),
            host_mode: HostMode::SelfHosted,
            ..Default::default()
        },
    ]
}

fn show(w: &AppWindow, hosts: &[OrgManagedHost]) {
    crate::org_view::check::gallery_hosts(w, hosts);
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push((
        "open sample Hosts",
        Box::new(|_, w, _| {
            feeds::organization(w);
            w.global::<crate::OrgConsole>()
                .set_role_label(tr!("Owner").into());
            org_parts::sample_groups(w);
            crate::org_view::check::gallery_people(
                w,
                vec![clarp_core::org_client::OrgUserProfile {
                    id: "station-accessibility-coordinator".into(),
                    display_name: "Alexandra Louise Morgan-Sørensen".into(),
                    email: "alexandra.louise.morgan@example.org".into(),
                    role: "org_admin".into(),
                    active: true,
                    ..Default::default()
                }],
            );
            show(w, &[]);
            true
        }),
    ));
    stages.push(feeds::capture(out, "hosts-01-empty", ready, |w| {
        action(w, "managed-add", &tr!("Add computer…"));
        check(
            in_window(w, labelled(&tr!("No managed computers yet."))),
            "an empty list is explained",
        );
        show(w, &examples());
    }));
    stages.push(feeds::capture(out, "hosts-02-list", ready, |w| {
        check(
            w.global::<OrgGovBridge>().get_managed_hosts().row_count() == 4,
            "four sample hosts",
        );
        label(w, "managed-row:central", "Central station");
        label(
            w,
            "managed-row:central",
            &tr!("Everyone without their own computer"),
        );
        show(w, &examples()[1..2]);
    }));
    stages.push(feeds::capture(out, "hosts-03-person", ready, |w| {
        let host = &examples()[1];
        label(w, "managed-row:staff", &host.host_name);
        label(w, "managed-row:staff", &host.host_url);
        // The member's name, not the ID behind it.
        label(w, "managed-row:staff", "Alexandra Louise Morgan-Sørensen");
        let updated = w
            .global::<OrgGovBridge>()
            .get_managed_hosts()
            .row_data(0)
            .unwrap()
            .updated_label;
        label(w, "managed-row:staff", &updated);
    }));
    stages.push(open_row_menu("open the Host's menu"));
    stages.push(pick_row_action("choose Remove", 0));
    stages.push(feeds::capture(out, "hosts-04-question", ready, |w| {
        let g = w.global::<OrgGovBridge>();
        check(g.get_confirming() == "host:staff", "Remove asks in the row");
        let question = tr!(
            "Remove {0}? {1} loses access.",
            examples()[1].host_name,
            "Alexandra Louise Morgan-Sørensen"
        );
        check(
            in_window(w, labelled(&question)),
            "the question names the Host and who loses it",
        );
        g.set_confirming("".into());
        show(w, &examples()[2..]);
    }));
    stages.push(feeds::capture(out, "hosts-05-kinds", ready, |w| {
        label(w, "managed-row:group", "Regional timetable planning");
        label(w, "managed-row:local", &tr!("Self-hosted"));
        // Nobody in the directory has this ID, so it stays as it is.
        label(w, "managed-row:local", "alex");
    }));
    stages.push(press("managed-add"));
    stages.push(feeds::capture(out, "hosts-06-form", ready, |w| {
        check(
            crate::org_view::check::item(w, "managed-row:local").is_none(),
            "the form takes the list's place",
        );
        let g = w.global::<OrgGovBridge>();
        g.set_mh_name("Regional passenger information".into());
        g.set_mh_url("https://staff.invalid/passenger-information".into());
        g.set_mh_user_query("morgan".into());
    }));
    stages.push(reveal("managed-user-match:0"));
    stages.push(feeds::capture(out, "hosts-07-person", ready, |w| {
        label(
            w,
            "managed-user-match:0",
            "Alexandra Louise Morgan-Sørensen",
        );
        label(
            w,
            "managed-user-match:0",
            "alexandra.louise.morgan@example.org",
        );
        crate::org_view::check::click(w, "managed-user-match:0");
    }));
    stages.push(reveal("managed-register"));
    stages.push(feeds::capture(out, "hosts-08-chosen", ready, |w| {
        let g = w.global::<OrgGovBridge>();
        check(
            g.get_mh_user_id() == "station-accessibility-coordinator"
                && g.get_mh_user_query() == "Alexandra Louise Morgan-Sørensen",
            "the match fills in the member",
        );
        action(w, "managed-register", &tr!("Add computer"));
    }));
    stages.push(reveal("managed-name"));
    stages.push(feeds::capture(out, "hosts-09-draft", ready, |w| {
        field(w, "managed-name", "Regional passenger information");
        field(
            w,
            "managed-url",
            "https://staff.invalid/passenger-information",
        );
    }));
}
