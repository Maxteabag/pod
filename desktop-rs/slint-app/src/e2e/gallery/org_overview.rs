//! Local Organization overview states. No sign-in, connection or membership requests.
use super::*;
use crate::{AppWindow, OrgBridge, OrgConsole, OrgGovBridge};
use crate::org_view::check::item;
use i_slint_core::{
    accessibility::AccessibleStringProperty,
    items::{Clip, Flickable, TextInput, TextWrap},
    lengths::LogicalLength,
};

const TEAM: &str = "Regional Rail — Accessibility and Passenger Information Operations";
const ADDRESS: &str = "https://regional-rail.passenger-information.example.invalid";
const DOMAIN: &str = "accessibility-and-passenger-information.example.invalid";

fn ready(w: &AppWindow) -> bool {
    w.get_surface() == "organization" && w.global::<OrgBridge>().get_active_tab() == "connect"
}

fn inspect(w: &AppWindow, scene: &str, target: &str) {
    let org = w.global::<OrgBridge>();
    let gov = w.global::<OrgGovBridge>();
    for (id, present) in [
        ("org-start-rooms", org.get_signed_in()),
        ("org-invite-join", !org.get_signed_in()),
        ("overview-server", true),
        ("org-team-address", true),
        ("overview-check", true),
        ("overview-renew", org.get_signed_in()),
        ("overview-revoke", org.get_signed_in() && !org.get_device_id().is_empty()),
        ("overview-health", org.get_server_healthy()),
        ("overview-work", true),
        ("overview-domain", true),
        ("overview-sign-in", true),
        ("overview-computer", org.get_signed_in()),
        ("overview-sso", !org.get_signed_in() && gov.get_discovered_oidc_enabled()),
        ("overview-result", !gov.get_discovered_org_name().is_empty()),
        ("org-setup", true),
    ] {
        let control = item(w, id);
        check(control.is_some() == present, &format!("{scene} {id} availability"));
        let Some(node) = control else { continue };
        let area = row_overlap_checks::rect(&node);
        let viewport = chrome_layout_checks::ancestors(node.clone())
            .find(|it| it.downcast::<Flickable>().is_some())
            .map(|it| row_overlap_checks::rect(&it));
        println!("overview control {scene} {id} {area:?} viewport {viewport:?}");
        // A long result must not widen the entire scrolling form. Only
        // require vertical visibility for the section scrolled into view.
        check(
            viewport.is_some_and(|v| area.2 > 0. && area.0 >= v.0 - 1.
                && area.0 + area.2 <= v.0 + v.2 + 1.),
            &format!("{scene} {id} fits horizontally"),
        );
        let visible = |r: Option<Rect>| {
            in_window(w, r) && r.zip(viewport).is_some_and(|(r, v)| within(&r, &v))
        };
        let focused_section = match id {
            "org-team-address" | "overview-check" | "overview-renew" | "overview-revoke" => target == "overview-server",
            "overview-domain" | "overview-sign-in" | "overview-computer" | "overview-sso" => target == "overview-work",
            "org-start-rooms" | "org-invite-join" => target.is_empty(),
            "overview-health" => scene == "overview-04-health",
            "overview-result" => target == id,
            _ => false,
        };
        if let Some(field) = node.downcast::<TextInput>() {
            let input = field.as_pin_ref();
            let expected = if id == "org-team-address" {
                org.get_server_url()
            } else {
                gov.get_managed_domain()
            };
            check(input.text() == expected, &format!("{scene} {id} shows the staged value"));
            let clip = chrome_layout_checks::ancestors(node.clone())
                .find(|it| it.downcast::<Clip>().is_some_and(|c| c.as_pin_ref().clip()))
                .map(|it| row_overlap_checks::rect(&it));
            let needed = node.window_adapter().map(|adapter| {
                adapter.renderer().text_size(input, &node, None, TextWrap::NoWrap).width
            });
            println!("overview input {scene} {id} width {needed:?} clip {clip:?}");
            if focused_section {
                let size = node.window_adapter().map(|adapter| {
                    let width = LogicalLength::new(area.2);
                    let shaped = adapter.renderer().text_size(input, &node, Some(width), input.wrap());
                    (shaped.width, shaped.height)
                });
                let fits = size.zip(clip).is_some_and(|((width, height), slot)| {
                    let text = (area.0, area.1.max(slot.1), width, height);
                    width > 0. && height > 0. && within(&text, &slot) && within(&text, &area)
                });
                println!("overview rendered {scene} {id} {size:?}");
                check(visible(clip) && fits, &format!("{scene} {id} address readable"));
            }
        }
        if !matches!(id, "overview-server" | "overview-work" | "overview-result" | "overview-health"
            | "overview-domain" | "org-team-address")
        {
            let text = node.accessible_string_property(AccessibleStringProperty::Label).unwrap_or_default();
            let bounds = errorbar::label_bounds(&node, text.as_str());
            println!("overview action {scene} {id} {text:?} caption {bounds:?}");
            check(!text.is_empty(), &format!("{scene} {id} has a label"));
            if focused_section {
                check(visible(Some(area)) && bounds.is_some_and(|b| within(&b, &area)),
                    &format!("{scene} {id} action readable"));
            }
        }
        if id == "overview-result" || id == "overview-health" {
            let label = errorbar::label_bounds(&node, TEAM);
            println!("overview team {scene} {id} {label:?}");
            if focused_section {
                check(visible(label) && label.is_some_and(|b| within(&b, &area)),
                    &format!("{scene} {id} team readable"));
            }
        }
    }
}

// Compare card-relative rectangles so the scroll position cannot mask a
// change in layout when the button switches to its translated busy label.
fn work_controls(w: &AppWindow) -> Option<[Rect; 3]> {
    let card = row_overlap_checks::rect(&item(w, "overview-work")?);
    let local = |id| {
        let (x, y, width, height) = row_overlap_checks::rect(&item(w, id)?);
        Some((x - card.0, y - card.1, width, height))
    };
    Some([local("overview-domain")?, local("overview-sign-in")?, local("overview-computer")?])
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push(("open local Organization overview", Box::new(|_, w, _| {
        feeds::organization(w);
        crate::org_view::check::gallery_members(w, Vec::new(), Vec::new());
        let org = w.global::<OrgBridge>();
        let gov = w.global::<OrgGovBridge>();
        // Scrolling through these examples must never send a request.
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
        true
    })));
    let idle = Rc::new(Cell::new(None));
    for (name, target) in [
        ("overview-01-start", ""), ("overview-02-device", "overview-server"),
        ("overview-03-checking", "overview-server"), ("overview-04-health", "overview-server"),
        ("overview-05-work", "overview-work"), ("overview-06-working", "overview-work"),
        ("overview-07-results", "overview-work"), ("overview-08-details", "overview-result"),
        ("overview-09-signed-out", ""), ("overview-10-address", "overview-server"),
        ("overview-11-company", "overview-work"), ("overview-12-result", "overview-result"),
    ] {
        stages.push(("set overview example", Box::new(move |_, w, _| {
            let org = w.global::<OrgBridge>();
            let gov = w.global::<OrgGovBridge>();
            match name {
                "overview-02-device" => {
                    org.set_device_id("station".into());
                    org.set_server_url(ADDRESS.into());
                    w.global::<OrgConsole>().set_verified_url(ADDRESS.into());
                }
                "overview-03-checking" => org.set_busy(true),
                "overview-04-health" => {
                    org.set_busy(false);
                    org.set_server_healthy(true);
                    org.set_org_name(TEAM.into());
                    org.set_user_display_name("Alexandra Nystad Fernández".into());
                    org.set_user_email("alexandra.nystad.fernandez@example.org".into());
                }
                "overview-05-work" => gov.set_managed_domain(DOMAIN.into()),
                "overview-06-working" => gov.set_managed_host_busy(true),
                "overview-07-results" => {
                    gov.set_managed_host_busy(false);
                    gov.set_discovered_org_name(TEAM.into());
                    gov.set_discovered_managed_mode(true);
                    gov.set_discovered_oidc_enabled(true);
                    gov.set_discovered_profiles_summary("Station information · Regional timetables · Accessibility".into());
                }
                "overview-09-signed-out" => {
                    org.set_signed_in(false);
                    org.set_user_role("".into());
                    org.set_user_display_name("".into());
                    org.set_user_email("".into());
                    w.global::<OrgConsole>().set_verified_url("".into());
                    w.global::<OrgConsole>().set_role_label("".into());
                    org.set_server_healthy(false);
                    org.set_device_id("".into());
                    org.set_org_name("".into());
                    org.set_join_input("".into());
                }
                _ => {}
            }
            true
        })));
        stages.push(("reveal overview card", Box::new(move |_, w, elapsed| {
            if !ready(w) || elapsed < Duration::from_millis(250) {
                return false;
            }
            let id = if target.is_empty() { "overview-server" } else { target };
            let Some(node) = item(w, id) else {
                check(false, &format!("missing {id}"));
                return true;
            };
            let y = row_overlap_checks::rect(&node).1;
            let view = chrome_layout_checks::ancestors(node)
                .find(|it| it.downcast::<Flickable>().is_some())
                .map(|it| row_overlap_checks::rect(&it));
            if let Some((left, top, _, height)) = view {
                let distance = if target.is_empty() { 4000. } else { top - y };
                headless::wheel(left + 4., top + height * 0.6, distance);
            } else {
                check(false, "missing overview viewport");
            }
            true
        })));
        let idle = Rc::clone(&idle);
        let out = out.to_owned();
        stages.push((name, Box::new(move |_, w, elapsed| {
            if !ready(w) || elapsed < Duration::from_millis(350) {
                return false;
            }
            shot(&out, name);
            inspect(w, name, target);
            if name == "overview-05-work" {
                idle.set(work_controls(w));
            } else if name == "overview-06-working" {
                let unchanged = idle.get().zip(work_controls(w)).is_some_and(|(before, after)| {
                    before.iter().zip(&after).all(|(a, b)| within(a, b) && within(b, a))
                });
                check(unchanged, "work address and actions stay in place while connecting");
            }
            true
        })));
    }
}
