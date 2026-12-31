//! Sample organization data for the gallery, put on the pages as the server's answers are.
use slint::ComponentHandle;

use crate::{AppWindow, OrgBridge};

pub(crate) fn gallery_activity(w: &AppWindow, entries: Vec<clarp_core::org_client::OrgAuditEntry>) {
    let org = w.global::<OrgBridge>();
    super::super::enterprise_gov::sync_governance_roles(w, &org.get_user_role(), &[]);
    super::super::governance::sync_activity(w, entries);
    org.set_active_tab("audit".into());
}

pub(crate) fn gallery_activity_result(w: &AppWindow, ok: bool, checked: i64) {
    let org = w.global::<OrgBridge>();
    let label = super::super::governance::activity_result(ok, checked);
    org.set_status_message(if ok { label.as_str() } else { "" }.into());
    org.set_error_message(if ok { "" } else { label.as_str() }.into());
}

/// Members of the sample directory, as a page would have read them.
pub(crate) fn gallery_people(w: &AppWindow, users: Vec<clarp_core::org_client::OrgUserProfile>) {
    super::super::governance::sync_directory(w, users);
}

/// Sample groups the signed-in owner may set rules for: slug and name.
pub(crate) fn gallery_groups(w: &AppWindow, groups: &[(&str, &str)]) {
    super::super::enterprise_gov::sync_governance_roles(w, &w.global::<OrgBridge>().get_user_role(), &[]);
    super::super::groups::set_directory(
        w,
        &clarp_net::org_console::GroupDirectory {
            slugs: groups.iter().map(|(slug, _)| (*slug).to_owned()).collect(),
            names: groups
                .iter()
                .map(|(slug, name)| ((*slug).to_owned(), (*name).to_owned()))
                .collect(),
            etag: None,
        },
    );
}

pub(crate) fn gallery_bundle(w: &AppWindow, bundle: &clarp_core::org_client::OrgSignedBundle) {
    super::super::apply_bundle_to_bridge(w, bundle);
}

pub(crate) fn gallery_redactions(w: &AppWindow, count: usize, fields: &[String]) {
    super::super::agents::show_redactions(&w.global::<OrgBridge>(), count, fields);
}

pub(crate) fn gallery_agents(
    w: &AppWindow,
    agents: Vec<clarp_core::org_client::OrgSharedAgent>,
    selected: &str,
    turns: Vec<clarp_core::org_client::OrgAgentTurnResult>,
) {
    super::super::STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.agents = agents;
        state.selected_agent_id = selected.to_owned();
        state.agent_turns = turns;
    });
    super::super::agents::sync_agents_model(w);
    super::super::agents::sync_agent_turns_model(w);
    w.global::<OrgBridge>().set_active_tab("agents".into());
}

pub(crate) fn gallery_artifact_filter(w: &AppWindow) -> String {
    super::super::artifacts::filter_scope(&w.global::<OrgBridge>())
}

pub(crate) fn gallery_publications(
    w: &AppWindow,
    rows: Vec<clarp_core::org_client::OrgArtifactSummary>,
    selected: Option<clarp_core::org_client::OrgArtifactDetail>,
) {
    super::super::STATE.with(|state| state.borrow_mut().artifacts = rows);
    let b = w.global::<OrgBridge>();
    if let Some(detail) = selected {
        super::super::artifacts::show_detail(w, detail);
    } else {
        super::super::STATE.with(|state| state.borrow_mut().selected_artifact = None);
        b.set_selected_artifact_id("".into());
        b.set_selected_artifact_title("".into());
        b.set_selected_artifact_meta("".into());
        b.set_selected_artifact_content("".into());
        super::super::media::show(w, None);
        super::super::artifacts::sync_list(w);
    }
    b.set_active_tab("artifacts".into());
}

pub(crate) fn gallery_rooms(
    w: &AppWindow,
    rooms: Vec<clarp_core::org_client::OrgRoomSummary>,
    selected: &str,
    messages: Vec<clarp_core::org_client::OrgRoomMessage>,
) {
    super::super::STATE.with(|state| {
        let mut state = state.borrow_mut();
        assert!(state.room_stream.is_none());
        state.rooms = rooms;
        state.selected_room_id = selected.to_owned();
        state.room_messages = messages;
    });
    super::super::rooms::sync_rooms_model(w);
    super::super::rooms::sync_room_messages_model(w);
    w.global::<OrgBridge>().set_active_tab("rooms".into());
}

pub(crate) fn gallery_hosts(w: &AppWindow, hosts: &[clarp_core::org_client::OrgManagedHost]) {
    let org = w.global::<OrgBridge>();
    super::super::enterprise_gov::sync_governance_roles(w, &org.get_user_role(), &[]);
    super::super::enterprise_gov::replace_hosts(w, hosts.to_vec());
    org.set_active_tab("managed-hosts".into());
}

pub(crate) fn gallery_routing(w: &AppWindow) {
    let org = w.global::<OrgBridge>();
    super::super::enterprise_gov::sync_governance_roles(w, &org.get_user_role(), &[]);
    org.set_active_tab("routing".into());
}

pub(crate) fn gallery_servers(w: &AppWindow, servers: Vec<clarp_core::org_client::OrgMcpServer>) {
    let org = w.global::<OrgBridge>();
    super::super::enterprise_gov::sync_governance_roles(w, &org.get_user_role(), &[]);
    super::super::enterprise_gov::replace_servers(w, servers);
    org.set_active_tab("mcp".into());
}

pub(crate) fn gallery_skills(w: &AppWindow, skills: Vec<clarp_core::org_client::OrgSkill>) {
    super::super::enterprise_gov::gallery_skills(w, skills);
}
