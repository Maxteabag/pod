//! Organization editor data belongs to a verified session. Keep it separate
//! from the config borrow held during sign-in, sign-out and server changes.
use super::*;
use crate::OrgCompliance;
use clarp_core::org_client::{OrgManagedHost, OrgMcpServer, OrgSkill};
use std::cell::{Cell, RefCell};

#[derive(Default)]
pub(in crate::org_view) struct Editors {
    pub gov_skills: Vec<OrgSkill>,
    pub gov_mcp_servers: Vec<OrgMcpServer>,
    pub routing_profiles: Vec<RoutingProfile>,
    pub managed_hosts: Vec<OrgManagedHost>,
    pub policy: Option<super::super::policy_editor::Editing>,
}

thread_local! {
    pub(in crate::org_view) static EDITORS: RefCell<Editors> = RefCell::new(Editors::default());
    static NEXT: Cell<u64> = const { Cell::new(0) };
    static READING: Cell<Option<u64>> = const { Cell::new(None) };
}

pub(in crate::org_view) fn restricted(tab: &str) -> bool {
    matches!(tab, "skills" | "mcp" | "routing" | "managed-hosts")
}

pub(in crate::org_view) fn allowed(w: &AppWindow, tab: &str) -> bool {
    let gov = w.global::<OrgGovBridge>();
    match tab {
        "managed-hosts" => gov.get_is_org_admin(),
        "skills" | "mcp" | "routing" => gov.get_is_governance_admin(),
        _ => true,
    }
}

pub(in crate::org_view) fn invalidate_read(w: &AppWindow) {
    if READING.take().is_some() {
        w.global::<OrgBridge>().set_busy(false);
    }
}

/// A late callback must never overwrite a newer load, a different group
/// editor or a setting reconciled by a completed remediation.
pub(in crate::org_view) struct Read {
    number: u64,
    tab: &'static str,
    epoch: u64,
}

impl Read {
    pub fn start(w: &AppWindow, tab: &'static str) -> Option<Self> {
        if w.global::<OrgBridge>().get_active_tab() != tab
            || !allowed(w, tab)
            || w.global::<OrgCompliance>().get_protected_tab() == tab
        {
            return None;
        }
        let number = NEXT.get().wrapping_add(1);
        NEXT.set(number);
        READING.set(Some(number));
        set_busy(w, true);
        Some(Self {
            number,
            tab,
            epoch: super::super::console::epoch(),
        })
    }

    pub fn finish(self) -> Option<AppWindow> {
        if self.epoch != super::super::console::epoch() || READING.get() != Some(self.number) {
            return None;
        }
        let w = crate::window()?;
        READING.set(None);
        let b = w.global::<OrgBridge>();
        if b.get_active_tab() != self.tab
            || !allowed(&w, self.tab)
            || w.global::<OrgCompliance>().get_protected_tab() == self.tab
        {
            b.set_busy(false);
            return None;
        }
        Some(w)
    }
}

pub(in crate::org_view) fn replace_servers(w: &AppWindow, servers: Vec<OrgMcpServer>) {
    EDITORS.with_borrow_mut(|editors| editors.gov_mcp_servers = servers);
    sync_mcp_model(w);
}

pub(in crate::org_view) fn clear(w: &AppWindow) {
    invalidate_read(w);
    EDITORS.replace(Editors::default());
    let g = w.global::<OrgGovBridge>();
    g.set_is_org_admin(false);
    g.set_is_governance_admin(false);
    super::super::groups::clear(w);
    g.set_confirming("".into());
    g.set_gov_skills(Default::default());
    g.set_gov_mcp_servers(Default::default());
    g.set_managed_hosts(Default::default());
    g.set_routing_profiles(Default::default());
    g.set_skills_scope_filter("all".into());
    g.set_skills_search("".into());
    g.set_mcp_scope_filter("all".into());
    g.set_mcp_search("".into());
    g.invoke_clear_skill_form();
    g.invoke_clear_mcp_form();
    g.set_mh_name("".into());
    g.set_mh_url("".into());
    g.set_host_form(false);
    g.set_mh_user_id("".into());
    g.set_mh_user_query("".into());
    g.set_mh_group_slug("".into());
    g.set_mh_token("".into());
    g.set_routing_loaded(false);
    g.set_routing_scope("org".into());
    g.set_routing_group_slug("".into());
    g.set_routing_gateway_url("".into());
    g.set_routing_dlp_fallback("pod-private".into());
    g.set_routing_managed_mode(false);
    g.set_routing_allow_raw_models(false);
    g.set_profile_form(false);
    g.set_prof_id("".into());
    g.set_prof_label("".into());
    g.set_prof_description("".into());
    g.set_prof_upstream("".into());
    g.set_prof_default(false);
    g.set_prof_local_only(false);
    let b = w.global::<OrgBridge>();
    let ui = w.global::<OrgCompliance>();
    ui.set_editor_saving(false);
    ui.set_editor_etag("".into());
    b.set_approvals(Default::default());
    b.set_bundle_revision("".into());
    b.set_policy_form(false);
    super::super::policy_editor::forget(w);
    b.set_group_form(false);
    b.set_new_group_name("".into());
    b.set_new_group_classification("internal".into());
    b.set_member_is_admin(false);
    b.set_member_group_slug("".into());
    b.set_member_user_id("".into());
    b.set_member_query("".into());
    b.set_policy_target("org".into());
    b.set_policy_group_slug("".into());
    b.set_policy_classification("internal".into());
    b.set_policy_denied_tools("".into());
    b.set_policy_denied_domains("".into());
    b.set_policy_rule_text("".into());
    b.set_policy_rule_enforcement("deny".into());
    b.set_policy_require_local_stt(false);
    b.set_policy_stt_known(false);
    b.set_policy_stt_edited(false);
    b.set_group_policy_require_local_stt(false);
}

/// Closes the server form and leaves nothing of it for the next one.
pub(super) fn clear_mcp_form(w: &AppWindow) {
    let g = w.global::<OrgGovBridge>();
    g.set_mcp_form(false);
    g.set_mcp_edit_id(SharedString::new());
    g.set_mcp_name(SharedString::new());
    g.set_mcp_description(SharedString::new());
    g.set_mcp_transport("streamable_http".into());
    g.set_mcp_url(SharedString::new());
    g.set_mcp_command(SharedString::new());
    g.set_mcp_scope(super::super::groups::first_scope(w));
    g.set_mcp_policy("approved".into());
    g.set_mcp_auth_mode("obo_entra".into());
    g.set_mcp_enabled(true);
    g.set_mcp_allowed_tools(SharedString::new());
    g.set_mcp_approval_tools(SharedString::new());
    g.set_mcp_auth_header(SharedString::new());
    g.set_mcp_remove_headers(false);
}
