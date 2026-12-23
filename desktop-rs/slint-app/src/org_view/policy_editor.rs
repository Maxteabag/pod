//! The rules form. Saving replaces the whole stored policy, so the form opens
//! only on what is stored and sends back everything left untouched.

use clarp_core::org_client::{OrgPolicyRule, PolicyDraft, PolicyGap, StoredPolicy};
use clarp_core::tr;
use clarp_net::org::PolicySaveError;
use slint::ComponentHandle;

use crate::control::bindings::*;
use crate::{AppWindow, OrgBridge, OrgPolicyRuleItem, model_sync};

use super::enterprise_gov::{EDITORS, Read, editor_client};
use super::{current_client, set_busy, set_error, set_status};

/// The policy the form was filled in from, and the rules left in the form.
pub(super) struct Editing {
    /// The group it belongs to; None for the organization's own.
    group: Option<String>,
    stored: StoredPolicy,
    rules: Vec<OrgPolicyRule>,
}

fn chosen_group(b: &OrgBridge<'_>) -> Option<String> {
    (b.get_policy_target() == "group").then(|| b.get_policy_group_slug().to_string())
}

fn sync_rules(w: &AppWindow) {
    let rows = EDITORS.with_borrow(|editors| {
        let rules = editors.policy.iter().flat_map(|editing| &editing.rules);
        rules
            .map(|rule| OrgPolicyRuleItem {
                id: rule.id.as_str().into(),
                text: rule.text.as_str().into(),
                enforcement: rule.enforcement.as_str().into(),
            })
            .collect()
    });
    let b = w.global::<OrgBridge>();
    model_sync::sync_model_rc(&b.get_policy_rules(), rows, |m| b.set_policy_rules(m));
}

/// Takes the stored policy out of the form. Nothing can be saved until one is
/// read for the scope then chosen.
pub(super) fn forget(w: &AppWindow) {
    EDITORS.with_borrow_mut(|editors| editors.policy = None);
    let b = w.global::<OrgBridge>();
    b.set_policy_loaded(false);
    b.set_policy_confirming(false);
    b.set_policy_gap("".into());
    sync_rules(w);
}

fn clear_new_rule(b: &OrgBridge<'_>) {
    b.set_policy_rule_id("".into());
    b.set_policy_rule_text("".into());
    b.set_policy_rule_enforcement("deny".into());
}

pub(super) fn show(w: &AppWindow, group: Option<String>, stored: StoredPolicy) {
    let b = w.global::<OrgBridge>();
    let draft = stored.draft();
    b.set_policy_classification(draft.classification.into());
    b.set_policy_denied_tools(draft.denied_tools.into());
    b.set_policy_denied_domains(draft.denied_domains.into());
    if group.is_some() {
        b.set_group_policy_require_local_stt(draft.require_local_stt);
    } else if let Some(local) = stored.require_local_stt {
        // Older servers report the organization's own choice with its posture.
        b.set_policy_require_local_stt(local);
        b.set_policy_stt_known(true);
        b.set_policy_stt_edited(false);
    }
    let gap = match stored.gap {
        PolicyGap::None => "",
        PolicyGap::OwnGroups => "own-groups",
        PolicyGap::OtherLimits => "other-limits",
        PolicyGap::Everything => "everything",
    };
    b.set_policy_gap(gap.into());
    b.set_policy_confirming(false);
    let rules = draft.rules;
    EDITORS.with_borrow_mut(|editors| {
        editors.policy = Some(Editing {
            group,
            stored,
            rules,
        })
    });
    sync_rules(w);
    b.set_policy_loaded(true);
}

/// Reads the policy of the chosen scope into the open form.
fn load(w: &AppWindow) {
    forget(w);
    let Some((runtime, client, cfg)) = current_client(w) else {
        return;
    };
    if !cfg.has_session() {
        set_error(w, tr!("Sign in on the Overview tab first."));
        return;
    }
    let group = chosen_group(&w.global::<OrgBridge>());
    if group.as_deref().is_some_and(|slug| slug.trim().is_empty()) {
        // i18n: Organization policy editor, error: a group policy needs a group
        set_error(w, tr!("Choose the group these rules apply to."));
        return;
    }
    let Some(read) = Read::start(w, "policies") else {
        return;
    };
    runtime.spawn(async move {
        let res = client.stored_policy(group.as_deref()).await;
        let _ = slint::invoke_from_event_loop(move || {
            let Some(w) = read.finish() else { return };
            if chosen_group(&w.global::<OrgBridge>()) != group {
                w.global::<OrgBridge>().set_busy(false);
                return;
            }
            match res {
                Ok(stored) => {
                    show(&w, group, stored);
                    set_busy(&w, false);
                }
                Err(err) => set_error(&w, err),
            }
        });
    });
}

fn save(w: &AppWindow) {
    let b = w.global::<OrgBridge>();
    let ui = w.global::<crate::OrgCompliance>();
    if b.get_busy() || ui.get_editor_saving() || ui.get_protected_tab() == "policies" {
        return;
    }
    let group = chosen_group(&b);
    let editing = EDITORS.with_borrow(|editors| {
        let editing = editors
            .policy
            .as_ref()
            .filter(|editing| editing.group == group)?;
        Some((editing.stored.clone(), editing.rules.clone()))
    });
    let Some((stored, rules)) = editing else {
        return;
    };
    if group.is_none() && !b.get_policy_stt_known() {
        return;
    }
    let id = b.get_policy_rule_id().trim().to_owned();
    let text = b.get_policy_rule_text().trim().to_owned();
    if id.is_empty() != text.is_empty() {
        // i18n: Organization policy editor, error when only one of the two is filled in
        set_error(
            w,
            tr!("Enter both the rule and its ID, or leave both empty."),
        );
        return;
    }
    // Part of what this replaces could not be shown: ask once more.
    if stored.gap != PolicyGap::None && !b.get_policy_confirming() {
        b.set_policy_confirming(true);
        return;
    }
    let draft = PolicyDraft {
        rules,
        new_rule: (!id.is_empty()).then(|| OrgPolicyRule {
            id,
            text,
            enforcement: b.get_policy_rule_enforcement().to_string(),
            group_slug: None,
        }),
        denied_tools: b.get_policy_denied_tools().to_string(),
        denied_domains: b.get_policy_denied_domains().to_string(),
        classification: b.get_policy_classification().to_string(),
        require_local_stt: if group.is_some() {
            b.get_group_policy_require_local_stt()
        } else {
            b.get_policy_require_local_stt()
        },
    };
    let Some((runtime, client, _)) = current_client(w) else {
        return;
    };
    b.set_policy_confirming(false);
    let generation = super::console::epoch();
    set_busy(w, true);
    let client = editor_client(w, client);
    runtime.spawn(async move {
        let res = client.save_policy(group.as_deref(), &stored, &draft).await;
        let _ = slint::invoke_from_event_loop(move || {
            let Some(w) = crate::window() else { return };
            if generation != super::console::epoch() {
                return;
            }
            w.global::<crate::OrgCompliance>().set_editor_saving(false);
            match res {
                Ok(_) => {
                    let b = w.global::<OrgBridge>();
                    if group.is_none() {
                        b.set_policy_stt_edited(false);
                    }
                    b.set_policy_form(false);
                    forget(&w);
                    clear_new_rule(&b);
                    // i18n: Organization > Policies, after saving
                    set_status(&w, tr!("Rules saved."));
                    super::governance::run_refresh_policies(&w);
                }
                Err(PolicySaveError::Changed) => set_error(
                    &w,
                    // i18n: Organization policy editor, saving was refused because another administrator saved first; Cancel is the form's button
                    tr!("The rules changed while you were editing. Cancel, then open them again."),
                ),
                Err(PolicySaveError::Failed(err)) => set_error(&w, err),
            }
        });
    });
}

pub(super) fn wire(b: &OrgBridge<'_>) {
    b.bind_edit_policy(|| {
        let Some(w) = crate::window() else { return };
        let b = w.global::<OrgBridge>();
        if !b.get_policy_form() {
            clear_new_rule(&b);
        }
        b.set_policy_form(true);
        load(&w);
    });
    b.bind_choose_policy_scope(|scope| {
        let Some(w) = crate::window() else { return };
        super::groups::choose_policy(&w, &scope);
        if w.global::<OrgBridge>().get_policy_form() {
            load(&w);
        }
    });
    b.bind_remove_policy_rule(|id| {
        let Some(w) = crate::window() else { return };
        EDITORS.with_borrow_mut(|editors| {
            if let Some(editing) = &mut editors.policy {
                editing.rules.retain(|rule| rule.id != id.as_str());
            }
        });
        sync_rules(&w);
    });
    b.bind_save_policy(|| {
        if let Some(w) = crate::window() {
            save(&w);
        }
    });
}
