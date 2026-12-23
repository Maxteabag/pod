//! End-to-end checks of warnings, confirmed changes, reviews and role loss.
use super::*;

/// The open rules form, as the server's answer for its scope would fill it.
pub(crate) fn gallery_policy(
    w: &AppWindow,
    group: Option<&str>,
    stored: clarp_core::org_client::StoredPolicy,
) {
    crate::org_view::policy_editor::show(w, group.map(str::to_owned), stored);
}

impl Check {
    pub(super) fn check_compliance(&mut self) -> bool {
        let w = crate::window().unwrap();
        let b = w.global::<OrgBridge>();
        let c = w.global::<OrgConsole>();
        let gov = w.global::<OrgGovBridge>();
        let legacy = self.control.join("legacy").exists();
        let outage = self.control.join("reload-failure").exists();
        match self.stage {
            30 => b.invoke_select_tab("routing".into()),
            31 => {
                if item(&w, "org-warning:routing.managed_mode").is_none() {
                    return false;
                }
                assert!(item(&w, "org-warning:routing.allow_raw_models").is_none());
                let fix = "org-inline-fix:routing.managed_mode";
                if !scroll_to(&w, fix) {
                    return false;
                }
                self.shot("routing-warning");
                self.mark("new-offer");
                click(&w, fix);
            }
            32 => {
                assert_eq!(b.get_active_tab(), "compliance");
                if legacy {
                    assert!(c.get_question().is_empty());
                    assert!(
                        !w.global::<OrgCompliance>()
                            .get_settings()
                            .row_data(0)
                            .unwrap()
                            .fixable
                    );
                } else {
                    assert!(c.get_question().contains("Managed model routing"));
                    assert!(c.get_question().contains("newly updated routing grants"));
                    c.invoke_confirm(false);
                }
                self.mark("reviewed");
                assert!(c.get_question().is_empty() && !c.get_loading());
                b.invoke_select_tab("policies".into());
            }
            33 => {
                if !scroll_to(&w, "org-warning:policies.require_local_stt") {
                    return false;
                }
                assert!(item(&w, "org-inline-fix:policies.require_local_stt").is_some());
                self.shot("policy-warning");
                b.invoke_select_tab("mcp".into());
            }
            34 => {
                if !scroll_to(&w, "org-warning:mcps.api.v2.requires_approval_tools") {
                    return false;
                }
                assert!(item(&w, "org-warning:mcps.other.requires_approval_tools").is_none());
                self.shot("mcp-warning");
                gov.invoke_edit_gov_mcp("api.v2".into());
                assert_eq!(gov.get_mcp_approval_tools(), "search");
                // A blank allowlist is omitted on PUT, so the server keeps
                // its list. Retain its new approvals and unrelated edits.
                gov.set_mcp_allowed_tools("".into());
                gov.set_mcp_approval_tools("search, archive".into());
                gov.set_mcp_name("Unsaved name".into());
                open_page(&w, "compliance");
            }
            35 => {
                let ui = w.global::<OrgCompliance>();
                assert_eq!(ui.get_frameworks().row_count(), 7);
                assert!(
                    ui.get_frameworks()
                        .iter()
                        .any(|r| r.id == "gdpr" && r.selected)
                );
                assert_eq!(
                    ui.get_frameworks().row_data(1).unwrap().counts,
                    "2 of 2 flagged"
                );
                assert_eq!(ui.get_custom_counts(), "6 of 7 flagged");
                assert!(item(&w, "control-key:routing.managed_mode").is_some());
                if ui.get_pack().is_empty() {
                    // Count badges and the short final row must never change column widths.
                    let cells: Vec<_> = ui.get_frameworks().iter().map(|row| {
                        let cell = item(&w, &format!("filter-{}", row.id)).unwrap();
                        let rect = cell.geometry();
                        (cell.map_to_window(rect.origin), rect.size.width)
                    }).collect();
                    let columns = cells.iter().take_while(|(p, _)| (p.y - cells[0].0.y).abs() < 1.).count();
                    for (i, (p, width)) in cells.iter().enumerate() {
                        assert!((width - cells[0].1).abs() < 1., "unequal filter widths: {cells:?}");
                        assert!((p.x - cells[i % columns].0.x).abs() < 1., "misaligned filters: {cells:?}");
                    }
                    self.shot("profile");
                    click(&w, "filter-gdpr");
                    assert_eq!(ui.get_pack(), "gdpr");
                    assert!(!ui.get_dirty());
                    return false;
                }
                assert_eq!(ui.get_settings().row_count(), 1);
                assert_eq!(ui.get_attestations().row_count(), 1);
                assert!(item(&w, "open-routing.managed_mode").is_some());
                assert!(!ui.get_settings().row_data(0).unwrap().risk.is_empty());
                self.shot("gdpr");
                click(&w, "status-passing");
                assert_eq!(ui.get_settings().row_count(), 0);
                assert_eq!(ui.get_attestations().row_count(), 0);
                click(&w, "status-action");
                assert_eq!(ui.get_settings().row_count(), 1);
                ui.invoke_filter("".into(), "".into());
                click(&w, "framework-eu_ai_act");
                assert!(ui.get_dirty());
                ui.invoke_save_frameworks();
            }
            36 => {
                let ui = w.global::<OrgCompliance>();
                assert!(!ui.get_dirty());
                assert_eq!(ui.get_frameworks().iter().filter(|r| r.selected).count(), 2);
                let setting = ui.get_settings().row_data(0).unwrap();
                assert_eq!(setting.title, "Managed model routing");
                assert_eq!(setting.tone, "danger");
                let manual = ui.get_settings().row_data(1).unwrap();
                assert_eq!(manual.title, "EU data residency");
                assert_eq!(manual.tone, "warn");
                assert_eq!(manual.hint, "Verify storage and processing locations.");
                assert!(!manual.fixable);
                ui.invoke_fix(manual.key);
                assert!(c.get_question().is_empty() && !c.get_loading());
                assert_eq!(setting.clauses, "GDPR Art. 5/28/44");
                assert_eq!(setting.frameworks, "GDPR");
                assert_eq!(ui.get_attestations().row_data(0).unwrap().tone, "warn");
                ui.invoke_fix(setting.key.clone());
                assert!(!c.get_loading() && c.get_question().contains("Managed model routing"));
                assert!(c.get_question().contains("Check the gateway"));
                c.invoke_confirm(false);
                assert!(!c.get_loading() && c.get_question().is_empty());
                ui.invoke_fix(setting.key);
            }
            37 => {
                self.shot("confirm-remediation");
                click(&w, "org-confirm");
                assert!(c.get_loading());
                gov.invoke_save_routing();
                assert!(!b.get_busy());
                c.invoke_confirm(true);
            }
            38 => {
                let ui = w.global::<OrgCompliance>();
                let updated = ui.get_settings().row_data(0).unwrap();
                assert_eq!(c.get_notice(), "Saved and refreshed");
                assert!(gov.get_routing_managed_mode());
                self.mark("release-routing");
                assert_eq!(updated.tone, "good");
                assert!(!updated.fixable);
                assert_eq!(
                    ui.get_frameworks().row_data(1).unwrap().counts,
                    "1 of 2 flagged"
                );
                let review = ui.get_attestations().row_data(0).unwrap();
                assert_eq!(review.title, "Access review");
                assert_eq!(review.current, "No attestation recorded");
                assert_eq!(review.hint, "Record the completed access review.");
                ui.invoke_edit(review.key);
                ui.invoke_attest();
                assert!(!ui.get_validation().is_empty() && !c.get_loading());
                ui.set_owner("Lee".into());
                ui.set_reviewed("2025-01-01".into());
                ui.set_expires("2100-01-01".into());
                ui.invoke_attest();
            }
            39 => {
                if legacy && !self.control.join("sent-routing").exists() {
                    return false;
                }
                let ui = w.global::<OrgCompliance>();
                assert!(ui.get_owner().is_empty());
                assert_eq!(
                    ui.get_frameworks().row_data(1).unwrap().counts,
                    "0 of 2 flagged"
                );
                let review = ui.get_attestations().row_data(0).unwrap();
                assert_eq!(review.tone, "good");
                assert_eq!(review.severity, "Informational");
                assert!(review.hint.is_empty() && review.current.contains("Lee"));
                assert!(review.current.contains("2025") && review.current.contains("2100"));
                let (width, height, _) = headless::size_from_env();
                headless::wheel(width as f32 / 2., height as f32 * 0.75, -5000.);
            }
            40 => {
                if !scroll_to(&w, "attest-attestations.access_review") {
                    return false;
                }
                self.shot("attestation");
                assert!(gov.get_routing_managed_mode());
                assert!(!gov.get_routing_gateway_url().contains("old.example.test"));
                assert!(!b.get_policy_require_local_stt());
                w.global::<OrgCompliance>()
                    .invoke_fix("policies.require_local_stt".into());
                assert!(!c.get_question().is_empty());
                c.invoke_confirm(true);
                assert!(c.get_loading());
                assert_eq!(w.global::<OrgCompliance>().get_protected_tab(), "policies");
                b.invoke_save_policy();
                assert!(!b.get_busy());
                b.set_policy_target("group".into());
            }
            41 => {
                if outage && !self.control.join("checked-stt-retry").exists() {
                    assert!(!c.get_error().is_empty());
                    assert_eq!(w.global::<OrgCompliance>().get_protected_tab(), "policies");
                    b.invoke_save_policy();
                    assert!(!b.get_busy());
                    self.mark("checked-stt-retry");
                    b.invoke_select_tab("compliance".into());
                    return false;
                }
                if !outage {
                    assert_eq!(c.get_notice(), "Saved and refreshed");
                }
                assert!(w.global::<OrgCompliance>().get_protected_tab().is_empty());
                assert!(b.get_policy_require_local_stt());
                assert!(!b.get_group_policy_require_local_stt());
                w.global::<OrgCompliance>()
                    .invoke_fix("mcps.api.v2.requires_approval_tools".into());
                assert!(!c.get_question().is_empty());
                c.invoke_confirm(true);
                assert!(c.get_loading());
                gov.invoke_save_gov_mcp();
                assert!(!b.get_busy());
            }
            42 => {
                assert_eq!(c.get_notice(), "Saved and refreshed");
                assert_eq!(gov.get_mcp_approval_tools(), "search, archive, publish");
                assert_eq!(gov.get_mcp_name(), "Unsaved name");
                gov.invoke_edit_gov_mcp("api.v2".into());
                assert_eq!(gov.get_mcp_approval_tools(), "search, publish");
                gov.invoke_clear_mcp_form();
                gov.set_mcp_id("api.v2".into());
                gov.set_mcp_name("Old draft".into());
                gov.invoke_save_gov_mcp();
                assert!(
                    b.get_error_message().contains("Server ID already in use") && !b.get_busy()
                );
                b.invoke_dismiss_banner();
                let ui = w.global::<OrgCompliance>();
                ui.invoke_toggle(1, false);
                ui.invoke_save_frameworks();
                assert!(c.get_question().contains("delete their recorded reviews"));
                assert_eq!(c.get_confirm_label(), "Save frameworks");
                c.invoke_confirm(false);
                assert!(ui.get_dirty() && !c.get_loading());
                assert!(
                    ui.get_attestations()
                        .row_data(0)
                        .unwrap()
                        .current
                        .contains("Lee")
                );
                if headless::size_from_env().0 >= 1000 && self.control.join("pending").exists() {
                    self.mark("extended");
                    crate::org_view::open(&crate::app().unwrap(), &w);
                    assert!(!b.get_policy_stt_known());
                } else if outage {
                    self.mark("deny-inline");
                    b.invoke_select_tab("managed-hosts".into());
                } else if self.control.join("settled").exists() {
                    // A directory denial wins over a concurrent usage outage.
                    self.mark("deny");
                    open_page(&w, "budgets");
                } else {
                    self.mark(if legacy { "deny-inline" } else { "deny" });
                    open_page(&w, "members");
                }
            }
            43 if self.control.join("extended").exists() => {
                if !c.get_allowed() {
                    return false;
                }
                b.invoke_select_tab("policies".into());
            }
            44 => {
                if !b.get_policy_stt_known() {
                    return false;
                }
                if !b.get_policy_loaded() {
                    if !b.get_policy_form() {
                        b.invoke_save_policy();
                        assert!(!w.global::<OrgCompliance>().get_editor_saving());
                        b.invoke_edit_policy();
                    }
                    return false;
                }
                assert!(b.get_policy_require_local_stt());
                assert_eq!(b.get_policy_rules().row_count(), 1);
                assert_eq!(b.get_policy_denied_tools(), "shell");
                b.set_policy_denied_domains("example.test".into());
                b.set_policy_rule_id("new".into());
                b.set_policy_rule_text("Added".into());
                b.invoke_save_policy();
                assert!(w.global::<OrgCompliance>().get_editor_saving());
                b.invoke_select_tab("compliance".into());
            }
            45 => {
                if !self.control.join("release-policy").exists()
                    || w.global::<OrgCompliance>().get_editor_saving()
                {
                    return false;
                }
                b.invoke_select_tab("routing".into());
            }
            46 => {
                if w.global::<OrgCompliance>().get_editor_etag() != "\"revision:7\"" {
                    return false;
                }
                gov.set_routing_scope("group".into());
                gov.set_routing_group_slug("design".into());
                gov.invoke_save_routing();
                assert!(w.global::<OrgCompliance>().get_editor_saving());
                gov.invoke_choose_routing_scope("org".into());
            }
            47 => {
                assert_eq!(
                    gov.get_routing_profiles().row_data(0).unwrap().id,
                    "org-only"
                );
                self.mark("release-group");
            }
            48 => {
                if w.global::<OrgCompliance>().get_editor_saving() {
                    return false;
                }
                assert_eq!(
                    gov.get_routing_profiles().row_data(0).unwrap().id,
                    "org-only"
                );
                b.invoke_select_tab("managed-hosts".into());
            }
            49 => {
                assert_eq!(gov.get_managed_hosts().row_count(), 1);
                self.mark("deny-direct");
                b.invoke_select_tab("managed-hosts".into());
            }
            43 | 50 => {
                if outage && !self.control.join("hosts-visible").exists() {
                    assert_eq!(b.get_active_tab(), "managed-hosts");
                    assert_eq!(gov.get_managed_hosts().row_count(), 1);
                    gov.set_mh_token("test-draft".into());
                    self.mark("hosts-visible");
                    return false;
                }
                if (legacy || outage) && c.get_allowed() {
                    // The Members read succeeds, then the optional posture
                    // request discovers that the session is no longer valid.
                    return false;
                }
                assert!(!b.get_error_message().is_empty());
                assert!(gov.get_mh_token().is_empty());
                assert_eq!(gov.get_managed_hosts().row_count(), 0);
                assert_eq!(gov.get_gov_mcp_servers().row_count(), 0);
                assert!(gov.get_mcp_edit_id().is_empty());
                b.invoke_select_tab("managed-hosts".into());
                assert_eq!(b.get_active_tab(), "connect");
                cleared(&w);
                println!("E2E_PASS");
                slint::quit_event_loop().unwrap();
                return false;
            }
            _ => unreachable!(),
        }
        true
    }
}
