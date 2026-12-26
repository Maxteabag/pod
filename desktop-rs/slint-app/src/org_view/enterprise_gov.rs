//! Enterprise Governance Console callbacks for `OrgGovBridge`:
//! - Org & Group Skills CRUD (`GET/POST/PUT/DELETE /v1/skills`)
//! - Org & Group MCP Servers CRUD (`GET/POST/PUT/DELETE /v1/mcp/servers`)
//! - Org & Group Model Routing (`GET/PUT /v1/routing/org`, `/v1/groups/{slug}/routing`)
//! - Managed Hosts Admin Registry (`GET/POST/DELETE /v1/managed-hosts`)

use crate::control::bindings::*;

use clarp_core::host_mode::RoutingProfile;
use clarp_core::tr;
use clarp_core::org_client::{
    OrgCreateManagedHost, OrgRegisterMcpServer, OrgRoutingPolicy, OrgUpsertSkill, replaced_headers,
};
use clarp_presenter::org_governance as gov_presenter;
use slint::{ComponentHandle, Model, SharedString};

use crate::{
    AppWindow, OrgApprovalItem, OrgBridge, OrgGovBridge, OrgGovMcpItem, OrgGovSkillItem,
    OrgManagedHostItem, OrgRoutingBasics, OrgRoutingProfileItem, model_sync,
};

use super::{ask_sign_in, current_client, set_busy, set_error, set_status, split_csv};

mod session;
pub(super) use session::{
    EDITORS, Read, allowed, clear, invalidate_read, replace_servers, restricted,
};

/// The general busy indicator can change when another tab loads. Keep
/// this write visible to remediation until its own response arrives.
pub(super) fn editor_client(w: &AppWindow, client: super::OrgHttpClient) -> super::OrgHttpClient {
    let ui = w.global::<crate::OrgCompliance>();
    ui.set_editor_saving(true);
    client.for_editor(&ui.get_editor_etag())
}

pub(super) fn sync_governance_roles(window: &AppWindow, role: &str, admin_groups: &[String]) {
    let gov = window.global::<OrgGovBridge>();
    gov.set_is_org_admin(gov_presenter::is_org_admin(role));
    gov.set_is_governance_admin(gov_presenter::is_governance_admin(role, admin_groups));
}

#[cfg(feature = "e2e")]
pub(super) fn gallery_skills(w: &AppWindow, skills: Vec<clarp_core::org_client::OrgSkill>) {
    let org = w.global::<OrgBridge>();
    sync_governance_roles(w, &org.get_user_role(), &[]);
    EDITORS.with_borrow_mut(|editors| editors.gov_skills = skills);
    sync_skills_model(w);
    org.set_active_tab("skills".into());
}

/// Draws the rows again after a group or a member got its name.
pub(super) fn sync_names(w: &AppWindow) {
    sync_skills_model(w);
    sync_mcp_model(w);
    let hosts = EDITORS.with_borrow(|editors| editors.managed_hosts.clone());
    sync_managed_hosts(w, &hosts);
}

pub(super) fn replace_hosts(w: &AppWindow, hosts: Vec<clarp_core::org_client::OrgManagedHost>) {
    sync_managed_hosts(w, &hosts);
    EDITORS.with_borrow_mut(|editors| editors.managed_hosts = hosts);
}

pub(super) fn sync_skills_model(window: &AppWindow) {
    let gov = window.global::<OrgGovBridge>();
    let names = super::groups::directory(window);
    let rows: Vec<OrgGovSkillItem> = EDITORS.with(|s| {
        gov_presenter::project_governance_skills(&s.borrow().gov_skills, &gov.get_skills_scope_filter(), &gov.get_skills_search(),
            &names,)
            .into_iter()
            .map(|sk| OrgGovSkillItem {
                id: sk.id.into(),
                title: sk.title.into(),
                used_by: sk.used_by.into(),
                exception: sk.exception.into(),
                version: sk.version.into(),
                description: sk.description.into(),
                delete_question: sk.delete_question.into(),
            })
            .collect()
    });
    model_sync::sync_model_rc(&gov.get_gov_skills(), rows, |m| gov.set_gov_skills(m));
}

pub(super) fn sync_mcp_model(window: &AppWindow) {
    let gov = window.global::<OrgGovBridge>();
    let names = super::groups::directory(window);
    let rows: Vec<OrgGovMcpItem> = EDITORS.with(|s| {
        gov_presenter::project_governance_mcp_servers(&s.borrow().gov_mcp_servers, &gov.get_mcp_scope_filter(), &gov.get_mcp_search(),
            &names,)
            .into_iter()
            .map(|srv| OrgGovMcpItem {
                id: srv.id.into(),
                title: srv.title.into(),
            used_by: srv.used_by.into(),
            exception: srv.exception.into(),
                description: srv.description.into(),
                url: srv.url.into(),
                command: srv.command.into(),
                sign_in: srv.sign_in.into(),
                allowed_tools: srv.allowed_tools.into(),
                approval_tools: srv.approval_tools.into(),
            delete_question: srv.delete_question.into(),
            })
            .collect()
    });
    model_sync::sync_model_rc(&gov.get_gov_mcp_servers(), rows, |m| {
        gov.set_gov_mcp_servers(m)
    });
}

fn sync_routing_profiles_model(window: &AppWindow) {
    let gov = window.global::<OrgGovBridge>();
    let rows: Vec<OrgRoutingProfileItem> = EDITORS.with(|s| {
        gov_presenter::project_routing_profiles(&s.borrow().routing_profiles)
            .into_iter()
            .map(|p| OrgRoutingProfileItem {
                title: p.title.into(),
                id: p.id.into(),
                label: p.label.into(),
                description: p.description.into(),
                upstream_model: p.upstream_model.into(),
                is_default: p.is_default,
                local_only: p.local_only,
            })
            .collect()
    });
    model_sync::sync_model_rc(&gov.get_routing_profiles(), rows, |m| {
        gov.set_routing_profiles(m)
    });
}

/// The form now shows what the server has: there is nothing to save.
fn routing_saved(gov: &OrgGovBridge<'_>) {
    gov.set_routing_saved(OrgRoutingBasics {
        managed: gov.get_routing_managed_mode(),
        raw: gov.get_routing_allow_raw_models(),
        gateway: gov.get_routing_gateway_url(),
        fallback: gov.get_routing_dlp_fallback(),
    });
    gov.set_routing_profiles_edited(false);
}

/// Whether the row's question was answered for this very item. The question
/// is taken down either way, so a second click cannot delete again.
fn confirmed(window: &AppWindow, kind: &str, id: &str) -> bool {
    let gov = window.global::<OrgGovBridge>();
    let asked = gov.get_confirming() == format!("{kind}:{id}").as_str();
    gov.set_confirming(SharedString::new());
    asked
}

// ---- Async refreshes

/// The organization's skills by ID, once its Skills page was read.
pub(super) fn skill_names() -> Vec<(String, String)> {
    EDITORS.with_borrow(|s| {
        s.gov_skills
            .iter()
            .map(|k| (k.id.clone(), k.name.clone()))
            .collect()
    })
}

pub(super) fn run_refresh_gov_skills(window: &AppWindow) {
    let Some((runtime, client, cfg)) = current_client(window) else { return };
    if !cfg.has_session() {
        // i18n: Organization > Skills, shown with a Sign in button
        ask_sign_in(window, tr!("Sign in to see your organization’s skills."));
        return;
    }
    super::groups::load(window);
    let Some(read) = Read::start(window, "skills") else { return };
    runtime.spawn(async move {
        let res = client.list_skills_scoped(None).await;
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = read.finish() else { return };
            match res {
                Ok(skills) => {
                    EDITORS.with(|s| s.borrow_mut().gov_skills = skills);
                    sync_skills_model(&window);
                    set_busy(&window, false);
                }
                Err(err) => set_error(&window, err),
            }
        });
    });
}

pub(super) fn run_refresh_gov_mcp(window: &AppWindow) {
    let Some((runtime, client, cfg)) = current_client(window) else { return };
    if !cfg.has_session() {
        // i18n: Organization > MCP servers, shown with a Sign in button
        ask_sign_in(window, tr!("Sign in to see your organization’s MCP servers."));
        return;
    }
    super::groups::load(window);
    let Some(read) = Read::start(window, "mcp") else { return };
    runtime.spawn(async move {
        let servers_res = client.list_mcp_servers_scoped(None).await;
        let approvals_res = client.list_approvals().await;
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = read.finish() else { return };
            match servers_res {
                Ok(servers) => {
                    replace_servers(&window, servers);
                }
                Err(err) => {
                    set_error(&window, err);
                    return;
                }
            }
            let approvals = match approvals_res {
                Ok(approvals) => approvals,
                Err(err) => return set_error(&window, err),
            };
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
            set_busy(&window, false);
        });
    });
}

pub(super) fn run_load_routing(window: &AppWindow) {
    let Some((runtime, client, cfg)) = current_client(window) else { return };
    if !cfg.has_session() {
        // i18n: Organization > Model routing, shown with a Sign in button
        ask_sign_in(window, tr!("Sign in to change the rules."));
        return;
    }
    super::groups::load(window);
    let gov = window.global::<OrgGovBridge>();
    let scope = gov.get_routing_scope().to_string();
    let group_slug = gov.get_routing_group_slug().to_string();
    if scope == "group" && group_slug.trim().is_empty() {
        set_error(window, tr!("Choose the group these rules apply to."));
        return;
    }
    let Some(read) = Read::start(window, "routing") else { return };
    runtime.spawn(async move {
        let res = if scope == "group" {
            client.get_group_routing(&group_slug).await
        } else {
            client.get_org_routing().await
        };
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = read.finish() else { return };
            let gov = window.global::<OrgGovBridge>();
            if gov.get_routing_scope() != scope.as_str()
                || (scope == "group" && gov.get_routing_group_slug() != group_slug.as_str())
            {
                window.global::<OrgBridge>().set_busy(false);
                return;
            }
            match res {
                Ok(policy) => {
                    gov.set_routing_managed_mode(policy.managed_mode);
                    gov.set_routing_gateway_url(policy.gateway_url.into());
                    gov.set_routing_allow_raw_models(policy.allow_raw_models);
                    gov.set_routing_dlp_fallback(
                        policy.dlp_fallback_profile.unwrap_or_default().into(),
                    );
                    let profiles = if policy.profiles.is_empty() {
                        gov_presenter::default_routing_profiles()
                    } else {
                        policy.profiles
                    };
                    EDITORS.with(|s| s.borrow_mut().routing_profiles = profiles);
                    sync_routing_profiles_model(&window);
                    routing_saved(&gov);
                    gov.set_routing_loaded(true);
                    set_busy(&window, false);
                }
                Err(err) => set_error(&window, err),
            }
        });
    });
}

fn sync_managed_hosts(window: &AppWindow, hosts: &[clarp_core::org_client::OrgManagedHost]) {
    let gov = window.global::<OrgGovBridge>();
    let clock = if crate::look::clock_key().0 {
        clarp_core::i18n::format::Clock::H24
    } else {
        clarp_core::i18n::format::Clock::H12
    };
    let rows: Vec<OrgManagedHostItem> = gov_presenter::project_managed_hosts(hosts, clock, &super::groups::directory(window))
        .into_iter()
        .map(|h| OrgManagedHostItem {
            id: h.id.into(),
            host_name: h.host_name.into(),
            host_url: h.host_url.into(),
            used_by: h.used_by.into(),
            host_mode: h.host_mode.into(),
            date_label: h.date_label.into(),
            date: h.date.into(),
            delete_question: h.delete_question.into(),
        })
        .collect();
    model_sync::sync_model_rc(&gov.get_managed_hosts(), rows, |m| {
        gov.set_managed_hosts(m)
    });
}

pub(super) fn run_refresh_managed_hosts(window: &AppWindow) {
    let Some((runtime, client, cfg)) = current_client(window) else { return };
    if !cfg.has_session() {
        // i18n: Organization > Managed computers, shown with a Sign in button
        ask_sign_in(window, tr!("Sign in to see managed computers."));
        return;
    }
    super::groups::load(window);
    let Some(read) = Read::start(window, "managed-hosts") else { return };
    // The rows and the form name members, so the directory comes along once.
    let unnamed = window
        .global::<OrgBridge>()
        .get_directory_users()
        .row_count()
        == 0;
    runtime.spawn(async move {
        let res = client.console_managed_hosts().await;
        let users = if unnamed {
            client.list_users().await.unwrap_or_default()
        } else {
            Vec::new()
        };
        let _ = slint::invoke_from_event_loop(move || {
            let Some(window) = read.finish() else { return };
            match res {
                Ok(hosts) => {
                    if !users.is_empty() {
                        super::governance::sync_directory(&window, users);
                    }
                    replace_hosts(&window, hosts);
                    set_busy(&window, false);
                }
                Err(clarp_net::org_console::Failure::Denied) => super::console::denied(&window),
                // i18n: Organization > Managed computers, the list could not be read; the Refresh button is beside it
                Err(_) => set_error(&window, tr!("Could not load the managed computers. Refresh to try again.")),
            }
        });
    });
}

// ---- Callback wiring

pub(super) fn wire(gov: &OrgGovBridge<'_>) {
    // ---- Skills Governance
    gov.bind_filter_gov_skills(|| {
        if let Some(w) = crate::window() {
            sync_skills_model(&w);
        }
    });
    gov.bind_edit_gov_skill(|id| {
        let Some(window) = crate::window() else { return };
        let target = id.to_string();
        let found = EDITORS.with(|s| {
            s.borrow()
                .gov_skills
                .iter()
                .find(|sk| sk.id == target || sk.name == target)
                .cloned()
        });
        if let Some(sk) = found {
            let g = window.global::<OrgGovBridge>();
            g.set_skill_edit_id(if sk.id.is_empty() { sk.name.clone() } else { sk.id }.into());
            g.set_skill_name(sk.name.into());
            g.set_skill_description(sk.description.into());
            g.set_skill_version(sk.version.into());
            g.set_skill_scope(sk.scope.into());
            g.set_skill_policy(sk.policy.into());
            g.set_skill_enabled(sk.enabled);
            g.set_skill_content(sk.content.into());
            g.set_skill_form(true);
        }
    });
    gov.bind_clear_skill_form(|| {
        if let Some(window) = crate::window() {
            let g = window.global::<OrgGovBridge>();
            g.set_skill_form(false);
            g.set_skill_edit_id(SharedString::new());
            g.set_skill_name(SharedString::new());
            g.set_skill_description(SharedString::new());
            g.set_skill_version("1.0.0".into());
            g.set_skill_scope(super::groups::first_scope(&window));
            g.set_skill_policy("approved".into());
            g.set_skill_enabled(true);
            g.set_skill_content(SharedString::new());
        }
    });
    gov.bind_save_gov_skill(|| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, _)) = current_client(&window) else { return };
        let g = window.global::<OrgGovBridge>();
        let edit_id = g.get_skill_edit_id().to_string();
        let req = OrgUpsertSkill {
            id: (!edit_id.trim().is_empty()).then_some(edit_id),
            name: g.get_skill_name().to_string(),
            description: g.get_skill_description().to_string(),
            version: g.get_skill_version().to_string(),
            scope: g.get_skill_scope().to_string(),
            policy: g.get_skill_policy().to_string(),
            enabled: g.get_skill_enabled(),
            content: g.get_skill_content().to_string(),
        };
        if req.name.trim().is_empty() || req.version.trim().is_empty() || req.content.trim().is_empty() {
            set_error(&window, tr!("Enter a skill name, version and Markdown content."));
            return;
        }
        set_busy(&window, true);
        let generation = super::console::epoch();
        runtime.spawn(async move {
            let res = client.upsert_skill(&req).await;
            let _ = slint::invoke_from_event_loop(move || {
                if generation != super::console::epoch() { return; }
                let Some(window) = crate::window() else { return };
                match res {
                    Ok(sk) => {
                        window.global::<OrgGovBridge>().invoke_clear_skill_form();
                        // i18n: Organization > Skills, after saving; {} is the skill's name
                        set_status(&window, tr!("Saved {}.", sk.name));
                        run_refresh_gov_skills(&window);
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });
    gov.bind_delete_gov_skill(|id| {
        let Some(window) = crate::window() else { return };
        if !confirmed(&window, "skill", &id) {
            return;
        }
        let Some((runtime, client, _)) = current_client(&window) else { return };
        let skill_id = id.to_string();
        set_busy(&window, true);
        let generation = super::console::epoch();
        runtime.spawn(async move {
            let res = client.delete_skill(&skill_id).await;
            let _ = slint::invoke_from_event_loop(move || {
                if generation != super::console::epoch() { return; }
                let Some(window) = crate::window() else { return };
                match res {
                    Ok(()) => {
                        set_status(&window, {
                            // i18n: Organization > Skills, after deleting one
                            tr!("Skill deleted.")
                        });
                        run_refresh_gov_skills(&window);
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    // ---- MCP Servers Governance
    gov.bind_filter_gov_mcp(|| {
        if let Some(w) = crate::window() {
            sync_mcp_model(&w);
        }
    });
    gov.bind_edit_gov_mcp(|id| {
        let Some(window) = crate::window() else { return };
        let target = id.to_string();
        let found = EDITORS.with(|s| {
            s.borrow()
                .gov_mcp_servers
                .iter()
                .find(|srv| srv.id == target)
                .cloned()
        });
        if let Some(srv) = found {
            let g = window.global::<OrgGovBridge>();
            g.set_mcp_edit_id(srv.id.into());
            g.set_mcp_name(srv.name.into());
            g.set_mcp_description(srv.description.into());
            g.set_mcp_transport(srv.transport.into());
            g.set_mcp_url(srv.url.unwrap_or_default().into());
            g.set_mcp_command(srv.command.unwrap_or_default().into());
            g.set_mcp_scope(srv.scope.into());
            g.set_mcp_policy(srv.policy.into());
            g.set_mcp_auth_mode(srv.auth_mode.into());
            g.set_mcp_enabled(srv.enabled);
            g.set_mcp_allowed_tools(srv.allowed_tools.join(", ").into());
            g.set_mcp_approval_tools(srv.requires_approval_tools.join(", ").into());
            g.set_mcp_auth_header(SharedString::new());
            g.set_mcp_remove_headers(false);
            g.set_mcp_form(true);
        }
    });
    gov.bind_clear_mcp_form(|| {
        if let Some(window) = crate::window() {
            session::clear_mcp_form(&window);
        }
    });
    gov.bind_save_gov_mcp(|| {
        let Some(window) = crate::window() else { return };
        if !allowed(&window, "mcp") || window.global::<OrgBridge>().get_busy()
            || window.global::<crate::OrgCompliance>().get_editor_saving()
            || window.global::<crate::OrgCompliance>().get_protected_tab() == "mcp"
        {
            return;
        }
        let Some((runtime, client, _)) = current_client(&window) else { return };
        let g = window.global::<OrgGovBridge>();
        let edit_id = g.get_mcp_edit_id().to_string();
        let name = g.get_mcp_name().to_string();
        if name.trim().is_empty() {
            // i18n: Organization, a new MCP server needs a name
            set_error(&window, tr!("Enter a name for the MCP server."));
            return;
        }
        // POST replaces an existing registration, so a new server never
        // gets an identifier that is already in the list.
        let id = if edit_id.is_empty() {
            EDITORS.with_borrow(|s| {
                gov_presenter::id_from_name(&name, "server", |id| s.gov_mcp_servers.iter().any(|server| server.id == id))
            })
        } else {
            edit_id.clone()
        };
        let removing = !edit_id.is_empty() && g.get_mcp_remove_headers();
        let req = OrgRegisterMcpServer {
            id: id.clone(),
            name,
            description: g.get_mcp_description().to_string(),
            transport: g.get_mcp_transport().to_string(),
            url: {
                let u = g.get_mcp_url().to_string();
                (!u.trim().is_empty()).then_some(u)
            },
            command: {
                let c = g.get_mcp_command().to_string();
                (!c.trim().is_empty()).then_some(c)
            },
            args: Vec::new(),
            scope: g.get_mcp_scope().to_string(),
            policy: g.get_mcp_policy().to_string(),
            auth_mode: g.get_mcp_auth_mode().to_string(),
            enabled: g.get_mcp_enabled(),
            allowed_tools: split_csv(&g.get_mcp_allowed_tools()),
            requires_approval_tools: split_csv(&g.get_mcp_approval_tools()),
            upstream_headers: replaced_headers(&g.get_mcp_auth_header(), removing),
        };
        set_busy(&window, true);
        let generation = super::console::epoch();
        let client = editor_client(&window, client);
        runtime.spawn(async move {
            let res = if !edit_id.trim().is_empty() {
                client.update_mcp_server(&edit_id, &req).await
            } else {
                client.register_mcp_server(&req).await
            };
            let _ = slint::invoke_from_event_loop(move || {
                if generation != super::console::epoch() { return; }
                let Some(window) = crate::window() else { return };
                window.global::<crate::OrgCompliance>().set_editor_saving(false);
                match res {
                    Ok(srv) => {
                        window.global::<OrgGovBridge>().invoke_clear_mcp_form();
                        set_status(&window, {
                            // i18n: Organization > MCP servers, after saving; {} is the server's name
                            tr!("Saved {}.", srv.name)
                        });
                        run_refresh_gov_mcp(&window);
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });
    gov.bind_delete_gov_mcp(|id| {
        let Some(window) = crate::window() else { return };
        if !confirmed(&window, "mcp", &id) {
            return;
        }
        let Some((runtime, client, _)) = current_client(&window) else { return };
        let srv_id = id.to_string();
        set_busy(&window, true);
        let generation = super::console::epoch();
        runtime.spawn(async move {
            let res = client.delete_mcp_server(&srv_id).await;
            let _ = slint::invoke_from_event_loop(move || {
                if generation != super::console::epoch() { return; }
                let Some(window) = crate::window() else { return };
                match res {
                    Ok(()) => {
                        set_status(&window, {
                            // i18n: Organization > MCP servers, after deleting one
                            tr!("MCP server deleted.")
                        });
                        run_refresh_gov_mcp(&window);
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    // ---- Model Routing
    gov.bind_choose_routing_scope(|scope| {
        if let Some(w) = crate::window() {
            super::groups::choose_routing(&w, &scope);
            run_load_routing(&w);
        }
    });
    gov.bind_reset_default_profiles(|| {
        if let Some(window) = crate::window() {
            EDITORS.with(|s| {
                s.borrow_mut().routing_profiles = gov_presenter::default_routing_profiles();
            });
            sync_routing_profiles_model(&window);
            window.global::<OrgGovBridge>().set_routing_profiles_edited(true);
        }
    });
    gov.bind_edit_routing_profile(|id| {
        let Some(window) = crate::window() else { return };
        let target = id.to_string();
        let found = EDITORS.with(|s| {
            s.borrow()
                .routing_profiles
                .iter()
                .find(|p| p.id == target)
                .cloned()
        });
        // An empty ID opens the form for a new profile.
        if found.is_some() || target.is_empty() {
            let p = found.unwrap_or_else(|| RoutingProfile {
                id: String::new(),
                label: String::new(),
                description: String::new(),
                default: false,
                local_only: false,
                upstream_model: None,
            });
            let g = window.global::<OrgGovBridge>();
            g.set_prof_id(p.id.into());
            g.set_prof_label(p.label.into());
            g.set_prof_description(p.description.into());
            g.set_prof_upstream(p.upstream_model.unwrap_or_default().into());
            g.set_prof_default(p.default);
            g.set_prof_local_only(p.local_only);
            g.set_profile_form(true);
        }
    });
    gov.bind_upsert_routing_profile(|| {
        let Some(window) = crate::window() else { return };
        let g = window.global::<OrgGovBridge>();
        let id = g.get_prof_id().trim().to_owned();
        if id.is_empty() {
            set_error(&window, tr!("Enter a profile ID."));
            return;
        }
        let label_raw = g.get_prof_label().trim().to_owned();
        let label = if label_raw.is_empty() { id.clone() } else { label_raw };
        let upstream_raw = g.get_prof_upstream().trim().to_owned();
        let next = RoutingProfile {
            id: id.clone(),
            label,
            description: g.get_prof_description().trim().to_owned(),
            default: g.get_prof_default(),
            local_only: g.get_prof_local_only(),
            upstream_model: (!upstream_raw.is_empty()).then_some(upstream_raw),
        };
        EDITORS.with(|s| {
            let mut st = s.borrow_mut();
            if next.default {
                for p in &mut st.routing_profiles {
                    p.default = false;
                }
            }
            if let Some(slot) = st.routing_profiles.iter_mut().find(|p| p.id == id) {
                *slot = next;
            } else {
                st.routing_profiles.push(next);
            }
        });
        g.set_prof_id(SharedString::new());
        g.set_prof_label(SharedString::new());
        g.set_prof_description(SharedString::new());
        g.set_prof_upstream(SharedString::new());
        g.set_prof_default(false);
        g.set_prof_local_only(false);
        g.set_profile_form(false);
        g.set_routing_profiles_edited(true);
        sync_routing_profiles_model(&window);
    });
    gov.bind_remove_routing_profile(|id| {
        if let Some(window) = crate::window() {
            let target = id.to_string();
            EDITORS.with(|s| s.borrow_mut().routing_profiles.retain(|p| p.id != target));
            sync_routing_profiles_model(&window);
            window.global::<OrgGovBridge>().set_routing_profiles_edited(true);
        }
    });
    gov.bind_save_routing(|| {
        let Some(window) = crate::window() else { return };
        if !allowed(&window, "routing") || window.global::<OrgBridge>().get_busy()
            || window.global::<crate::OrgCompliance>().get_editor_saving()
            || window.global::<crate::OrgCompliance>().get_protected_tab() == "routing"
            || !window.global::<OrgGovBridge>().get_routing_loaded()
        {
            return;
        }
        let Some((runtime, client, _)) = current_client(&window) else { return };
        let g = window.global::<OrgGovBridge>();
        let scope = g.get_routing_scope().to_string();
        let group_slug = g.get_routing_group_slug().to_string();
        if scope == "group" && group_slug.trim().is_empty() {
            set_error(&window, tr!("Choose the group these rules apply to."));
            return;
        }
        let fallback = g.get_routing_dlp_fallback().trim().to_owned();
        let profiles = EDITORS.with(|s| s.borrow().routing_profiles.clone());
        let policy = OrgRoutingPolicy {
            managed_mode: g.get_routing_managed_mode(),
            gateway_url: g.get_routing_gateway_url().trim().to_owned(),
            allow_raw_models: g.get_routing_allow_raw_models(),
            dlp_fallback_profile: (!fallback.is_empty()).then_some(fallback),
            profiles,
        };
        let Some(ticket) = Read::start(&window, "routing") else { return };
        let generation = super::console::epoch();
        let client = editor_client(&window, client);
        runtime.spawn(async move {
            let res = if scope == "group" {
                client.set_group_routing(&group_slug, &policy).await
            } else {
                client.set_org_routing(&policy).await
            };
            let _ = slint::invoke_from_event_loop(move || {
                if generation != super::console::epoch() { return; }
                let Some(window) = crate::window() else { return };
                window.global::<crate::OrgCompliance>().set_editor_saving(false);
                if ticket.finish().is_none() {
                    // Another page is open; that nothing was saved is still news.
                    if let Err(err) = res { set_error(&window, err); }
                    return;
                }
                let g = window.global::<OrgGovBridge>();
                if g.get_routing_scope() != scope.as_str()
                    || (scope == "group" && g.get_routing_group_slug() != group_slug.as_str()) {
                    window.global::<OrgBridge>().set_busy(false);
                    return;
                }
                match res {
                    Ok(saved) => {
                        EDITORS.with(|s| s.borrow_mut().routing_profiles = saved.profiles);
                        sync_routing_profiles_model(&window);
                        routing_saved(&g);
                        // i18n: Organization Model Routing, after saving
                        set_status(&window, tr!("Model routing saved."));
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });

    // ---- Managed Hosts Admin Registry
    gov.bind_create_managed_host(|| {
        let Some(window) = crate::window() else { return };
        let Some((runtime, client, _)) = current_client(&window) else { return };
        let g = window.global::<OrgGovBridge>();
        let host_name = g.get_mh_name().trim().to_owned();
        let host_url = g.get_mh_url().trim().to_owned();
        if host_name.is_empty() || host_url.is_empty() {
            set_error(&window, tr!("Enter a computer name and HTTPS URL."));
            return;
        }
        let user_id = g.get_mh_user_id().trim().to_owned();
        let group_slug = g.get_mh_group_slug().trim().to_owned();
        let token = g.get_mh_token().trim().to_owned();
        let req = OrgCreateManagedHost {
            user_id: (!user_id.is_empty()).then_some(user_id),
            group_slug: (!group_slug.is_empty()).then_some(group_slug),
            host_name,
            host_url,
            host_token: (!token.is_empty()).then_some(token),
            host_mode: "managed".to_owned(),
        };
        set_busy(&window, true);
        let generation = super::console::epoch();
        runtime.spawn(async move {
            let res = client.create_managed_host(&req).await;
            let _ = slint::invoke_from_event_loop(move || {
                if generation != super::console::epoch() { return; }
                let Some(window) = crate::window() else { return };
                match res {
                    Ok(mh) => {
                        let g = window.global::<OrgGovBridge>();
                        g.set_mh_name(SharedString::new());
                        g.set_mh_url(SharedString::new());
                        g.set_mh_user_id(SharedString::new());
                        g.set_mh_user_query(SharedString::new());
                        g.set_host_form(false);
                        g.set_mh_group_slug(SharedString::new());
                        g.set_mh_token(SharedString::new());
                        // i18n: Organization > Managed hosts, after adding one; {} is its name
                        set_status(&window, tr!("Added {}.", mh.host_name));
                        run_refresh_managed_hosts(&window);
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });
    gov.bind_delete_managed_host(|id| {
        let Some(window) = crate::window() else { return };
        if !confirmed(&window, "host", &id) {
            return;
        }
        let Some((runtime, client, _)) = current_client(&window) else { return };
        let mh_id = id.to_string();
        set_busy(&window, true);
        let generation = super::console::epoch();
        runtime.spawn(async move {
            let res = client.delete_managed_host(&mh_id).await;
            let _ = slint::invoke_from_event_loop(move || {
                if generation != super::console::epoch() { return; }
                let Some(window) = crate::window() else { return };
                match res {
                    Ok(()) => {
                        set_status(&window, {
                            // i18n: Organization > Managed hosts, after removing one
                            tr!("Computer removed.")
                        });
                        run_refresh_managed_hosts(&window);
                    }
                    Err(err) => set_error(&window, err),
                }
            });
        });
    });
}
