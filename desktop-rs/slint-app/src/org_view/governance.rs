//! Organization groups, signed policy bundles, skills, MCP registry, approvals, and audit log.

use crate::control::bindings::*;

use clarp_core::i18n::format::Clock;
use clarp_core::org_client::{Act, OrgBundleFetch};
use clarp_core::tr;
use slint::{ComponentHandle, SharedString};

use crate::{AppWindow, OrgApprovalItem, OrgAuditRow, OrgBridge, OrgDirectoryUserItem, model_sync};

use super::{
    apply_bundle_to_bridge, apply_profile_to_bridge, ask_sign_in, client_at_their_word, client_to, current_client,
    set_busy, set_error, set_status, workspace,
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
    let Some((runtime, client, cfg)) = current_client() else {
        return;
    };
    if !cfg.has_session() {
        // i18n: Organization > Policies, shown with a Sign in button
        ask_sign_in(window, tr!("Sign in to see your organization’s rules."));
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

pub(super) fn sync_approvals(window: &AppWindow, approvals: Vec<clarp_core::org_client::OrgApprovalCard>) {
    let bridge = window.global::<OrgBridge>();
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
}

/// Reads the requests again after one was answered.
fn refresh_approvals(window: &AppWindow) {
    let Some((runtime, client, _)) = current_client() else {
        return;
    };
    set_busy(window, true);
    let generation = super::console::epoch();
    runtime.spawn(async move {
        let approvals = client.list_approvals().await;
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = crate::window() else {
                return;
            };
            if generation != super::console::epoch() {
                return;
            }
            match approvals {
                Ok(approvals) => {
                    sync_approvals(&window, approvals);
                    set_busy(&window, false);
                }
                Err(err) => set_error(&window, err),
            }
        });
    });
}

/// How many events one request brings, and how many more each step back adds.
const AUDIT_PAGE: i64 = 200;
const AUDIT_MOST: i64 = 1000;

pub(super) fn sync_activity(
    window: &AppWindow,
    entries: Vec<clarp_core::org_client::OrgAuditEntry>,
) {
    super::STATE.with_borrow_mut(|s| s.audit = entries);
    show_activity(window);
}

fn show_activity(window: &AppWindow) {
    let bridge = window.global::<OrgBridge>();
    let names = super::groups::directory(window);
    let clock = if crate::look::clock_key().0 {
        Clock::H24
    } else {
        Clock::H12
    };
    let (events, more) = super::STATE.with_borrow(|s| {
        let limit = s.audit_limit.max(AUDIT_PAGE);
        (
            clarp_presenter::org::project_audit_rows(
                &s.audit,
                &names,
                bridge.get_audit_filter().as_str(),
                bridge.get_audit_query().as_str(),
                clock,
            ),
            s.audit.len() as i64 >= limit && limit < AUDIT_MOST,
        )
    });
    let rows: Vec<OrgAuditRow> = events
        .into_iter()
        .map(|e| OrgAuditRow {
            seq: e.seq.to_string().into(),
            time_label: e.time_label.into(),
            exact_time: e.exact_time.into(),
            member: e.member.into(),
            action: e.title.into(),
            event: e.action.into(),
            resource: e.resource.into(),
            outcome: e.outcome.into(),
            outcome_tone: e.tone.into(),
            hash_short: e.hash_short.into(),
        })
        .collect();
    bridge.set_audit_more(more);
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
    let Some((runtime, client, cfg)) = current_client() else {
        return;
    };
    if !cfg.has_session() {
        // i18n: Organization > Activity, shown with a Sign in button
        ask_sign_in(window, tr!("Sign in to see the activity."));
        return;
    }
    let limit = super::STATE.with_borrow(|s| s.audit_limit).max(AUDIT_PAGE);
    let nameless =
        slint::Model::row_count(&window.global::<OrgBridge>().get_directory_users()) == 0;
    let generation = super::console::epoch();
    set_busy(window, true);
    runtime.spawn(async move {
        let res = client.list_audit(0, limit).await;
        // Members who may not read the directory see the IDs instead.
        let users = if nameless {
            client.list_users().await.ok()
        } else {
            None
        };
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = crate::window() else {
                return;
            };
            if generation != super::console::epoch() {
                return;
            }
            if let Some(users) = users {
                sync_directory(&window, users);
            }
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
    // ---- Groups
    bridge.bind_create_group(|| {
        let Some(window) = crate::window() else {
            return;
        };
        let Some((runtime, client, _)) = client_to(Act::Decide) else {
            return;
        };
        let b = window.global::<OrgBridge>();
        let name = b.get_new_group_name().to_string();
        let classification = b.get_new_group_classification().to_string();
        if name.trim().is_empty() {
            // i18n: New group form, missing name.
            set_error(&window, tr!("Enter a name for the group."));
            return;
        }
        let known = super::groups::directory(&window).groups;
        let slug = clarp_presenter::org_governance::id_from_name(&name, "group", |id| known.contains_key(id));
        set_busy(&window, true);
        let workspace = workspace::mark();
        runtime.spawn(async move {
            let res = client.create_group(&slug, &name, &classification).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else {
                    return;
                };
                if workspace != workspace::mark() {
                    return;
                }
                match res {
                    Ok(g) => {
                        let b = window.global::<OrgBridge>();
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
        let b = window.global::<OrgBridge>();
        let is_admin = b.get_member_is_admin();
        let client = if is_admin { client_at_their_word() } else { client_to(Act::Decide) };
        let Some((runtime, client, _)) = client else { return };
        let slug = b.get_member_group_slug().to_string();
        let user_id = b.get_member_user_id().to_string();
        if slug.trim().is_empty() || user_id.trim().is_empty() {
            // i18n: Group membership form, no member chosen.
            set_error(&window, tr!("Choose the person to add."));
            return;
        }
        set_busy(&window, true);
        let workspace = workspace::mark();
        runtime.spawn(async move {
            let res = client.add_group_member(&slug, &user_id, is_admin).await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else {
                    return;
                };
                if workspace != workspace::mark() {
                    return;
                }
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

    // ---- Tool approvals
    bridge.bind_resolve_approval(|approval_id, approved| {
        let Some(window) = crate::window() else {
            return;
        };
        let Some((runtime, client, _)) = (if approved { client_at_their_word() } else { client_to(Act::Decide) }) else {
            return;
        };
        let note = window.global::<OrgBridge>().get_approval_note().to_string();
        let apr_id = approval_id.to_string();
        set_busy(&window, true);
        let workspace = workspace::mark();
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
                if workspace != workspace::mark() {
                    return;
                }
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
                        refresh_approvals(&window);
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

    bridge.bind_filter_audit(|| {
        if let Some(window) = crate::window() {
            show_activity(&window);
        }
    });

    bridge.bind_older_audit(|| {
        let Some(window) = crate::window() else {
            return;
        };
        super::STATE.with_borrow_mut(|s| {
            s.audit_limit = (s.audit_limit.max(AUDIT_PAGE) + AUDIT_PAGE).min(AUDIT_MOST);
        });
        run_refresh_audit(&window);
    });

    bridge.bind_verify_audit_chain(|| {
        let Some(window) = crate::window() else {
            return;
        };
        let Some((runtime, client, _)) = current_client() else {
            return;
        };
        set_busy(&window, true);
        let workspace = workspace::mark();
        runtime.spawn(async move {
            let res = client.verify_audit().await;
            let _ = slint::invoke_from_event_loop(move || {
                let Some(window) = crate::window() else {
                    return;
                };
                if workspace != workspace::mark() {
                    return;
                }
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
