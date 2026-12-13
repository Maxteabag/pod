//! End-to-end checks of warnings, confirmed changes, reviews and role loss.
use super::*;

impl Check {
    pub(super) fn check_compliance(&mut self) -> bool {
        let w = crate::window().unwrap();
        let b = w.global::<OrgBridge>();
        let c = w.global::<OrgConsole>();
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
                click(&w, fix);
            }
            32 => {
                assert_eq!(b.get_active_tab(), "compliance");
                assert!(c.get_question().contains("Managed model routing"));
                c.invoke_confirm(false);
                assert!(c.get_question().is_empty() && !c.get_loading());
                b.invoke_select_tab("policies".into());
            }
            33 => {
                if !scroll_to(&w, "org-warning:policies.require_local_stt") {
                    return false;
                }
                assert!(item(&w, "org-inline-fix:policies.require_local_stt").is_none());
                self.shot("policy-warning");
                b.invoke_select_tab("mcp".into());
            }
            34 => {
                if !scroll_to(&w, "org-warning:mcps.api.v2.requires_approval_tools") {
                    return false;
                }
                assert!(item(&w, "org-warning:mcps.other.requires_approval_tools").is_none());
                self.shot("mcp-warning");
                click(&w, "org-compliance");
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
                assert_eq!(ui.get_custom_counts(), "7 of 7 flagged");
                assert!(item(&w, "control-key:routing.managed_mode").is_some());
                self.shot("profile");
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
                assert_eq!(setting.clauses, "A · B");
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
                c.invoke_confirm(true);
            }
            38 => {
                let ui = w.global::<OrgCompliance>();
                let updated = ui.get_settings().row_data(0).unwrap();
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
                self.mark("deny");
                if self.control.join("settled").exists() {
                    // A directory denial wins over a concurrent usage outage.
                    click(&w, "org-budgets");
                } else {
                    click(&w, "org-members");
                }
            }
            41 => {
                assert!(!b.get_error_message().is_empty());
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
