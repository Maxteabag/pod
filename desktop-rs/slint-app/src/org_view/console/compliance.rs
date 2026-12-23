//! Organization settings and attestation editor. The console owns the
//! session generation, request serialization and single-use confirmation.
mod labels;

use crate::control::bindings::*;
use super::*;
use crate::{ControlRow, FrameworkRow, OrgCompliance};
use chrono::{NaiveDate, Utc};
use clarp_core::org_client::compliance::{Diagnostic, FRAMEWORKS, Status};
use clarp_presenter::org::format_ts_ms;
use slint::Model;
use std::borrow::Cow;

/// The budget editor identifies groups by slug. Only the explicit association
/// from the server can connect it to an ID-based diagnostic. This key is for
/// presentation only, never for a write.
pub(super) fn editor_key(d: &Diagnostic) -> Option<Cow<'_, str>> {
    let key = d.setting_key.as_str();
    if key.starts_with("budgets.group.") && key.ends_with(".enforcement") {
        let slug = d.current_value["group_slug"].as_str()?;
        if slug.is_empty() || slug.trim() != slug {
            return None;
        }
        return Some(Cow::Owned(format!("budgets.group.{slug}.enforcement")));
    }
    Some(Cow::Borrowed(key))
}

fn diagnostic_title(d: &Diagnostic) -> String {
    match editor_key(d) {
        Some(key) => labels::title(&key),
        // i18n: Organization settings, group budget with a withheld group slug
        None => tr!("Group budget enforcement: {}", tr!("Protected identifier")),
    }
}

pub(super) fn control(d: &Diagnostic) -> ControlRow {
    let (label, tone) = match d.status {
        // i18n: Organization settings, one control meets its configured rule
        Status::Compliant => (tr!("Meets rule"), "good"),
        // i18n: Organization settings, warning badge
        Status::Warning => (tr!("Warning"), "warn"),
        // i18n: Organization settings, badge for a failing control
        Status::NonCompliant => (tr!("Rule unmet"), "danger"),
        // i18n: Organization settings, an owner must attest to the control
        Status::AttestationRequired => (tr!("Attestation required"), "warn"),
    };
    let frameworks = d
        .framework_ids
        .iter()
        .map(|id| {
            if id == "custom" {
                // i18n: Organization settings, rules defined by the administrator
                return tr!("Custom rules");
            }
            FRAMEWORKS
                .iter()
                .find(|(key, _)| *key == id.as_str())
                .map_or_else(|| id.clone(), |(_, label)| (*label).to_owned())
        })
        .collect::<Vec<_>>()
        .join(", ");
    let current = labels::current(d);
    let required = labels::value(&d.required_value);
    ControlRow {
        key: d.setting_key.clone().into(),
        title: diagnostic_title(d).into(),
        label: label.into(),
        tone: tone.into(),
        severity: labels::severity(&d.severity).into(),
        hint: if d.status == Status::Compliant {
            Default::default()
        } else {
            d.remediation_hint.as_deref().unwrap_or_default().into()
        },
        compact: current.chars().count() + required.chars().count() < 28,
        current: current.into(),
        required: required.into(),
        frameworks: frameworks.into(),
        clauses: d.clauses.join(clarp_core::text::list_comma()).into(),
        location: d.where_to_change.as_deref().unwrap_or_default().into(),
        // Org Settings is the compliance tab in this shell.
        target_tab: match d.target_tab.as_deref() {
            Some("settings") => "compliance",
            // Sign-in and directory sync are set on the Connection page.
            Some("connect") if d.setting_key.starts_with("auth.") => "setup",
            Some(tab) => tab,
            None => "",
        }
        .into(),
        steps: d.action_steps.as_deref().unwrap_or_default().into(),
        risk: d.example_risk.as_deref().unwrap_or_default().into(),
        protected_example: d.example_compliant.as_deref().unwrap_or_default().into(),
        fixable: d.can_remediate,
    }
}

fn close_editor(ui: &OrgCompliance<'_>) {
    ui.set_editing("".into());
    ui.set_owner("".into());
    ui.set_reviewed("".into());
    ui.set_expires("".into());
    ui.set_validation("".into());
}

pub(super) fn clear(w: &AppWindow) {
    DATA.with_borrow_mut(|d| d.posture = None);
    let ui = w.global::<OrgCompliance>();
    close_editor(&ui);
    ui.set_dirty(false);
    ui.set_summary("".into());
    ui.set_checked("".into());
    ui.set_pack("".into());
    ui.set_status_filter("".into());
    ui.set_has_controls(false);
    ui.set_progress(0.);
    ui.set_custom_counts("".into());
    ui.set_frameworks(Default::default());
    ui.set_settings(Default::default());
    ui.set_attestations(Default::default());
}

fn framework_counts(posture: &Posture, id: &str) -> (usize, usize) {
    let mut total = 0;
    let mut flagged = 0;
    for d in &posture.diagnostics {
        if d.framework_ids.iter().any(|framework| framework == id) {
            total += 1;
            if d.status != Status::Compliant {
                flagged += 1;
            }
        }
    }
    (flagged, total)
}

fn counts((flagged, total): (usize, usize)) -> String {
    // i18n: Organization settings, number of flagged controls and total for this framework
    tr!("{0} of {1} flagged", flagged, total)
}

fn framework_rows(posture: &Posture) -> Vec<FrameworkRow> {
    FRAMEWORKS
        .iter()
        .map(|&(id, label)| {
            let selected = posture.frameworks.iter().any(|key| key == id);
            let (flagged, total) = framework_counts(posture, id);
            FrameworkRow {
                flagged: flagged > 0,
                badge: if !selected || total == 0 {
                    Default::default()
                } else if flagged == 0 {
                    // i18n: Organization settings, all reported checks passed
                    tr!("All clear").into()
                } else {
                    // i18n: Organization settings, flagged control count
                    tr!("{} to fix", flagged).into()
                },
                id: id.into(),
                label: label.into(),
                selected,
                counts: if selected {
                    counts((flagged, total)).into()
                } else {
                    Default::default()
                },
            }
        })
        .collect()
}

fn render(ui: &OrgCompliance<'_>, posture: &Posture) {
    let pack = ui.get_pack();
    let filter = ui.get_status_filter();
    let mut settings = Vec::new();
    let mut attestations = Vec::new();
    let mut total = 0;
    let mut issues = 0;
    for d in &posture.diagnostics {
        if !pack.is_empty() && !d.framework_ids.iter().any(|id| id == pack.as_str()) {
            continue;
        }
        total += 1;
        let passed = d.status == Status::Compliant;
        if !passed {
            issues += 1;
        }
        if (filter == "passing" && !passed) || (filter == "action" && passed) {
            continue;
        }
        if d.organizational {
            attestations.push(control(d));
        } else {
            settings.push(control(d));
        }
    }
    ui.set_settings(model(settings));
    ui.set_attestations(model(attestations));
    // Count the selected framework before applying the status filter. A
    // report with only flagged controls also has zero progress.
    ui.set_has_controls(total > 0);
    ui.set_progress(if total == 0 {
        0.
    } else {
        (total - issues) as f32 / total as f32
    });
    let headline = if total == 0 {
        // i18n: Organization settings, no applicable findings
        tr!("No controls reported")
    } else if issues == 0 {
        // i18n: Organization settings, passing controls
        tr!("All passing: {}", total)
    } else {
        // i18n: Organization settings, controls needing action out of total
        tr!("Action needed, {0} of {1}", issues, total)
    };
    ui.set_summary(headline.into());
}

pub(super) fn apply(w: &AppWindow, posture: Posture, result: ChangeResult) {
    let ui = w.global::<OrgCompliance>();
    let c = w.global::<OrgConsole>();
    c.set_notice("".into());
    close_editor(&ui);
    ui.set_dirty(false);
    let rows = framework_rows(&posture);
    ui.set_frameworks(model(rows));
    ui.set_custom_counts(
        if posture
            .diagnostics
            .iter()
            .any(|d| d.framework_ids.iter().any(|k| k == "custom"))
        {
            counts(framework_counts(&posture, "custom")).into()
        } else {
            Default::default()
        },
    );
    let pack = ui.get_pack();
    let selected = if pack == "custom" {
        !ui.get_custom_counts().is_empty()
    } else {
        posture.frameworks.iter().any(|id| id == pack.as_str())
    };
    if !selected {
        ui.set_pack("".into());
    }
    ui.set_checked(format_ts_ms(posture.as_of_ms).into());
    render(&ui, &posture);
    DATA.with_borrow_mut(|d| d.posture = Some(posture));
    match result {
        ChangeResult::Read => {}
        // i18n: Organization settings, the write succeeded and checks were refreshed
        ChangeResult::Saved => c.set_notice(tr!("Saved and refreshed").into()),
        ChangeResult::Conflict => c.set_error(
            // i18n: Organization settings, the revision changed before the write
            tr!("Settings changed elsewhere. Review the updated checks before trying again.")
                .into(),
        ),
        ChangeResult::Unconfirmed => {
            // i18n: Organization settings, failed or ambiguous response followed by a successful read
            c.set_error(tr!("Change unconfirmed. Check the refreshed values below.").into())
        }
    }
}

fn date_ms(s: &str) -> Option<i64> {
    Some(
        NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d")
            .ok()?
            .and_hms_opt(0, 0, 0)?
            .and_utc()
            .timestamp_millis(),
    )
}

fn prepare_fix(p: &Posture, key: &str) -> Option<(Operation, String)> {
    let change = p.remediate(key)?;
    let d = p.diagnostics.iter().find(|d| d.setting_key == key)?;
    // i18n: Organization settings, explicit confirmation with key, existing and required values
    let mut question = tr!(
        "Change {0} from {1} to {2} for this organization?",
        format!("{} ({key})", diagnostic_title(d)),
        labels::current(d),
        labels::value(&d.required_value)
    );
    if let Some(hint) = &d.remediation_hint {
        question.push('\n');
        question.push_str(hint);
    }
    Some((Operation::Compliance(Some(change)), question))
}

fn include_approvals(approvals: &mut Vec<String>, allowed: &[String]) {
    for tool in allowed {
        if !approvals.contains(tool) {
            approvals.push(tool.clone());
        }
    }
}

/// Keep the stored flag separate from the user's effective bundle. A
/// group requirement must never silently become an organization policy.
pub(super) fn observe_editor(w: &AppWindow, posture: &Posture, settled: bool) {
    let ui = w.global::<OrgCompliance>();
    ui.set_editor_etag(posture.etag().into());
    let b = w.global::<OrgBridge>();
    if settled || !b.get_policy_stt_edited() {
        b.set_policy_stt_known(posture.configured_local_stt.is_some());
        b.set_policy_require_local_stt(posture.configured_local_stt.unwrap_or_default());
        b.set_policy_stt_edited(false);
    }
}

/// Use the fresh read even after an uncertain response. The notice still
/// needs a valid receipt. A failed read leaves the affected save disabled
/// until the next successful refresh or a session reset.
pub(super) fn sync_editor(w: &AppWindow, posture: &Posture, servers: Option<Vec<OrgMcpServer>>) {
    use super::super::enterprise_gov;
    let ui = w.global::<OrgCompliance>();
    let key = ui.get_pending_fix();
    observe_editor(w, posture, key == "policies.require_local_stt");
    if key.is_empty() {
        return;
    }
    let b = w.global::<OrgBridge>();
    let g = w.global::<crate::OrgGovBridge>();
    if b.get_active_tab() == ui.get_protected_tab() {
        enterprise_gov::invalidate_read(w);
    }
    let current = posture
        .diagnostics
        .iter()
        .find(|d| d.setting_key == key.as_str());
    let flag = current.and_then(|d| d.current_value.as_bool());
    match (key.as_str(), flag) {
        ("routing.managed_mode", Some(value)) if g.get_routing_scope() == "org" => {
            g.set_routing_managed_mode(value)
        }
        ("routing.allow_raw_models", Some(value)) if g.get_routing_scope() == "org" => {
            g.set_routing_allow_raw_models(value)
        }
        _ => {}
    }
    if let Some(servers) = servers {
        let id = key
            .strip_prefix("mcps.")
            .and_then(|s| s.strip_suffix(".requires_approval_tools"));
        if let Some(id) = id
            && g.get_mcp_edit_id() == id
        {
            if let Some(server) = servers.iter().find(|s| s.id == id) {
                use clarp_presenter::org::split_csv;
                // An empty allowlist field is omitted on PUT, so the actual
                // server approvals must survive even a blank editor draft.
                let mut approvals = split_csv(&g.get_mcp_approval_tools());
                include_approvals(&mut approvals, &server.requires_approval_tools);
                if current.is_some_and(|d| d.status == Status::Compliant) {
                    include_approvals(&mut approvals, &server.allowed_tools);
                    include_approvals(&mut approvals, &split_csv(&g.get_mcp_allowed_tools()));
                }
                g.set_mcp_approval_tools(approvals.join(", ").into());
            } else {
                g.invoke_clear_mcp_form();
            }
        }
        enterprise_gov::replace_servers(w, servers);
    }
    ui.set_pending_fix("".into());
}

pub(super) fn wire(w: &AppWindow) {
    let ui = w.global::<OrgCompliance>();
    ui.bind_filter(|pack, status| {
        let Some(w) = crate::window() else { return };
        let ui = w.global::<OrgCompliance>();
        if !ui.get_editable() {
            return;
        }
        DATA.with_borrow(|d| {
            if let Some(posture) = &d.posture {
                ui.set_pack(pack);
                ui.set_status_filter(status);
                render(&ui, posture);
            }
        });
    });
    ui.bind_toggle(|index, selected| {
        let Some(w) = crate::window() else { return };
        let ui = w.global::<OrgCompliance>();
        if !ui.get_editable() {
            return;
        }
        let rows = ui.get_frameworks();
        if let Some(mut row) = rows.row_data(index as usize) {
            row.selected = selected;
            rows.set_row_data(index as usize, row);
            ui.set_dirty(true);
        }
    });
    ui.bind_save_frameworks(|| {
        let Some(w) = crate::window() else { return };
        let ui = w.global::<OrgCompliance>();
        if !ui.get_dirty() || !ui.get_editable() {
            return;
        }
        let selected: Vec<_> = ui
            .get_frameworks()
            .iter()
            .filter(|r| r.selected)
            .map(|r| r.id)
            .collect();
        let ids: Vec<_> = selected.iter().map(|id| id.as_str()).collect();
        let Some((change, removes_reviews)) = DATA.with_borrow(|d| {
            let posture = d.posture.as_ref()?;
            let change = posture.set_frameworks(&ids)?;
            let removes_reviews = change.removes_reviews(posture);
            Some((change, removes_reviews))
        }) else {
            return;
        };
        let op = Operation::Compliance(Some(change));
        if removes_reviews {
            actions::ask(
                &w,
                op,
                // i18n: Organization settings, disabling a framework clears its recorded attestations
                tr!("Remove these frameworks and delete their recorded reviews?"),
            );
        } else {
            run(&w, op);
        }
    });
    ui.bind_fix(|key| {
        let Some(w) = crate::window() else { return };
        let ui = w.global::<OrgCompliance>();
        if !ui.get_editable() || ui.get_dirty() {
            return;
        }
        if let Some((op, question)) = DATA.with_borrow(|d| prepare_fix(d.posture.as_ref()?, &key)) {
            actions::ask(&w, op, question);
        }
    });
    ui.bind_edit(|key| {
        let Some(w) = crate::window() else { return };
        let ui = w.global::<OrgCompliance>();
        if !w.global::<OrgConsole>().get_editable() || ui.get_dirty() {
            return;
        }
        close_editor(&ui);
        if !key.is_empty() {
            ui.set_editing(key);
            ui.set_reviewed(Utc::now().format("%Y-%m-%d").to_string().into());
        }
    });
    ui.bind_attest(|| {
        let Some(w) = crate::window() else { return };
        let ui = w.global::<OrgCompliance>();
        let now = Utc::now().timestamp_millis();
        let change = DATA.with_borrow(|d| {
            let reviewed = date_ms(&ui.get_reviewed())?;
            let expires = date_ms(&ui.get_expires())?;
            if reviewed > now || expires <= now {
                return None;
            }
            d.posture
                .as_ref()?
                .attest(&ui.get_editing(), &ui.get_owner(), reviewed, expires)
        });
        if let Some(change) = change {
            run(&w, Operation::Compliance(Some(change)));
        } else {
            ui.set_validation(
                // i18n: Organization settings, a new attestation needs an owner and valid UTC dates
                tr!("Enter an owner, a review date up to today and a future expiry date.").into(),
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn displays_badges_clauses_and_prepares_a_specific_confirmation() {
        let mut v = json!({
            "org_id":"team","as_of_ms":10,"etag":"revision",
            "profile":{"frameworks":["iso_9001"],"custom_rules":{}},
            "diagnostics":[{"setting_key":"routing.managed_mode","status":"non_compliant",
                "control_type":"technical","current_value":false,"required_value":true,
                "violated_frameworks":["A","B"],"framework_ids":["iso_9001"],"clauses":["A","B"],"severity":"high",
                "remediation_hint":"Verify the gateway first.",
                "remediation_action":{"method":"POST","path":"/v1/org/compliance/remediate","body":{"setting_key":"routing.managed_mode"}}}]
        });
        for (status, tone, fixable) in [
            ("non_compliant", "danger", true),
            ("warning", "warn", true),
            ("compliant", "good", false),
        ] {
            v["diagnostics"][0]["status"] = json!(status);
            let p = Posture::parse(&v, "team").unwrap();
            let row = control(&p.diagnostics[0]);
            assert_eq!(row.tone.as_str(), tone);
            assert_eq!(row.clauses.as_str(), "A, B");
            assert_eq!(row.frameworks.as_str(), "ISO 9001");
            assert_eq!(row.fixable, fixable);
            let pending = prepare_fix(&p, "routing.managed_mode");
            assert_eq!(pending.is_some(), fixable);
            if let Some((op, question)) = pending {
                assert_eq!(op.tab(), "compliance");
                assert!(
                    [
                        "Managed model routing",
                        "No",
                        "Yes",
                        "Verify the gateway first."
                    ]
                    .iter()
                    .all(|s| question.contains(s))
                );
            }
        }
    }

    #[test]
    fn manual_checks_show_instructions_and_owner_review_details_without_a_fix() {
        let mut v = json!({
            "org_id":"team","as_of_ms":10,"etag":"revision",
            "profile":{"frameworks":["gdpr"],"custom_rules":{}},
            "diagnostics":[{"setting_key":"attestations.dpia","status":"attestation_required",
                "control_type":"organizational","current_value":null,"required_value":"current owner review",
                "violated_frameworks":[],"framework_ids":["gdpr"],"clauses":["ref"],"severity":"medium",
                "remediation_action":null,"remediation_hint":"Ask the reviewer for evidence."}]
        });
        let display = |v: &serde_json::Value| {
            let p = Posture::parse(v, "team").unwrap();
            let d = &p.diagnostics[0];
            assert!(prepare_fix(&p, &d.setting_key).is_none());
            control(d)
        };
        let missing = display(&v);
        assert_eq!(missing.hint, "Ask the reviewer for evidence.");
        assert_eq!(missing.current, "No attestation recorded");
        assert_eq!(missing.required, "current owner review");
        assert_eq!(missing.frameworks, "GDPR");
        assert_eq!(missing.severity, "Medium");
        assert!(!missing.fixable);

        let row = &mut v["diagnostics"][0];
        row["current_value"] = json!({"owner":"Lee","reviewed_at_ms":1735689600000_i64,
            "expires_at_ms":4102444800000_i64,"recorded_by":"private"});
        row["status"] = json!("compliant");
        row["severity"] = json!("info");
        let reviewed = display(&v);
        assert!(reviewed.current.contains("Lee") && reviewed.current.contains("2025"));
        assert!(reviewed.current.contains("2100") && reviewed.current.contains("UTC"));
        assert!(!reviewed.current.contains("private"));
        assert_eq!(reviewed.severity, "Informational");
        assert!(reviewed.hint.is_empty());
    }

    #[test]
    fn framework_counts_include_passing_checks_and_pending_reviews_once_each() {
        let mut v = json!({
            "org_id":"team","as_of_ms":10,"etag":"revision",
            "profile":{"frameworks":["gdpr","iso_9001"],"custom_rules":{}},
            "diagnostics":[]
        });
        for (key, status, ids) in [
            ("one", "non_compliant", vec!["gdpr", "gdpr", "iso_9001"]),
            ("two", "compliant", vec!["gdpr"]),
            ("three", "attestation_required", vec!["iso_9001"]),
        ] {
            v["diagnostics"].as_array_mut().unwrap().push(json!({
                "setting_key":key, "status":status,
                "control_type":if key == "three" {"organizational"} else {"technical"},
                "current_value":null, "required_value":true, "framework_ids":ids,
                "violated_frameworks":["A"],"clauses":["A","A"],"severity":"medium",
                "remediation_action":null
            }));
        }
        let p = Posture::parse(&v, "team").unwrap();
        let rows = framework_rows(&p);
        assert_eq!(rows[1].counts, "1 of 2 flagged");
        assert_eq!(rows[4].counts, "2 of 2 flagged");
        let row = control(&p.diagnostics[0]);
        assert_eq!(row.frameworks, "GDPR, ISO 9001");
        assert_eq!(row.clauses, "A");
    }

    #[test]
    fn approval_refresh_preserves_other_entries_and_repeated_saves() {
        let mut approvals = vec!["other".into(), "lookup".into()];
        let tools = vec!["lookup".into(), "publish".into()];
        include_approvals(&mut approvals, &tools);
        include_approvals(&mut approvals, &tools);
        assert_eq!(approvals, ["other", "lookup", "publish"]);
    }

    #[test]
    fn reviews_use_midnight_utc_and_reject_invalid_dates() {
        assert_eq!(date_ms("1970-01-02"), Some(86_400_000));
        assert_eq!(date_ms("2025-02-29"), None);
        assert_eq!(date_ms(""), None);
    }
}
