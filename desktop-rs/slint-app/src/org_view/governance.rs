//! Organization groups, signed policy bundles, skills, MCP registry, approvals, and audit log.

use crate::control::bindings::*;

use clarp_core::org_client::{OrgBundleFetch, OrgGroupPolicyInput, OrgPolicyInput, OrgPolicyRule};
use clarp_core::tr;
use slint::{ComponentHandle, SharedString};

use crate::{AppWindow, OrgApprovalItem, OrgAuditRow, OrgBridge, OrgDirectoryUserItem, model_sync};

use super::{
    apply_bundle_to_bridge, apply_profile_to_bridge, current_client, set_busy, set_error,
    set_status, split_csv,
};

pub(super) fn directory_item(user: clarp_core::org_client::OrgUserProfile) -> OrgDirectoryUserItem {
    OrgDirectoryUserItem {
        id: user.id.into(),
        display_name: user.display_name.into(),
        email: user.email.into(),
        role: super::console::directory_role(&user.role).into(),
        active: user.active,
    }
}

pub(super) fn sync_directory(
    window: &AppWindow,
    users: Vec<clarp_core::org_client::OrgUserProfile>,
) {
    let bridge = window.global::<OrgBridge>();
    let rows: Vec<OrgDirectoryUserItem> = users.into_iter().map(directory_item).collect();
    model_sync::sync_model_rc(&bridge.get_directory_users(), rows, |m| {
        bridge.set_directory_users(m)
    });
}

pub(super) fn run_refresh_policies(window: &AppWindow) {
    let Some((runtime, client, cfg)) = current_client(window) else {
        return;
    };
    if !cfg.has_session() {
        set_error(window, tr!("Sign in on the Overview tab first."));
        return;
    }
    super::groups::load(window);
    let generation = super::console::epoch();
    set_busy(window, true);
    runtime.spawn(async move {
        let me_res = client.me().await;
        let users_res = client.list_users().await;
        let bundle_res = client.get_bundle(None).await;
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = crate::window() else {
                return;
            };
            if generation != super::console::epoch() {
                return;
            }
            match me_res {
                Ok(profile) => apply_profile_to_bridge(&window, &profile),
                Err(_) => {
                    super::console::denied(&window);
                    return;
                }
            }
            if generation != super::console::epoch() {
                set_busy(&window, false);
                return;
            }
            if let Ok(users) = users_res {
                sync_directory(&window, users);
            }
            if let Ok(OrgBundleFetch::Updated(bundle)) = bundle_res {
                apply_bundle_to_bridge(&window, &bundle);
            }
            set_busy(&window, false);
        });
    });
}

pub(super) fn run_refresh_mcp(window: &AppWindow) {
    let Some((runtime, client, cfg)) = current_client(window) else {
        return;
    };
    if !cfg.has_session() {
        set_error(window, tr!("Sign in on the Overview tab first."));
        return;
    }
    set_busy(window, true);
    runtime.spawn(async move {
        let approvals_res = client.list_approvals().await;
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = crate::window() else {
                return;
            };
            let bridge = window.global::<OrgBridge>();
            let approvals = match approvals_res {
                Ok(approvals) => approvals,
                Err(err) => {
                    set_error(&window, err);
                    return;
                }
            };
            let rows: Vec<OrgApprovalItem> = clarp_presenter::org::project_approvals(approvals)
                .into_iter()
                .map(|a| OrgApprovalItem {
                    approval_id: a.approval_id.into(),
                    server_id: a.server_id.into(),
                    tool_name: a.tool_name.into(),
                    arguments_json: a.arguments_json.into(),
                    requested_by: a.requested_by.into(),
                    status: a.status.into(),
                    created_label: a.created_label.into(),
                })
                .collect();
            model_sync::sync_model_rc(&bridge.get_approvals(), rows, |m| bridge.set_approvals(m));
            set_busy(&window, false);
        });
    });
}

pub(super) fn sync_activity(
    window: &AppWindow,
    entries: Vec<clarp_core::org_client::OrgAuditEntry>,
) {
    let bridge = window.global::<OrgBridge>();
    let rows: Vec<OrgAuditRow> = clarp_presenter::org::project_audit_rows(entries)
        .into_iter()
        .map(|e| {
            let (outcome, tone) = clarp_presenter::org::activity_outcome(&e.outcome);
            let member = if e.system_actor {
                // i18n: Activity log, actor when no individual member was recorded.
                tr!("org.activity" => "System")
            } else {
                // i18n: Activity event, member identifier.
                tr!("org.activity" => "Member: {}", e.member)
            };
            let resource = if e.resource.is_empty() {
                String::new()
            } else {
                // i18n: Activity event, name or identifier of the affected resource.
                tr!("org.activity" => "Resource: {}", e.resource)
            };
            OrgAuditRow {
                seq: e.seq.to_string().into(),
                time_label: e.time_label.into(),
                member: member.into(),
                action: e.action.into(),
                resource: resource.into(),
                outcome: outcome.into(),
                outcome_tone: tone.into(),
                hash_short: e.hash_short.into(),
            }
        })
        .collect();
    model_sync::sync_model_rc(&bridge.get_audit_rows(), rows, |m| bridge.set_audit_rows(m));
}

pub(super) fn activity_result(ok: bool, checked: i64) -> String {
    if ok {
        // i18n: Activity, successful log verification and number of records examined.
        tr!("Log verified, {n} record checked" | "Log verified, {n} records checked" % checked)
    } else {
        // i18n: Activity, verification detected a mismatch in the log.
        tr!("Log mismatch, {n} record checked" | "Log mismatch, {n} records checked" % checked)
    }
}

pub(super) fn run_refresh_audit(window: &AppWindow) {
    let Some((runtime, client, cfg)) = current_client(window) else {
        return;
    };
    if !cfg.has_session() {
        set_error(window, tr!("Sign in on the Overview tab first."));
        return;
    }
    let limit = window
        .global::<OrgBridge>()
        .get_audit_limit()
        .trim()
        .parse::<i64>()
        .unwrap_or(100)
        .clamp(1, 1000);
    set_busy(window, true);
    runtime.spawn(async move {
        let res = client.list_audit(0, limit).await;
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = crate::window() else {
                return;
            };
            match res {
                Ok(entries) => {
                    sync_activity(&window, entries);
                    set_busy(&window, false);
                }
                Err(err) => set_error(&window, err),
            }
        });
    });
}

pub(super) fn wire(bridge: &OrgBridge<'_>) {
    // ---- Policies and groups
    bridge.bind_choose_policy_scope(|scope| {
        if let Some(window) = crate::window() {
            super::groups::choose_policy(&window, &scope);
        }
    });

    bridge.bind_create_group(|| {
        let Some(window) = crate::window() else {
            return;
        };
        let Some((runtime, client, _)) = current_client(&window) else {
            return;
        };
        let b = window.global::<OrgBridge>();
        let slug = b.get_new_group_slug().to_string();
        let name = b.get_new_group_name().to_string();
        let classification = b.get_new_group_classification().to_string();
        if slug.trim().is_empty() || name.trim().is_empty() {
            // i18n: New group form, missing name or ID.
            set_error(&window, tr!("Enter a name and an ID for the group."));
            return;
        }
        set_busy(&window, true);
        runtime.spawn(async move {
            let res = client.create_group(&slug, &name, &classification).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else {
                    return;
                };
                match res {
                    Ok(g) => {
                        let b = window.global::<OrgBridge>();
                        b.set_new_group_slug(SharedString::new());
                        b.set_new_group_name(SharedString::new());
                        b.set_group_form(false);
                        super::groups::forget_directory();
                        let classification = match g.data_classification.as_str() {
                            // i18n: Public classification of the new group.
                            "public" => tr!("org.policy" => "Public"),
                            // i18n: Organization-internal classification of the new group.
                            "internal" => tr!("org.policy" => "Internal"),
                            // i18n: Confidential classification requiring local processing.
                            "confidential_local" => tr!("org.policy" => "Confidential (local)"),
                            other => other.to_owned(),
                        };
                        // i18n: Confirmation after creating a group.
                        let message = tr!("Created group {}.", g.name);
                        set_status(
                            &window,
                            if classification.is_empty() {
                                message
                            } else {
                                format!("{message} {classification}")
                            },
                        );
                        run_refresh_policies(&window);
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    bridge.bind_add_group_member(|| {
        let Some(window) = crate::window() else {
            return;
        };
        let Some((runtime, client, _)) = current_client(&window) else {
            return;
        };
        let b = window.global::<OrgBridge>();
        let slug = b.get_member_group_slug().to_string();
        let user_id = b.get_member_user_id().to_string();
        let is_admin = b.get_member_is_admin();
        if slug.trim().is_empty() || user_id.trim().is_empty() {
            // i18n: Group membership form, no member chosen.
            set_error(&window, tr!("Choose the person to add."));
            return;
        }
        set_busy(&window, true);
        runtime.spawn(async move {
            let res = client.add_group_member(&slug, &user_id, is_admin).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else {
                    return;
                };
                match res {
                    Ok(()) => {
                        let b = window.global::<OrgBridge>();
                        b.set_member_group_slug(SharedString::new());
                        b.set_member_user_id(SharedString::new());
                        b.set_member_query(SharedString::new());
                        b.set_member_is_admin(false);
                        let names = super::groups::directory(&window);
                        // i18n: New group membership confirmation.
                        set_status(
                            &window,
                            tr!("Added member to group {}.", names.group(&slug)),
                        );
                        run_refresh_policies(&window);
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    bridge.bind_save_policy(|| {
        let Some(window) = crate::window() else {
            return;
        };
        if window.global::<OrgBridge>().get_busy()
            || window.global::<crate::OrgCompliance>().get_editor_saving()
            || window.global::<crate::OrgCompliance>().get_protected_tab() == "policies"
        {
            return;
        }
        let Some((runtime, client, _)) = current_client(&window) else {
            return;
        };
        let b = window.global::<OrgBridge>();
        let target = b.get_policy_target().to_string();
        if target != "group" && !b.get_policy_stt_known() {
            return;
        }
        let group_slug = b.get_policy_group_slug().to_string();
        let classification = b.get_policy_classification().to_string();
        let local_stt = if target == "group" {
            b.get_group_policy_require_local_stt()
        } else {
            b.get_policy_require_local_stt()
        };
        let denied_tools = split_csv(&b.get_policy_denied_tools());
        let denied_domains = split_csv(&b.get_policy_denied_domains());
        let rule_id = b.get_policy_rule_id().to_string();
        let rule_text = b.get_policy_rule_text().to_string();
        let enforcement = b.get_policy_rule_enforcement().to_string();
        if rule_id.trim().is_empty() != rule_text.trim().is_empty() {
            // i18n: Organization > Policies, a rule needs both its text and its ID before it can be saved
            set_error(
                &window,
                // i18n: Organization policy editor, error when only one of the two is filled in
                tr!("Enter both the rule and its ID, or leave both empty."),
            );
            return;
        }
        let mut rules = Vec::new();
        if !rule_id.trim().is_empty() {
            rules.push(OrgPolicyRule {
                id: rule_id.trim().to_owned(),
                text: rule_text.trim().to_owned(),
                enforcement: enforcement.trim().to_owned(),
                group_slug: None,
            });
        }
        if target == "group" && group_slug.trim().is_empty() {
            // i18n: A group policy needs a group identifier.
            set_error(&window, tr!("Choose the group these rules apply to."));
            return;
        }
        let generation = super::console::epoch();
        set_busy(&window, true);
        let client = super::enterprise_gov::editor_client(&window, client);
        runtime.spawn(async move {
            let res = if target == "group" {
                let input = OrgGroupPolicyInput {
                    rules,
                    skills: Vec::new(),
                    denied_tools,
                    denied_domains,
                    data_classification: Some(classification),
                    require_local_stt: Some(local_stt),
                };
                client.set_group_policy(&group_slug, &input).await
            } else {
                let input = OrgPolicyInput {
                    rules,
                    denied_tools,
                    denied_domains,
                    data_classification: classification,
                    require_local_stt: local_stt,
                };
                client.set_org_policy(&input).await
            };
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else {
                    return;
                };
                if generation != super::console::epoch() {
                    return;
                }
                window
                    .global::<crate::OrgCompliance>()
                    .set_editor_saving(false);
                match res {
                    Ok(_) => {
                        if target == "org" {
                            window.global::<OrgBridge>().set_policy_stt_edited(false);
                        }
                        window.global::<OrgBridge>().set_policy_form(false);
                        // i18n: Organization > Policies, after saving
                        set_status(&window, tr!("Rules saved."));
                        run_refresh_policies(&window);
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    // ---- Tool approvals
    bridge.bind_resolve_approval(|approval_id, approved| {
        let Some(window) = crate::window() else {
            return;
        };
        let Some((runtime, client, _)) = current_client(&window) else {
            return;
        };
        let note = window.global::<OrgBridge>().get_approval_note().to_string();
        let apr_id = approval_id.to_string();
        set_busy(&window, true);
        runtime.spawn(async move {
            let res = client
                .resolve_approval(
                    &apr_id,
                    approved,
                    (!note.trim().is_empty()).then_some(note.trim()),
                )
                .await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else {
                    return;
                };
                match res {
                    Ok(card) => {
                        set_status(
                            &window,
                            if card.status == "approved" {
                                // i18n: Organization > MCP, after approving a request
                                tr!("Request approved.")
                            } else {
                                // i18n: Organization > MCP, after denying a request
                                tr!("Request denied.")
                            },
                        );
                        run_refresh_mcp(&window);
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    // ---- Audit Log callbacks
    bridge.bind_refresh_audit(|| {
        if let Some(window) = crate::window() {
            run_refresh_audit(&window);
        }
    });

    bridge.bind_verify_audit_chain(|| {
        let Some(window) = crate::window() else {
            return;
        };
        let Some((runtime, client, _)) = current_client(&window) else {
            return;
        };
        set_busy(&window, true);
        runtime.spawn(async move {
            let res = client.verify_audit().await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else {
                    return;
                };
                match res {
                    Ok(v) => {
                        let label = activity_result(v.ok, v.checked);
                        if v.ok {
                            set_status(&window, label);
                        } else {
                            set_error(&window, label);
                        }
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });
}
