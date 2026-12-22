//! Local profile drafts only. Never load or save a policy on a live Host.
use super::*;
use crate::{AppWindow, OrgBridge, OrgGovBridge};
use clarp_core::tr;

fn scroll(distance: f32) {
    let (width, height, _) = headless::size_from_env();
    headless::wheel(width as f32 * 0.6, height as f32 * 0.75, distance);
}

fn ready(w: &AppWindow) -> bool {
    w.get_surface() == "organization" && w.global::<OrgBridge>().get_active_tab() == "routing"
        && w.global::<OrgGovBridge>().get_is_governance_admin()
}

fn action(w: &AppWindow, scene: &str, label: &str) {
    let bounds = labelled(label);
    println!("routing action {scene} {label:?} {bounds:?} in window {}", in_window(w, bounds));
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push(("open isolated routing draft", Box::new(|_, w, _| {
        feeds::organization(w);
        w.global::<crate::OrgConsole>().set_role_label(tr!("Owner").into());
        crate::org_view::check::gallery_routing(w);
        true
    })));
    stages.push(feeds::capture(out, "routing-01-empty", ready, |w| {
        action(w, "org", &tr!("Save Routing Policy"));
        let b = w.global::<OrgGovBridge>();
        check(b.get_routing_profiles().row_count() == 0, "fresh routing list");
        b.set_routing_scope("group".into());
    }));
    stages.push(feeds::capture(out, "routing-02-group", ready, |w| {
        action(w, "group", &tr!("Save Routing Policy"));
        let b = w.global::<OrgGovBridge>();
        b.set_routing_group_slug("travel-planning".into());
        b.set_routing_gateway_url("https://gateway.invalid/transit/v1".into());
        b.set_routing_managed_mode(true);
        b.set_routing_allow_raw_models(true);
        b.invoke_reset_default_profiles();
    }));
    stages.push(feeds::capture(out, "routing-03-populated", ready, |w| {
        action(w, "populated", &tr!("Load"));
        check(w.global::<OrgGovBridge>().get_routing_profiles().row_count() == 4, "four standard profiles");
        scroll(-290.);
    }));
    stages.push(feeds::capture(out, "routing-04-profiles", ready, |w| {
        w.global::<OrgGovBridge>().invoke_edit_routing_profile("pod-private".into());
        scroll(-2400.);
    }));
    stages.push(feeds::capture(out, "routing-05-private", ready, |w| {
        action(w, "private", &tr!("Apply Profile"));
        let b = w.global::<OrgGovBridge>();
        check(b.get_prof_id() == "pod-private" && b.get_prof_local_only(), "local profile in editor");
        b.set_prof_id("itinerary-review".into());
        b.set_prof_label("International station accessibility and interchange planning".into());
        b.set_prof_description("Compare timetables and station connections.".into());
        b.set_prof_upstream("transit/rail-timetable-and-passenger-accessibility-reference-model".into());
        b.set_prof_default(true);
    }));
    stages.push(feeds::capture(out, "routing-06-custom", ready, |w| {
        action(w, "custom", &tr!("Apply Profile"));
        w.global::<OrgGovBridge>().invoke_upsert_routing_profile();
    }));
    stages.push(("reveal the added profile", Box::new(|_, w, elapsed| {
        if elapsed < Duration::from_millis(300)
            || w.global::<OrgGovBridge>().get_routing_profiles().row_count() != 5 {
            return false;
        }
        scroll(-2400.);
        true
    })));
    stages.push(feeds::capture(out, "routing-07-applied", ready, |w| {
        let b = w.global::<OrgGovBridge>();
        let list = b.get_routing_profiles();
        check(list.iter().filter(|p| p.is_default).count() == 1 && list.iter().any(|p|
            p.id == "itinerary-review" && p.local_only && p.is_default), "one default after local update");
        b.invoke_edit_routing_profile("itinerary-review".into());
    }));
    stages.push(feeds::capture(out, "routing-08-reopened", ready, |w| {
        let b = w.global::<OrgGovBridge>();
        check(b.get_prof_label().starts_with("International") && b.get_prof_upstream().starts_with("transit/"),
            "custom values retained in editor");
        b.set_prof_label("".into());
        b.invoke_upsert_routing_profile();
    }));
    stages.push(feeds::capture(out, "routing-09-fallback", ready, |w| {
        let b = w.global::<OrgGovBridge>();
        check(b.get_routing_profiles().row_count() == 5, "update retained list length");
        b.invoke_reset_default_profiles();
        scroll(2400.);
    }));
    stages.push(feeds::capture(out, "routing-10-restored", ready, |w| {
        check(w.global::<OrgGovBridge>().get_routing_profiles().row_count() == 4, "standard draft restored");
    }));
}
