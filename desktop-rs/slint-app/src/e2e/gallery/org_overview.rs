//! Local Overview and Connection states. No sign-in, connection or
//! membership requests.
use super::org_parts::{action, field, label, press, reveal};
use super::*;
use crate::org_view::check::item;
use crate::{AppWindow, OrgBridge, OrgConsole, OrgGovBridge};
use clarp_core::tr;

const TEAM: &str = "Regional Rail — Accessibility and Passenger Information Operations";
const ADDRESS: &str = "https://regional-rail.passenger-information.example.invalid";
const DOMAIN: &str = "accessibility-and-passenger-information.example.invalid";

fn ready(w: &AppWindow) -> bool {
    w.get_surface() == "organization"
        && matches!(
            w.global::<OrgBridge>().get_active_tab().as_str(),
            "connect" | "setup"
        )
}

// Compare section-relative rectangles so the scroll position cannot mask a
// change in layout when the button switches to its translated busy label.
fn work_controls(w: &AppWindow) -> Option<[Rect; 3]> {
    let section = row_overlap_checks::rect(&item(w, "overview-work")?);
    let local = |id| {
        let (x, y, width, height) = row_overlap_checks::rect(&item(w, id)?);
        Some((x - section.0, y - section.1, width, height))
    };
    Some([
        local("overview-domain")?,
        local("overview-sign-in")?,
        local("overview-computer")?,
    ])
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push((
        "open local Organization overview",
        Box::new(|_, w, _| {
            feeds::organization(w);
            crate::org_view::check::gallery_members(w, Vec::new(), Vec::new());
            let org = w.global::<OrgBridge>();
            let gov = w.global::<OrgGovBridge>();
            // Walking through these examples must never send a request.
            org.on_check_health(|| check(false, "unexpected server check"));
            org.on_refresh_token(|| check(false, "unexpected renewal"));
            org.on_revoke_device(|| check(false, "unexpected revocation"));
            org.on_submit_join(|| check(false, "unexpected team request"));
            gov.on_discover_and_add_managed_host(|_| check(false, "unexpected discovery"));
            gov.on_provision_managed_host(|| check(false, "unexpected provisioning"));
            gov.on_start_oidc_login(|| check(false, "unexpected sign-in"));
            gov.set_discovered_org_name("".into());
            gov.set_discovered_oidc_enabled(false);
            gov.set_managed_host_busy(false);
            gov.set_managed_domain("".into());
            org.set_join_input("".into());
            org.set_active_tab("connect".into());
            org.set_org_name("Regional Rail".into());
            org.set_device_id("".into());
            org.set_server_healthy(false);
            org.set_user_groups_label("Travel planning, Design".into());
            org.set_user_admin_groups_label("Design".into());
            true
        }),
    ));
    stages.push(feeds::capture(out, "overview-01-profile", ready, |w| {
        for text in [
            "Alex Morgan",
            "alex@example.org",
            "Travel planning, Design",
            "Design",
        ] {
            label(w, "profile-card", text);
        }
        check(
            item(w, "overview-server").is_none() && item(w, "org-invite-join").is_none(),
            "a connected member sees no connection forms",
        );
    }));
    stages.push(press("org-use-invite"));
    stages.push(reveal("org-invite-join"));
    stages.push(feeds::capture(out, "overview-02-invite", ready, |w| {
        action(w, "org-invite-join", &tr!("Join Organization"));
        let org = w.global::<OrgBridge>();
        org.set_active_tab("setup".into());
        org.set_device_id("station".into());
        org.set_server_url(ADDRESS.into());
        w.global::<OrgConsole>().set_verified_url(ADDRESS.into());
    }));
    stages.push(reveal("overview-server"));
    stages.push(feeds::capture(out, "overview-03-server", ready, |w| {
        field(w, "org-team-address", ADDRESS);
        action(w, "overview-check", &tr!("Check connection"));
        action(w, "overview-renew", &tr!("Renew access"));
        action(w, "overview-revoke", &tr!("Remove access…"));
        let org = w.global::<OrgBridge>();
        org.set_server_healthy(true);
        org.set_org_name(TEAM.into());
    }));
    stages.push(feeds::capture(out, "overview-04-health", ready, |w| {
        label(w, "overview-server", TEAM);
        w.global::<OrgGovBridge>().set_managed_domain(DOMAIN.into());
    }));
    stages.push(reveal("overview-work"));
    let idle = Rc::new(Cell::new(None));
    let before = Rc::clone(&idle);
    stages.push(feeds::capture(out, "overview-05-work", ready, |w| {
        field(w, "overview-domain", DOMAIN);
        action(w, "overview-sign-in", &tr!("Sign in"));
        action(w, "overview-computer", &tr!("Connect my computer"));
    }));
    stages.push((
        "start a sample sign-in",
        Box::new(move |_, w, _| {
            before.set(work_controls(w));
            w.global::<OrgGovBridge>().set_managed_host_busy(true);
            true
        }),
    ));
    stages.push(feeds::capture(out, "overview-06-working", ready, |w| {
        action(w, "overview-sign-in", &tr!("Cancel"));
    }));
    stages.push((
        "compare the busy sign-in",
        Box::new(move |_, w, _| {
            let unchanged = idle
                .get()
                .zip(work_controls(w))
                .is_some_and(|(before, after)| {
                    before
                        .iter()
                        .zip(&after)
                        .all(|(a, b)| within(a, b) && within(b, a))
                });
            check(
                unchanged,
                "work address and actions stay in place while connecting",
            );
            let gov = w.global::<OrgGovBridge>();
            gov.set_managed_host_busy(false);
            gov.set_discovered_org_name(TEAM.into());
            gov.set_discovered_oidc_enabled(true);
            gov.set_discovered_profiles_summary(
                "Station information, Regional timetables, Accessibility".into(),
            );
            true
        }),
    ));
    stages.push(reveal("overview-result"));
    stages.push(feeds::capture(out, "overview-07-result", ready, |w| {
        label(w, "overview-result", TEAM);
        check(
            item(w, "overview-sso").is_none(),
            "a signed-in member is not asked to sign in",
        );
    }));
    stages.push(reveal("org-setup-sso"));
    stages.push(press("org-setup-sso"));
    stages.push(reveal("org-sso-enabled"));
    stages.push(feeds::capture(out, "overview-08-sso", ready, |w| {
        check(
            item(w, "org-setup-owner").is_none(),
            "the owner step is over once signed in",
        );
        check(
            item(w, "org-sso-enabled").is_some(),
            "one step opens in place",
        );
    }));
    stages.push((
        "sign the sample member out",
        Box::new(|_, w, _| {
            let org = w.global::<OrgBridge>();
            org.set_active_tab("connect".into());
            org.set_signed_in(false);
            org.set_user_role("".into());
            org.set_user_display_name("".into());
            org.set_user_email("".into());
            w.global::<OrgConsole>().set_verified_url("".into());
            w.global::<OrgConsole>().set_role_label("".into());
            org.set_server_healthy(false);
            org.set_device_id("".into());
            org.set_org_name("".into());
            org.set_join_form(false);
            org.set_join_input("".into());
            org.set_join_address(ADDRESS.into());
            true
        }),
    ));
    stages.push(feeds::capture(out, "overview-09-signed-out", ready, |w| {
        check(
            item(w, "profile-card").is_none(),
            "no profile without a session",
        );
        check(
            item(w, "org-rooms").is_none() && item(w, "overview-server").is_none(),
            "nothing but the ways in before joining",
        );
    }));
    stages.push(reveal("org-invite-join"));
    stages.push(feeds::capture(out, "overview-10-join", ready, |w| {
        action(w, "org-invite-join", &tr!("Join Organization"));
        check(
            item(w, "org-invite-address").is_none(),
            "no address before there is a code",
        );
        w.global::<OrgBridge>().set_join_input("ABCD-1234".into());
    }));
    stages.push(reveal("org-invite-address"));
    stages.push(feeds::capture(out, "overview-10-code", ready, |w| {
        field(w, "org-invite-address", ADDRESS);
        w.global::<OrgBridge>().set_join_input("".into());
    }));
    stages.push(reveal("overview-sso"));
    stages.push(feeds::capture(out, "overview-11-work", ready, |w| {
        field(w, "overview-domain", DOMAIN);
        action(w, "overview-sso", &tr!("Sign in with SSO"));
    }));
}
