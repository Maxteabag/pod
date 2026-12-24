//! Local review drafts and read-only examples. The gallery never submits an attestation.
use super::*;
use crate::org_view::check::{gallery_members, gallery_report, item};
use crate::{AppWindow, OrgBridge, OrgCompliance, OrgConsole};
use clarp_core::org_client::compliance::Posture;
use clarp_core::tr;
use clarp_net::org_console::ChangeResult;
use i_slint_core::{accessibility::AccessibleStringProperty, item_tree::ItemRc, items::{Clip, Flickable}};
use serde_json::json;

const KEY: &str = "attestations.dpia";
const OWNER: &str = "Alexandra Nystad Fernández — Regional Passenger Information and Accessibility";
const ADDRESS: &str = "alexandra.nystad.fernandez.regional.passenger.information.and.accessibility@example.org";

fn example(scene: &str) -> Posture {
    let expired = scene == "review-11-expired";
    let current = matches!(scene, "review-10-recorded" | "review-12-renew");
    let value = if expired || current {
        json!({"owner":OWNER, "reviewed_at_ms":1_767_225_600_000_i64,
               "expires_at_ms":if expired { 1_777_593_600_000_i64 } else { 1_830_297_600_000_i64 }})
    } else {
        serde_json::Value::Null
    };
    Posture::parse(&json!({
        "org_id":"transit", "as_of_ms":1_797_800_000_000_i64, "etag":"example",
        "profile":{"frameworks":["gdpr"], "custom_rules":{}},
        "diagnostics":[{
            "setting_key":KEY, "control_type":"organizational",
            "status":if current { "compliant" } else { "attestation_required" },
            "current_value":value, "required_value":true, "framework_ids":["gdpr"],
            "clauses":["GDPR Art. 35"], "violated_frameworks":[], "severity":"medium"
        }]
    }), "transit").expect("local review example")
}

fn stage(w: &AppWindow, scene: &str, edit: bool) {
    let ui = w.global::<OrgCompliance>();
    let console = w.global::<OrgConsole>();
    console.set_loading(false);
    ui.set_pack("gdpr".into());
    ui.set_status_filter("".into());
    gallery_report(w, example(scene), ChangeResult::Read);
    if edit || scene == "review-09-cancel" {
        ui.invoke_edit(KEY.into());
        check(ui.get_editing() == KEY, "opened local review");
        ui.set_reviewed("2026-12-19".into());
        if scene != "review-02-open" {
            let owner = match scene {
                "review-04-long" | "review-08-saving" | "review-12-renew" => OWNER,
                "review-05-address" => ADDRESS,
                "review-06-missing" => "",
                _ => "Alex Morgan",
            };
            ui.set_owner(owner.into());
            ui.set_expires(if scene == "review-07-invalid" { "2026-02-30" } else { "2027-12-19" }.into());
        }
        if matches!(scene, "review-06-missing" | "review-07-invalid") {
            // i18n: Organization settings, a new attestation needs an owner and valid UTC dates
            ui.set_validation(tr!("Enter an owner, a review date up to today and a future expiry date.").into());
        }
    }
    console.set_loading(scene == "review-08-saving");
}

fn review_view(w: &AppWindow) -> Option<ItemRc> {
    let node = item(w, "status-all")?;
    chrome_layout_checks::ancestors(node).find(|it| it.downcast::<Flickable>().is_some())
}

fn inspect(w: &AppWindow, scene: &str, edit: bool) {
    let ui = w.global::<OrgCompliance>();
    let row = ui.get_attestations().row_data(0).expect("local review");
    println!("review state {scene} {:?} {:?} {:?} {:?}", row.title, row.label, row.current, ui.get_validation());
    // At the end of the scroll, the assessment title and the editor
    // actions should be readable together in the gallery examples.
    let viewport = review_view(w);
    let view = viewport.as_ref().map(row_overlap_checks::rect);
    let visible = |r: Rect| in_window(w, Some(r)) && view.is_some_and(|outer| within(&r, &outer));
    if edit {
        let title = viewport.as_ref().and_then(|node| errorbar::label_bounds(node, row.title.as_str()));
        check(title.is_some_and(visible), &format!("{scene} editor heading visible"));
        println!("review title {scene} {title:?}");
    }
    let caption = |prefix: &str| {
        item(w, &format!("{prefix}:{KEY}"))
            .and_then(|node| node.accessible_string_property(AccessibleStringProperty::Label))
    };
    check(caption("control-key").as_deref() == Some("GDPR Art. 35"),
        &format!("{scene} clause shown once"));
    // i18n: Organization settings, the value required by the review rule
    let requirement = tr!("org.attestation" => "Required: {}", row.required);
    check(caption("review-requirement").as_deref() == Some(requirement.as_str()),
        &format!("{scene} labeled requirement"));
    for (id, expected, heading) in [
        // i18n: Organization settings, name of the person responsible for the attestation
        ("attestation-owner", ui.get_owner(), tr!("org.attestation" => "Responsible")),
        // i18n: Organization settings, date of last review
        ("attestation-reviewed", ui.get_reviewed(), tr!("Reviewed")),
        // i18n: Organization settings, date the attestation expires
        ("attestation-expires", ui.get_expires(), tr!("Expires")),
    ] {
        let node = item(w, id);
        check(node.is_some() == edit, &format!("{scene} {id} presence"));
        let Some(node) = node else { continue };
        let r = row_overlap_checks::rect(&node);
        let label = node.accessible_string_property(AccessibleStringProperty::Label);
        check(label.as_deref() == Some(heading.as_str()), &format!("{scene} {id} field label"));
        let clip = chrome_layout_checks::ancestors(node.clone())
            .find(|it| it.downcast::<Clip>().is_some_and(|c| c.as_pin_ref().clip()))
            .map(|it| row_overlap_checks::rect(&it));
        let measured = org_members::value_size(&node, expected.as_str());
        check(measured.is_some(), &format!("{scene} {id} field value"));
        let fits = clip.zip(measured).is_some_and(|(slot, (_, width, height))| {
            visible(slot) && (expected.is_empty()
                || (width > 0. && height > 0. && width <= slot.2 + 1. && height <= slot.3 + 1.))
        });
        check(fits, &format!("{scene} {id} field fits"));
        println!("review field {scene} {id} {r:?} label {label:?} clip {clip:?} size {measured:?} value {expected:?}");
    }
    for (id, show) in [("attest-attestations.dpia", !edit), ("attestation-cancel", edit), ("attestation-save", edit)] {
        let button = item(w, id);
        check(button.is_some() == show, &format!("{scene} {id} presence"));
        let Some(button) = button else { continue };
        let r = row_overlap_checks::rect(&button);
        let label = button.accessible_string_property(AccessibleStringProperty::Label).unwrap_or_default();
        let bounds = errorbar::label_bounds(&button, label.as_str());
        check(visible(r) && bounds.is_some_and(|b| within(&b, &r)),
            &format!("{scene} {id} button fits"));
        println!("review button {scene} {id} {r:?} caption {bounds:?} label {label:?}");
    }
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push(("open local reviews", Box::new(|_, w, _| {
        feeds::organization(w);
        gallery_members(w, Vec::new(), Vec::new());
        let org = w.global::<OrgBridge>();
        org.on_select_tab(|_| check(false, "unexpected Organization refresh"));
        let ui = w.global::<OrgCompliance>();
        ui.on_attest(|| check(false, "unexpected review submission"));
        ui.on_save_frameworks(|| check(false, "unexpected framework submission"));
        org.set_org_id("transit".into());
        org.set_org_name("Regional Rail".into());
        org.set_active_tab("compliance".into());
        true
    })));
    for (name, edit) in [
        ("review-01-pending", false), ("review-02-open", true),
        ("review-03-draft", true), ("review-04-long", true),
        ("review-05-address", true), ("review-06-missing", true),
        ("review-07-invalid", true), ("review-08-saving", true),
        ("review-09-cancel", false), ("review-10-recorded", false),
        ("review-11-expired", false), ("review-12-renew", true),
    ] {
        stages.push(("stage local review", Box::new(move |_, w, _| {
            stage(w, name, edit);
            true
        })));
        stages.push(("show review actions", Box::new(move |_, w, elapsed| {
            if elapsed < Duration::from_millis(250) {
                return false;
            }
            if let Some(view) = review_view(w) {
                let (x, y, width, height) = row_overlap_checks::rect(&view);
                println!("review view {name} {x} {y} {width} {height}");
                headless::wheel(x + 4., y + height * 0.6, -4000.);
            } else {
                check(false, "missing review viewport");
            }
            true
        })));
        if name == "review-09-cancel" {
            stages.push(("cancel unsent review by pointer", Box::new(|_, w, elapsed| {
                if elapsed < Duration::from_millis(350) {
                    return false;
                }
                let ui = w.global::<OrgCompliance>();
                let rect = item(w, "attestation-cancel").as_ref().map(row_overlap_checks::rect);
                check(ui.get_editing() == KEY && ui.get_owner() == "Alex Morgan"
                    && ui.get_reviewed() == "2026-12-19" && ui.get_expires() == "2027-12-19",
                    "populated review before cancel");
                let visible = rect.filter(|r| in_window(w, Some(*r)));
                check(visible.is_some(), "review cancel button visible");
                if let Some((x, y, width, height)) = visible {
                    headless::click(x + width / 2., y + height / 2.);
                }
                true
            })));
        }
        let out = out.to_owned();
        stages.push((name, Box::new(move |_, w, elapsed| {
            if elapsed < Duration::from_millis(350) || w.get_surface() != "organization"
                || w.global::<OrgBridge>().get_active_tab() != "compliance"
            {
                return false;
            }
            if name == "review-09-cancel" {
                let ui = w.global::<OrgCompliance>();
                check(ui.get_editing().is_empty() && ui.get_owner().is_empty()
                    && ui.get_reviewed().is_empty() && ui.get_expires().is_empty()
                    && ui.get_validation().is_empty(), "cancel removed draft values");
            }
            shot(&out, name);
            inspect(w, name, edit);
            if name == "review-12-renew" {
                org_members::edit_suffix(w, "attestation-owner", OWNER);
            }
            true
        })));
    }
    stages.push(("verify unsent owner edit", Box::new(|_, w, _| {
        let ui = w.global::<OrgCompliance>();
        let edited = ui.get_owner() == format!("{OWNER}!").as_str();
        check(edited, "typing extends the review owner suffix");
        if edited {
            headless::press(slint::platform::Key::Backspace);
        }
        check(ui.get_owner() == OWNER && ui.get_reviewed() == "2026-12-19"
            && ui.get_expires() == "2027-12-19", "backspace restores owner and dates");
        true
    })));
}
