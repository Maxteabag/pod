//! Display local Organization settings reports without submitting changes.
use super::*;
use crate::org_view::check::{gallery_members, gallery_report, item};
use crate::{AppWindow, OrgBridge, OrgCompliance, OrgConsole};
use clarp_core::org_client::compliance::{FRAMEWORKS, Posture};
use clarp_net::org_console::ChangeResult;
use i_slint_core::{accessibility::AccessibleStringProperty, items::Flickable};
use serde_json::json;

fn report_data(all_passing: bool, empty: bool) -> Posture {
    let mut diagnostics = Vec::new();
    if !empty {
        for (key, status, groups) in [
            ("routing.managed_mode", "warning", &["iso_42001", "eu_ai_act", "custom"][..]),
            ("infrastructure.log_retention_days", "compliant", &["iso_27001", "soc2"][..]),
            ("infrastructure.ai_marking", "non_compliant", &["eu_ai_act", "iso_42001"][..]),
            ("attestations.dpia", "attestation_required", &["gdpr"][..]),
        ] {
            let passing = all_passing || status == "compliant";
            let review = key.starts_with("attestations.");
            let retention = key == "infrastructure.log_retention_days";
            diagnostics.push(json!({
                "setting_key":key,
                "control_type":if review { "organizational" } else { "technical" },
                "status":if passing { "compliant" } else { status },
                "framework_ids":groups,
                "clauses":if all_passing && retention { json!(["A.8.15", "CC7.2"]) } else { json!([]) },
                "violated_frameworks":[],
                "severity":"medium",
                "current_value":if retention { json!(30) } else { json!(passing) },
                "required_value":if retention { json!(30) } else { json!(true) }
            }));
        }
    }
    let enabled = FRAMEWORKS.iter().map(|&(id, _)| id).collect::<Vec<_>>();
    Posture::parse(&json!({
        "org_id":"transit", "as_of_ms":1_797_800_000_000_i64, "etag":"gallery",
        "profile":{"frameworks":enabled, "custom_rules":{}},
        "diagnostics":diagnostics
    }), "transit").expect("valid local report")
}

fn inspect(w: &AppWindow, scene: &str) {
    let ui = w.global::<OrgCompliance>();
    println!("report summary {scene} {:?} checked {:?} progress {} dirty {} rows {} reviews {}",
        ui.get_summary(), ui.get_checked(), ui.get_progress(), ui.get_dirty(),
        ui.get_settings().row_count(), ui.get_attestations().row_count());
    let retry = item(w, "org-retry");
    let failed = matches!(scene, "report-14-conflict" | "report-15-unconfirmed" | "report-16-unavailable");
    let loaded = !matches!(scene, "report-01-loading" | "report-16-unavailable");
    check(ui.get_has_controls() == (loaded && scene != "report-02-empty"),
        &format!("{scene} applicable controls"));
    check(item(w, "report-no-match").is_some() == (scene == "report-08-filtered"),
        &format!("{scene} filtered result"));
    check(item(w, "report-refresh").is_some() == (loaded && !failed),
        &format!("{scene} refresh or discard"));
    check(retry.is_some() == failed, &format!("{scene} retry presence"));
    if let Some(button) = retry {
        let rect = row_overlap_checks::rect(&button);
        let label = button.accessible_string_property(AccessibleStringProperty::Label).unwrap_or_default();
        let caption = errorbar::label_bounds(&button, label.as_str());
        check(caption.is_some(), &format!("{scene} retry caption"));
        println!("report retry {scene} {rect:?} caption {caption:?}");
    }
    for row in ui.get_settings().iter().chain(ui.get_attestations().iter()) {
        let id = format!("control-key:{}", row.key);
        let caption = item(w, &id).and_then(|node| {
            node.accessible_string_property(AccessibleStringProperty::Label)
        });
        let expected = if scene == "report-10-clear" && row.key == "infrastructure.log_retention_days" {
            format!("{} · A.8.15 · CC7.2", row.frameworks)
        } else {
            row.frameworks.to_string()
        };
        check(!expected.is_empty() && caption.as_deref() == Some(expected.as_str()),
            &format!("{scene} {id} framework context"));
    }
    let inspect_item = |id: &str, expected: bool| {
        let node = item(w, id);
        check(node.is_some() == expected, &format!("{scene} {id} availability"));
        let Some(node) = node else { return };
        let r = row_overlap_checks::rect(&node);
        let view = chrome_layout_checks::ancestors(node.clone())
            .find(|it| it.downcast::<Flickable>().is_some())
            .map(|it| row_overlap_checks::rect(&it));
        let caption = node.accessible_string_property(AccessibleStringProperty::Label).unwrap_or_default();
        println!("report item {scene} {id} {r:?} view {view:?} label {caption:?}");
        let framework = id.strip_prefix("filter-").and_then(|key| {
            ui.get_frameworks().iter().find(|row| row.id.as_str() == key)
        });
        if let Some(row) = framework {
            let title = errorbar::label_bounds(&node, row.label.as_str());
            let badge = if row.badge.is_empty() {
                None
            } else {
                errorbar::label_bounds(&node, row.badge.as_str())
            };
            println!("report framework {scene} {id} title {title:?} badge {badge:?} value {:?}", row.badge);
        } else if !id.starts_with("framework-") {
            let bounds = errorbar::label_bounds(&node, caption.as_str());
            println!("report action {scene} {id} caption {bounds:?}");
        }
    };
    for id in ["status-action", "status-all", "status-passing", "filter-all", "filter-custom"] {
        inspect_item(id, loaded);
    }
    inspect_item("save-frameworks", ui.get_dirty());
    for &(key, _) in FRAMEWORKS {
        for prefix in ["framework", "filter"] {
            inspect_item(&format!("{prefix}-{key}"), !ui.get_summary().is_empty());
        }
    }
}

pub(super) fn stages(stages: &mut Vec<Stage>, out: &str) {
    stages.push(("open local settings", Box::new(|_, w, _| {
        feeds::organization(w);
        gallery_members(w, Vec::new(), Vec::new());
        let org = w.global::<OrgBridge>();
        org.on_select_tab(|_| check(false, "unexpected Organization refresh"));
        org.set_org_id("transit".into());
        org.set_org_name("Regional Rail".into());
        org.set_active_tab("compliance".into());
        w.global::<OrgConsole>().set_loading(true);
        true
    })));
    for (name, pack, status, end) in [
        ("report-01-loading", "", "", false),
        ("report-02-empty", "", "", false),
        ("report-03-mixed", "", "", false),
        ("report-04-action", "", "action", false),
        ("report-05-passing", "", "passing", false),
        ("report-06-custom", "custom", "", false),
        ("report-07-selected", "eu_ai_act", "", false),
        ("report-08-filtered", "eu_ai_act", "passing", false),
        ("report-09-review", "gdpr", "", true),
        ("report-10-clear", "", "", false),
        ("report-11-draft", "", "", false),
        ("report-12-saving", "", "", false),
        ("report-13-saved", "", "", false),
        ("report-14-conflict", "", "", false),
        ("report-15-unconfirmed", "", "", false),
        ("report-16-unavailable", "", "", false),
    ] {
        stages.push(("stage local report", Box::new(move |_, w, _| {
            if name == "report-01-loading" {
                return true;
            }
            let ui = w.global::<OrgCompliance>();
            let console = w.global::<OrgConsole>();
            console.set_loading(false);
            console.set_error("".into());
            if name == "report-16-unavailable" {
                crate::org_view::check::gallery_report_unavailable(w);
                return true;
            }
            ui.set_pack(pack.into());
            ui.set_status_filter(status.into());
            let outcome = match name {
                "report-13-saved" => ChangeResult::Saved,
                "report-14-conflict" => ChangeResult::Conflict,
                "report-15-unconfirmed" => ChangeResult::Unconfirmed,
                _ => ChangeResult::Read,
            };
            gallery_report(w, report_data(name == "report-10-clear", name == "report-02-empty"), outcome);
            if matches!(name, "report-11-draft" | "report-12-saving") {
                let rows = ui.get_frameworks();
                let mut first = rows.row_data(0).expect("first framework");
                first.selected = false;
                rows.set_row_data(0, first);
                ui.set_dirty(true);
                console.set_loading(name == "report-12-saving");
            }
            true
        })));
        stages.push(("reveal local report", Box::new(move |_, w, elapsed| {
            if elapsed < Duration::from_millis(250) {
                return false;
            }
            if matches!(name, "report-01-loading" | "report-16-unavailable") {
                return true;
            }
            let view = item(w, "status-all").and_then(|node| {
                chrome_layout_checks::ancestors(node).find(|it| it.downcast::<Flickable>().is_some())
            });
            if let Some(view) = view {
                let (x, y, _, h) = row_overlap_checks::rect(&view);
                headless::wheel(x + 4., y + h * 0.6, if end { -4000. } else { 4000. });
            } else {
                check(false, "missing settings viewport");
            }
            true
        })));
        let out = out.to_owned();
        stages.push((name, Box::new(move |_, w, elapsed| {
            if elapsed < Duration::from_millis(350) || w.get_surface() != "organization"
                || w.global::<OrgBridge>().get_active_tab() != "compliance"
            {
                return false;
            }
            shot(&out, name);
            inspect(w, name);
            true
        })));
    }
}
