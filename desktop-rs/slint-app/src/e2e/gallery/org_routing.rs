//! Local profile drafts only. Never load or save a policy on a live Host.
use super::*;
use crate::{AppWindow, OrgBridge, OrgGovBridge};
use clarp_core::tr;
use i_slint_core::items::{Clip, Flickable};

fn scroll(distance: f32) {
    let (width, height, _) = headless::size_from_env();
    headless::wheel(width as f32 * 0.6, height as f32 * 0.75, distance);
}

fn ready(w: &AppWindow) -> bool {
    w.get_surface() == "organization" && w.global::<OrgBridge>().get_active_tab() == "routing"
        && w.global::<OrgGovBridge>().get_is_governance_admin()
}

fn visible_label(w: &AppWindow, id: &str, label: &str) {
    let Some(control) = crate::org_view::check::item(w, id) else {
        return check(false, &format!("missing {id}"));
    };
    let bounds = row_overlap_checks::rect(&control);
    let text = errorbar::label_bounds(&control, label);
    let viewport = chrome_layout_checks::ancestors(control)
        .find(|it| it.downcast::<Flickable>().is_some())
        .map(|it| row_overlap_checks::rect(&it));
    println!("routing bounds {id} {bounds:?} text {text:?} viewport {viewport:?}");
    check(text.is_some() && in_window(w, Some(bounds))
        && viewport.is_some_and(|r| within(&bounds, &r)),
        &format!("{id} visible with full label"));
}

fn action(w: &AppWindow, scene: &str, id: &str, label: &str) {
    let bounds = labelled(label);
    println!("routing action {scene} {label:?} {bounds:?} in window {}", in_window(w, bounds));
    visible_label(w, id, label);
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
    println!("routing field {id} {field:?} clip {clip:?} viewport {viewport:?}");
    check(in_window(w, Some(field))
        && clip.is_some_and(|r| field.0 >= r.0 - 1. && field.0 + field.2 <= r.0 + r.2 + 1.)
        && viewport.is_some_and(|r| within(&field, &r)),
        &format!("{id} value visible without panning"));
}

fn custom_card(w: &AppWindow, title: &str) {
    visible_label(w, "routing-row:itinerary-review", title);
    visible_label(w, "routing-edit:itinerary-review", &tr!("Edit"));
    visible_label(w, "routing-remove:itinerary-review", &tr!("Remove"));
    visible_label(w, "routing-row:itinerary-review",
        &tr!("Upstream: {}", "transit/rail-timetable-and-passenger-accessibility-reference-model"));
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push(("open isolated routing draft", Box::new(|_, w, _| {
        feeds::organization(w);
        w.global::<crate::OrgConsole>().set_role_label(tr!("Owner").into());
        crate::org_view::check::gallery_routing(w);
        true
    })));
    stages.push(feeds::capture(out, "routing-01-empty", ready, |w| {
        action(w, "org", "routing-save", &tr!("Save Routing Policy"));
        let b = w.global::<OrgGovBridge>();
        check(b.get_routing_profiles().row_count() == 0, "fresh routing list");
        scroll(-245.);
    }));
    stages.push(feeds::capture(out, "routing-01-list", ready, |w| {
        visible_label(w, "routing-reset", &tr!("Load Standard Profiles"));
        check(in_window(w, labelled(&tr!("No profiles in this draft."))), "empty draft explained");
        w.global::<OrgGovBridge>().set_routing_scope("group".into());
        scroll(2400.);
    }));
    stages.push(feeds::capture(out, "routing-02-group", ready, |w| {
        action(w, "group", "routing-save", &tr!("Save Routing Policy"));
        let b = w.global::<OrgGovBridge>();
        b.set_routing_group_slug("travel-planning".into());
        b.set_routing_gateway_url("https://gateway.invalid/transit/v1".into());
        b.set_routing_managed_mode(true);
        b.set_routing_allow_raw_models(true);
        b.invoke_reset_default_profiles();
    }));
    stages.push(feeds::capture(out, "routing-03-populated", ready, |w| {
        action(w, "populated", "routing-load", &tr!("Load"));
        let b = w.global::<OrgGovBridge>();
        check(b.get_routing_gateway_url() == "https://gateway.invalid/transit/v1"
            && b.get_routing_dlp_fallback() == "pod-private"
            && b.get_routing_group_slug() == "travel-planning", "complete group routing values");
        for id in ["routing-group", "routing-gateway", "routing-fallback"] {
            visible_field(w, id);
        }
        check(w.global::<OrgGovBridge>().get_routing_profiles().row_count() == 4, "four standard profiles");
        let list = w.global::<OrgGovBridge>().get_routing_profiles();
        for (id, label, description) in [
            ("pod-fast", tr!("routing.profile" => "Fast"), tr!("Low-latency replies for quick tasks")),
            ("pod-standard", tr!("Standard"), tr!("Balanced reasoning for everyday work")),
            ("pod-deep", tr!("routing.profile" => "Deep Analysis"), tr!("Thorough multi-step reasoning")),
            ("pod-private", tr!("routing.profile" => "Private (Local)"),
                tr!("On-premise model for confidential or DLP-rerouted prompts")),
        ] {
            let title = format!("{label} ({id})");
            check(list.iter().any(|p| p.id == id && p.title == title.as_str()
                && p.description == description.as_str()), &format!("translated preset {id}"));
        }
        scroll(-335.);
    }));
    stages.push(feeds::capture(out, "routing-04-profiles", ready, |w| {
        w.global::<OrgGovBridge>().invoke_edit_routing_profile("pod-private".into());
        scroll(-2400.);
    }));
    stages.push(feeds::capture(out, "routing-05-private", ready, |w| {
        action(w, "private", "routing-apply", &tr!("Apply Profile"));
        let b = w.global::<OrgGovBridge>();
        check(b.get_prof_id() == "pod-private" && b.get_prof_local_only(), "local profile in editor");
        check(b.get_prof_label() == "Private (Local)"
            && b.get_prof_description() == "On-premise model for confidential or DLP-rerouted prompts",
            "editor retains original preset values");
        b.set_prof_id("itinerary-review".into());
        b.set_prof_label("International station accessibility and interchange planning".into());
        b.set_prof_description("Compare timetables and station connections.".into());
        b.set_prof_upstream("transit/rail-timetable-and-passenger-accessibility-reference-model".into());
        b.set_prof_default(true);
    }));
    stages.push(feeds::capture(out, "routing-06-custom", ready, |w| {
        action(w, "custom", "routing-apply", &tr!("Apply Profile"));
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
    // Leave room for the profile card above the editor on a short screen.
    stages.push(("scroll back to the draft card", Box::new(|_, _, elapsed| {
        if elapsed < Duration::from_millis(300) { return false; }
        scroll(190.);
        true
    })));
    stages.push(feeds::capture(out, "routing-07-applied", ready, |w| {
        custom_card(w, "International station accessibility and interchange planning (itinerary-review)");
        let b = w.global::<OrgGovBridge>();
        let list = b.get_routing_profiles();
        check(list.iter().filter(|p| p.is_default).count() == 1 && list.iter().any(|p|
            p.id == "itinerary-review" && p.local_only && p.is_default), "one default after local update");
        b.invoke_edit_routing_profile("itinerary-review".into());
        scroll(-2400.);
    }));
    stages.push(feeds::capture(out, "routing-08-reopened", ready, |w| {
        let b = w.global::<OrgGovBridge>();
        check(b.get_prof_id() == "itinerary-review"
            && b.get_prof_label() == "International station accessibility and interchange planning"
            && b.get_prof_description() == "Compare timetables and station connections."
            && b.get_prof_upstream() == "transit/rail-timetable-and-passenger-accessibility-reference-model",
            "custom values retained in editor");
        for id in ["routing-profile-id", "routing-profile-name", "routing-profile-description", "routing-profile-upstream"] {
            visible_field(w, id);
        }
        b.set_prof_label("".into());
        b.invoke_upsert_routing_profile();
        scroll(190.);
    }));
    stages.push(feeds::capture(out, "routing-09-fallback", ready, |w| {
        let b = w.global::<OrgGovBridge>();
        check(b.get_routing_profiles().row_count() == 5, "update retained list length");
        custom_card(w, "itinerary-review");
        b.invoke_reset_default_profiles();
        scroll(2400.);
    }));
    stages.push(feeds::capture(out, "routing-10-restored", ready, |w| {
        check(w.global::<OrgGovBridge>().get_routing_profiles().row_count() == 4, "standard draft restored");
    }));
}
