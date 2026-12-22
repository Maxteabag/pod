//! Organization groups, signed policy bundles, skills, MCP registry, approvals, and audit log.

use crate::control::bindings::*;
use std::collections::BTreeMap;

use clarp_core::tr;
use clarp_core::org_client::{
    OrgBundleFetch, OrgGroupPolicyInput, OrgPolicyInput, OrgPolicyRule, OrgRegisterMcpServer,
};
use serde_json::{Value, json};
use slint::{ComponentHandle, SharedString};

use crate::{
    AppWindow, OrgApprovalItem, OrgAuditRow, OrgBridge, OrgDirectoryUserItem, OrgMcpServerItem,
    OrgSkillItem, model_sync,
};

use super::{
    STATE, apply_bundle_to_bridge, apply_profile_to_bridge, current_client, set_busy,
    set_error, set_status, short_hash, split_csv,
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

pub(super) fn shared_skill(skill: clarp_presenter::org::OrgSkillVm) -> OrgSkillItem {
    use clarp_presenter::org_governance::{skill_scope_label, skill_title};
    OrgSkillItem {
        title: skill_title(&skill.name, &skill.version).into(),
        scope_label: skill_scope_label(&skill.scope).into(),
        name: skill.name.into(),
        version: skill.version.into(),
        scope: skill.scope.into(),
        sha_short: skill.sha_short.into(),
    }
}

pub(super) fn run_refresh_policies(window: &AppWindow) {
    let Some((runtime, client, cfg)) = current_client(window) else {
        return;
    };
    if !cfg.has_session() {
        set_error(window, "Sign in on the Overview & Connect tab first.");
        return;
    }
    let generation = super::console::epoch();
    set_busy(window, true);
    runtime.spawn(async move {
        let me_res = client.me().await;
        let users_res = client.list_users().await;
        let skills_res = client.list_skills().await;
        let bundle_res = client.get_bundle(None).await;
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = crate::window() else { return };
            let bridge = window.global::<OrgBridge>();
            if generation != super::console::epoch() { return; }
            match me_res {
                Ok(profile) => apply_profile_to_bridge(&window, &profile),
                Err(_) => {
                    super::console::denied(&window);
                    return;
                }
            }
            if generation != super::console::epoch() { set_busy(&window, false); return; }
            if let Ok(users) = users_res {
                let rows: Vec<OrgDirectoryUserItem> = users
                    .into_iter()
                    .map(directory_item)
                    .collect();
                model_sync::sync_model_rc(&bridge.get_directory_users(), rows, |m| {
                    bridge.set_directory_users(m)
                });
            }
            if let Ok(skills) = skills_res {
                let rows: Vec<OrgSkillItem> = clarp_presenter::org::project_skills(skills)
                    .into_iter()
                    .map(shared_skill)
                    .collect();
                model_sync::sync_model_rc(&bridge.get_skills(), rows, |m| bridge.set_skills(m));
            }
            if let Ok(OrgBundleFetch::Updated(bundle)) = bundle_res {
                STATE.with(|s| s.borrow_mut().bundle_etag = bundle.etag.clone());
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
        set_error(window, "Sign in on the Overview & Connect tab first.");
        return;
    }
    set_busy(window, true);
    runtime.spawn(async move {
        let servers_res = client.list_mcp_servers().await;
        let approvals_res = client.list_approvals().await;
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = crate::window() else { return };
            let bridge = window.global::<OrgBridge>();
            match servers_res {
                Ok(servers) => {
                    let rows: Vec<OrgMcpServerItem> =
                        clarp_presenter::org::project_mcp_servers(servers)
                            .into_iter()
                            .map(|s| OrgMcpServerItem {
                                id: s.id.into(),
                                name: s.name.into(),
                                transport: s.transport.into(),
                                endpoint_label: s.endpoint_label.into(),
                                scope: s.scope.into(),
                                policy: s.policy.into(),
                                approval_tools: s.approval_tools.into(),
                            })
                            .collect();
                    model_sync::sync_model_rc(&bridge.get_mcp_servers(), rows, |m| {
                        bridge.set_mcp_servers(m)
                    });
                }
                Err(err) => {
                    set_error(&window, err);
                    return;
                }
            }
            if let Ok(approvals) = approvals_res {
                let rows: Vec<OrgApprovalItem> =
                    clarp_presenter::org::project_approvals(approvals)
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
                model_sync::sync_model_rc(&bridge.get_approvals(), rows, |m| {
                    bridge.set_approvals(m)
                });
            }
            set_busy(&window, false);
        });
    });
}

pub(super) fn sync_activity(window: &AppWindow, entries: Vec<clarp_core::org_client::OrgAuditEntry>) {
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
                tr!("org.activity" => "Member · {}", e.member)
            };
            let resource = if e.resource.is_empty() {
                String::new()
            } else {
                // i18n: Activity event, name or identifier of the affected resource.
                tr!("org.activity" => "Resource · {}", e.resource)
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
    model_sync::sync_model_rc(&bridge.get_audit_rows(), rows, |m| {
        bridge.set_audit_rows(m)
    });
}

pub(super) fn activity_result(ok: bool, checked: i64) -> String {
    if ok {
        // i18n: Activity, successful log verification and number of records examined.
        tr!("Log verified · {n} record checked" | "Log verified · {n} records checked" % checked)
    } else {
        // i18n: Activity, verification detected a mismatch in the log.
        tr!("Log mismatch · {n} record checked" | "Log mismatch · {n} records checked" % checked)
    }
}

pub(super) fn run_refresh_audit(window: &AppWindow) {
    let Some((runtime, client, cfg)) = current_client(window) else {
        return;
    };
    if !cfg.has_session() {
        set_error(window, "Sign in on the Overview & Connect tab first.");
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
            let Some(window) = crate::window() else { return };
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
    // ---- Policies, Groups & Skills callbacks
    bridge.bind_refresh_policies(|| {
        if let Some(window) = crate::window() {
            run_refresh_policies(&window);
        }
    });

    bridge.bind_create_group(|| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, _)) = current_client(&window) else {
            return;
        };
        let b = window.global::<OrgBridge>();
        let slug = b.get_new_group_slug().to_string();
        let name = b.get_new_group_name().to_string();
        let classification = b.get_new_group_classification().to_string();
        if slug.trim().is_empty() || name.trim().is_empty() {
            // i18n: New group form, missing name or slug.
            set_error(&window, tr!("Enter a group slug and a group name."));
            return;
        }
        set_busy(&window, true);
        runtime.spawn(async move {
            let res = client.create_group(&slug, &name, &classification).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                match res {
                    Ok(g) => {
                        let b = window.global::<OrgBridge>();
                        b.set_new_group_slug(SharedString::new());
                        b.set_new_group_name(SharedString::new());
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
                        set_status(&window, if classification.is_empty() {
                            message
                        } else {
                            format!("{message} {classification}")
                        });
                        run_refresh_policies(&window);
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    bridge.bind_add_group_member(|| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, _)) = current_client(&window) else {
            return;
        };
        let b = window.global::<OrgBridge>();
        let slug = b.get_member_group_slug().to_string();
        let user_id = b.get_member_user_id().to_string();
        let is_admin = b.get_member_is_admin();
        if slug.trim().is_empty() || user_id.trim().is_empty() {
            // i18n: Group membership form, missing group or member.
            set_error(&window, tr!("Enter a group slug and a user ID."));
            return;
        }
        set_busy(&window, true);
        runtime.spawn(async move {
            let res = client.add_group_member(&slug, &user_id, is_admin).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                match res {
                    Ok(()) => {
                        // i18n: New group membership confirmation.
                        set_status(&window, tr!("Added member to group {}.", slug));
                        run_refresh_policies(&window);
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    bridge.bind_save_policy(|| {
        let Some(window) = crate::window() else { return };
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
        let mut rules = Vec::new();
        if !rule_id.trim().is_empty() && !rule_text.trim().is_empty() {
            rules.push(OrgPolicyRule {
                id: rule_id.trim().to_owned(),
                text: rule_text.trim().to_owned(),
                enforcement: enforcement.trim().to_owned(),
                group_slug: None,
            });
        }
        if target == "group" && group_slug.trim().is_empty() {
            // i18n: A group policy needs a group identifier.
            set_error(&window, tr!("Enter the group slug for this policy."));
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
                let Some(window) = crate::window() else { return };
                if generation != super::console::epoch() { return; }
                window.global::<crate::OrgCompliance>().set_editor_saving(false);
                match res {
                    Ok(rev) => {
                        if target == "org" {
                            window.global::<OrgBridge>().set_policy_stt_edited(false);
                        }
                        // i18n: Confirmation with the saved revision number.
                        set_status(&window, tr!("Policy saved (revision {}).", rev));
                        run_refresh_policies(&window);
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    bridge.bind_publish_skill(|| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, _)) = current_client(&window) else {
            return;
        };
        let b = window.global::<OrgBridge>();
        let name = b.get_skill_name().to_string();
        let version = b.get_skill_version().to_string();
        let scope = b.get_skill_scope().to_string();
        let content = b.get_skill_content().to_string();
        if name.trim().is_empty() || version.trim().is_empty() || content.trim().is_empty() {
            // i18n: Skill form, missing required fields.
            set_error(&window, tr!("Enter the skill name, version, and content."));
            return;
        }
        set_busy(&window, true);
        runtime.spawn(async move {
            let res = client.publish_skill(&name, &version, &scope, &content).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                match res {
                    Ok(sk) => {
                        let b = window.global::<OrgBridge>();
                        b.set_skill_name(SharedString::new());
                        b.set_skill_content(SharedString::new());
                        let title = clarp_presenter::org_governance::skill_title(&sk.name, &sk.version);
                        let message = if sk.sha256.is_empty() {
                            // i18n: Published skill name and version when no hash was returned.
                            tr!("Published {}", title)
                        } else {
                            // i18n: Published skill name and version, followed by its short hash.
                            tr!("Published {} ({})", title, short_hash(&sk.sha256))
                        };
                        set_status(&window, message);
                        run_refresh_policies(&window);
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    bridge.bind_fetch_bundle(|| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, _)) = current_client(&window) else {
            return;
        };
        let etag = STATE.with(|s| s.borrow().bundle_etag.clone());
        set_busy(&window, true);
        runtime.spawn(async move {
            let res = client.get_bundle(etag.as_deref()).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                match res {
                    Ok(OrgBundleFetch::NotModified { .. }) => {
                        // i18n: Reloading policies found no changes.
                        set_status(&window, tr!("Policies are up to date."));
                    }
                    Ok(OrgBundleFetch::Updated(bundle)) => {
                        STATE.with(|s| s.borrow_mut().bundle_etag = bundle.etag.clone());
                        apply_bundle_to_bridge(&window, &bundle);
                        set_status(
                            &window,
                            // i18n: Confirmation after loading the current policy bundle.
                            tr!("Loaded policy revision {}.", bundle.revision),
                        );
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    // ---- MCP & Approvals callbacks
    bridge.bind_refresh_mcp(|| {
        if let Some(window) = crate::window() {
            run_refresh_mcp(&window);
        }
    });

    bridge.bind_register_mcp_server(|| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, _)) = current_client(&window) else {
            return;
        };
        let b = window.global::<OrgBridge>();
        let id = b.get_mcp_id().to_string();
        let name = b.get_mcp_name().to_string();
        if id.trim().is_empty() || name.trim().is_empty() {
            set_error(&window, "Enter MCP server ID and display name.");
            return;
        }
        let mut upstream_headers = BTreeMap::new();
        let auth_hdr = b.get_mcp_auth_header().to_string();
        if !auth_hdr.trim().is_empty() {
            upstream_headers.insert("Authorization".to_owned(), auth_hdr.trim().to_owned());
        }
        let req = OrgRegisterMcpServer {
            id,
            name,
            description: String::new(),
            transport: b.get_mcp_transport().to_string(),
            url: {
                let u = b.get_mcp_url().to_string();
                (!u.trim().is_empty()).then_some(u)
            },
            command: {
                let c = b.get_mcp_command().to_string();
                (!c.trim().is_empty()).then_some(c)
            },
            args: Vec::new(),
            scope: b.get_mcp_scope().to_string(),
            policy: b.get_mcp_policy().to_string(),
            auth_mode: "none".to_owned(),
            enabled: true,
            allowed_tools: Vec::new(),
            requires_approval_tools: split_csv(&b.get_mcp_approval_tools()),
            upstream_headers,
        };
        set_busy(&window, true);
        runtime.spawn(async move {
            let res = client.register_mcp_server(&req).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                match res {
                    Ok(srv) => {
                        let b = window.global::<OrgBridge>();
                        b.set_mcp_id(SharedString::new());
                        b.set_mcp_name(SharedString::new());
                        b.set_mcp_auth_header(SharedString::new());
                        set_status(&window, format!("Registered MCP server {}.", srv.name));
                        run_refresh_mcp(&window);
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    bridge.bind_test_mcp_gateway(|| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, _)) = current_client(&window) else {
            return;
        };
        let b = window.global::<OrgBridge>();
        let server_id = b.get_mcp_test_server_id().to_string();
        let tool = b.get_mcp_test_tool_name().to_string();
        if server_id.trim().is_empty() {
            set_error(&window, "Enter a registered MCP Server ID.");
            return;
        }
        let (method, params): (&'static str, Value) = if tool.trim().is_empty() {
            ("tools/list", json!({}))
        } else {
            ("tools/call", json!({ "name": tool.trim(), "arguments": {} }))
        };
        set_busy(&window, true);
        runtime.spawn(async move {
            let res = client.call_mcp_gateway(&server_id, method, params, None).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
                match res {
                    Ok(val) => {
                        let pretty = serde_json::to_string_pretty(&val).unwrap_or_default();
                        window
                            .global::<OrgBridge>()
                            .set_mcp_test_result(pretty.into());
                        set_status(&window, "MCP gateway call completed.");
                        run_refresh_mcp(&window);
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    bridge.bind_resolve_approval(|approval_id, approved| {
        let Some(window) = crate::window() else { return };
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
                let Some(window) = crate::window() else { return };
                match res {
                    Ok(card) => {
                        set_status(
                            &window,
                            format!("Approval {} marked {}.", card.approval_id, card.status),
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
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, _)) = current_client(&window) else {
            return;
        };
        set_busy(&window, true);
        runtime.spawn(async move {
            let res = client.verify_audit().await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else { return };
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
