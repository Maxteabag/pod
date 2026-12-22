//! Render display-only registry examples and unsaved local drafts.
//! No discovery, registration, refresh or removal requests.
use super::*;
use crate::{AppWindow, OrgBridge, OrgGovBridge};
use clarp_core::{host_mode::HostMode, org_client::OrgManagedHost, tr};

fn scroll(distance: f32) {
    let (width, height, _) = headless::size_from_env();
    headless::wheel(width as f32 * 0.6, height as f32 * 0.75, distance);
}

fn ready(w: &AppWindow) -> bool {
    w.get_surface() == "organization"
        && w.global::<OrgBridge>().get_active_tab() == "managed-hosts"
        && w.global::<OrgGovBridge>().get_is_org_admin()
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
            group_slug: Some("regional-timetable-planning-and-international-connections".into()),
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

fn action(w: &AppWindow, scene: &str, id: &str, label: &str) {
    // The form title and submit button share a label. Measure the button by ID.
    let bounds = crate::org_view::check::item(w, id).as_ref().map(row_overlap_checks::rect);
    println!("host action {scene} {label:?} {bounds:?} in window {}", in_window(w, bounds));
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push(("open isolated registry", Box::new(|_, w, _| {
        feeds::organization(w);
        w.global::<crate::OrgConsole>().set_role_label(tr!("Owner").into());
        crate::org_view::check::gallery_hosts(w, &[]);
        true
    })));
    stages.push(feeds::capture(out, "hosts-01-empty", ready, |w| {
        action(w, "empty", "managed-refresh", &tr!("Refresh"));
        check(w.global::<OrgGovBridge>().get_managed_hosts().row_count() == 0, "empty sample registry");
        crate::org_view::check::gallery_hosts(w, &examples());
    }));
    stages.push(feeds::capture(out, "hosts-02-registry", ready, |w| {
        check(w.global::<OrgGovBridge>().get_managed_hosts().row_count() == 4, "four sample hosts");
        crate::org_view::check::gallery_hosts(w, &examples()[..1]);
    }));
    for (index, scene) in ["hosts-03-default", "hosts-04-user", "hosts-05-group", "hosts-06-local"].into_iter().enumerate() {
        let out = out.to_owned();
        stages.push((scene, Box::new(move |_, w, elapsed| {
            if !ready(w) || elapsed < Duration::from_millis(400) {
                return false;
            }
            shot(&out, scene);
            let hosts = examples();
            let rows = w.global::<OrgGovBridge>().get_managed_hosts();
            check(rows.row_count() == 1 && rows.row_data(0).is_some_and(|r| r.id == hosts[index].id.as_str()),
                &format!("only {} in registry", hosts[index].id));
            action(w, scene, &format!("managed-remove:{}", hosts[index].id), &tr!("Remove"));
            if index + 1 < hosts.len() {
                crate::org_view::check::gallery_hosts(w, &hosts[index + 1..index + 2]);
            } else {
                scroll(-2400.);
            }
            true
        })));
    }
    stages.push(feeds::capture(out, "hosts-07-form", ready, |w| {
        action(w, "form", "managed-register", &tr!("Register Managed Host"));
        let g = w.global::<OrgGovBridge>();
        let host = &examples()[1];
        g.set_mh_name(host.host_name.as_str().into());
        g.set_mh_url("https://staff.invalid/passenger-information".into());
        g.set_mh_user_id("station-accessibility-coordinator".into());
    }));
    stages.push(feeds::capture(out, "hosts-08-member", ready, |w| {
        action(w, "member", "managed-register", &tr!("Register Managed Host"));
        let g = w.global::<OrgGovBridge>();
        check(!g.get_mh_user_id().is_empty() && g.get_mh_group_slug().is_empty(), "individual draft");
        g.set_mh_user_id("".into());
        g.set_mh_group_slug("regional-timetable-planning".into());
    }));
    stages.push(feeds::capture(out, "hosts-09-team", ready, |w| {
        action(w, "team", "managed-register", &tr!("Register Managed Host"));
        let g = w.global::<OrgGovBridge>();
        check(g.get_mh_user_id().is_empty() && !g.get_mh_group_slug().is_empty(), "group draft");
        g.set_mh_group_slug("".into());
    }));
    stages.push(feeds::capture(out, "hosts-10-organization", ready, |w| {
        action(w, "organization", "managed-register", &tr!("Register Managed Host"));
        let g = w.global::<OrgGovBridge>();
        check(g.get_mh_user_id().is_empty() && g.get_mh_group_slug().is_empty()
            && !g.get_mh_name().is_empty(), "organization draft");
    }));
}
