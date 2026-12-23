//! Local routing drafts only. Never load or save the rules on a live Host.
use super::org_parts::{action, field, label, press, reveal, shows};
use super::*;
use crate::{AppWindow, OrgGovBridge};
use clarp_core::tr;

const NAME: &str = "International station accessibility";
const MODEL: &str = "transit/rail-timetable-reference-model";

fn ready(w: &AppWindow) -> bool {
    shows(w, "routing") && w.global::<OrgGovBridge>().get_is_governance_admin()
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push((
        "open isolated routing draft",
        Box::new(|_, w, _| {
            feeds::organization(w);
            w.global::<crate::OrgConsole>()
                .set_role_label(tr!("Owner").into());
            org_parts::sample_groups(w);
            crate::org_view::check::gallery_routing(w);
            true
        }),
    ));
    stages.push(feeds::capture(out, "routing-01-empty", ready, |w| {
        action(w, "routing-save", &tr!("Save"));
        label(w, "routing-scope", &tr!("Everyone"));
        check(
            w.global::<OrgGovBridge>()
                .get_routing_profiles()
                .row_count()
                == 0,
            "fresh routing list",
        );
    }));
    stages.push(reveal("routing-reset"));
    stages.push(feeds::capture(out, "routing-02-no-profiles", ready, |w| {
        action(w, "routing-reset", &tr!("Load standard profiles"));
        action(w, "routing-add", &tr!("Add profile…"));
        let b = w.global::<OrgGovBridge>();
        b.set_routing_scope("group".into());
        b.set_routing_group_slug("travel-planning".into());
        b.set_routing_gateway_url("https://gateway.invalid/transit/v1".into());
        b.set_routing_managed_mode(true);
        b.set_routing_allow_raw_models(true);
        b.invoke_reset_default_profiles();
    }));
    stages.push(reveal("routing-scope"));
    stages.push(feeds::capture(out, "routing-03-group", ready, |w| {
        label(w, "routing-scope", "Travel planning");
        let b = w.global::<OrgGovBridge>();
        let list = b.get_routing_profiles();
        for (id, name, description) in [
            (
                "pod-fast",
                tr!("routing.profile" => "Fast"),
                tr!("Low-latency replies for quick tasks"),
            ),
            (
                "pod-standard",
                tr!("Standard"),
                tr!("Balanced reasoning for everyday work"),
            ),
            (
                "pod-deep",
                tr!("routing.profile" => "Deep analysis"),
                tr!("Thorough multi-step reasoning"),
            ),
            (
                "pod-private",
                tr!("routing.profile" => "Private (local)"),
                tr!("On-premise model for confidential or DLP-rerouted prompts"),
            ),
        ] {
            let title = format!("{name} ({id})");
            check(
                list.iter().any(|p| {
                    p.id == id && p.title == title.as_str() && p.description == description.as_str()
                }),
                &format!("translated preset {id}"),
            );
        }
        check(
            crate::org_view::check::item(w, "routing-reset").is_none(),
            "standard profiles are offered once",
        );
    }));
    stages.push(reveal("routing-fallback"));
    stages.push(feeds::capture(out, "routing-04-gateway", ready, |w| {
        field(w, "routing-gateway", "https://gateway.invalid/transit/v1");
        field(w, "routing-fallback", "pod-private");
    }));
    stages.push(reveal("routing-row:pod-private"));
    stages.push(feeds::capture(out, "routing-05-profiles", ready, |w| {
        label(w, "routing-row:pod-private", &tr!("Local only"));
        w.global::<OrgGovBridge>()
            .invoke_edit_routing_profile("pod-private".into());
    }));
    stages.push(feeds::capture(out, "routing-06-edit", ready, |w| {
        let b = w.global::<OrgGovBridge>();
        check(
            b.get_profile_form() && b.get_prof_id() == "pod-private" && b.get_prof_local_only(),
            "local profile in the form",
        );
        check(
            b.get_prof_label() == "Private (Local)"
                && b.get_prof_description()
                    == "On-premise model for confidential or DLP-rerouted prompts",
            "the form keeps the original preset values",
        );
        b.set_prof_id("itinerary-review".into());
        b.set_prof_label(NAME.into());
        b.set_prof_description("Compare timetables and station connections.".into());
        b.set_prof_upstream(MODEL.into());
        b.set_prof_default(true);
    }));
    stages.push(feeds::capture(out, "routing-07-custom", ready, |w| {
        field(w, "routing-profile-name", NAME);
        field(w, "routing-profile-id", "itinerary-review");
    }));
    stages.push(reveal("routing-apply"));
    stages.push(feeds::capture(out, "routing-08-apply", ready, |w| {
        field(w, "routing-profile-upstream", MODEL);
        action(w, "routing-apply", &tr!("Apply profile"));
    }));
    stages.push(press("routing-apply"));
    stages.push(reveal("routing-row:itinerary-review"));
    stages.push(feeds::capture(out, "routing-09-applied", ready, |w| {
        label(
            w,
            "routing-row:itinerary-review",
            &format!("{NAME} (itinerary-review)"),
        );
        label(w, "routing-row:itinerary-review", MODEL);
        label(w, "routing-row:itinerary-review", &tr!("Default"));
        let b = w.global::<OrgGovBridge>();
        let list = b.get_routing_profiles();
        check(
            !b.get_profile_form()
                && list.row_count() == 5
                && list.iter().filter(|p| p.is_default).count() == 1
                && list
                    .iter()
                    .any(|p| p.id == "itinerary-review" && p.local_only && p.is_default),
            "one default after the change",
        );
        b.invoke_reset_default_profiles();
        check(
            b.get_routing_profiles().row_count() == 4,
            "standard draft restored",
        );
    }));
}
