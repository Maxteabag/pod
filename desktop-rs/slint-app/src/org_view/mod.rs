//! Organization surface (`org.slint`): connects to self-hosted `pod-org-host`
//! covering Tier 1/2 Auth (Bootstrap, Invites, Device Code, Runners, OIDC/PKCE,
//! SCIM 2.0), Rooms with real-time event streaming & emergency Stop/Resume,
//! Shared Org Agents with server-side DLP scrubber reports, Shared Artifacts,
//! Groups & Signed Ed25519 Policy Bundles, MCP Registry & Approval Cards, and
//! Immutable Hash-Chained Audit Log verification.


pub(crate) mod account;
mod agents;
mod artifacts;
mod auth;
pub(crate) mod cards;
pub(crate) mod commands;
pub(crate) mod calls;
pub(crate) mod computers;
mod console;
mod credentials;
#[cfg(feature = "e2e")]
pub(crate) mod check;
mod enterprise_gov;
pub(crate) mod goodbyes;
mod governance;
mod groups;
mod joining;
mod live;
mod managed_host;
mod media;
mod members;
mod oidc_callback;
mod picks;
mod pictures;
mod policy_editor;
mod renewal;
mod rooms;
mod switcher;
mod workspace;

pub(crate) use artifacts::{open_artifact, people_changed, who_reads};
pub(crate) use credentials::finish as finish_saving;
pub(crate) use live::again as listen_again;
pub(crate) use members::begin as know_members;
pub(crate) use switcher::{mark, tag_document};
pub(crate) use pictures::{document_blocks, forget_of as forget_pictures_of};
pub use managed_host::add_managed_host_from_connection;

use crate::control::bindings::*;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use clarp_core::org_client::{
    self, Act, OrgAgentTurnResult, OrgArtifactDetail, OrgArtifactSummary, OrgAuditEntry, OrgConnection,
    OrgConnections, OrgKey, OrgRoomMessage, OrgRoomSummary, OrgSharedAgent, OrgSignedBundle, OrgUserProfile,
};
use clarp_net::org::OrgHttpClient;
use clarp_presenter::org::{
    self as org_presenter, day_and_time, format_role_map, parse_role_map, short_hash, split_csv,
};
use slint::{ComponentHandle, SharedString};
use tokio::task::JoinHandle;

use crate::{App, AppWindow, OrgBridge, OrgGovBridge};
use crate::launch::protocol::Link;

use self::agents::run_refresh_agents;
use self::auth::run_check_health;
use self::enterprise_gov::{
    run_load_routing, run_refresh_gov_mcp, run_refresh_gov_skills, run_refresh_managed_hosts,
    sync_governance_roles,
};
use self::governance::{run_refresh_audit, run_refresh_policies};
use self::rooms::{run_refresh_rooms, stop_room_stream};

#[derive(Default)]
struct OrgState {
    /// Every organization this computer is connected to, one of them on screen.
    orgs: OrgConnections,
    /// `orgs` was read from the settings.
    known: bool,
    /// Those whose session is being read from the credential store, and those
    /// for which that was done.
    reading: HashSet<OrgKey>,
    looked_up: HashSet<OrgKey>,
    /// Those that have taken the member out.
    removed: HashSet<OrgKey>,
    /// Those that have ended the member's sign-in here.
    ended: HashSet<OrgKey>,
    /// A link asked for the sign-in, which starts when the session was read.
    sign_in: bool,
    /// The organization and account that everything below was read for.
    owner: (OrgKey, String),
    /// The open page was read for that account.
    loaded: bool,
    /// Rises when that is cleared: `workspace::mark`.
    workspace: u64,
    rooms: Vec<OrgRoomSummary>,
    selected_room_id: String,
    room_messages: Vec<OrgRoomMessage>,
    room_stream: Option<JoinHandle<()>>,
    /// Rises when a room is opened or left. Only its own visit's history and
    /// live messages are taken.
    visit: u64,
    /// The history of this visit has not answered yet.
    room_reading: bool,
    /// What the live connection last complained of, gone when it is back.
    stream_error: String,
    agents: Vec<OrgSharedAgent>,
    selected_agent_id: String,
    agent_turns: Vec<OrgAgentTurnResult>,
    artifacts: Vec<OrgArtifactSummary>,
    /// What that list was asked for, once it was.
    artifacts_filter: Option<artifacts::Filter>,
    /// The number of the last question for the list, and of the last answer
    /// that was taken: they overtake each other.
    artifacts_asked: u64,
    artifacts_taken: u64,
    /// Lists up to this number were asked for before the member's access to
    /// something changed.
    artifacts_outdated: u64,
    /// Artifacts that are being read again, and what happened meanwhile.
    artifacts_reading: HashMap<String, artifacts::Reading>,
    /// What the page shows of an artifact, and the one that was chosen last:
    /// the page may still wait for that.
    selected_artifact: Option<OrgArtifactDetail>,
    wanted_artifact: String,
    /// Tells what the form makes from what it made before.
    publishing: String,
    /// Newest first, as many as `audit_limit` allows.
    audit: Vec<OrgAuditEntry>,
    audit_limit: i64,
}

thread_local! {
    static STATE: RefCell<OrgState> = RefCell::new(OrgState::default());
}

fn set_busy(window: &AppWindow, busy: bool) {
    window.global::<OrgBridge>().set_busy(busy);
    if !busy {
        console::refresh_warnings(window);
    }
}

fn set_error(window: &AppWindow, msg: impl Into<String>) {
    let bridge = window.global::<OrgBridge>();
    bridge.set_busy(false);
    bridge.set_error_sign_in(false);
    bridge.set_error_message(msg.into().into());
}

/// An error that signing in solves: the banner offers it.
fn ask_sign_in(window: &AppWindow, msg: impl Into<String>) {
    set_error(window, msg);
    window.global::<OrgBridge>().set_error_sign_in(true);
}

fn set_status(window: &AppWindow, msg: impl Into<String>) {
    let bridge = window.global::<OrgBridge>();
    bridge.set_busy(false);
    bridge.set_error_message(SharedString::new());
    bridge.set_status_message(msg.into().into());
    console::refresh_warnings(window);
}



/// A client for the organization on screen. What it sends goes there, whatever
/// somebody types in the address field meanwhile.
fn current_client() -> Option<(tokio::runtime::Handle, OrgHttpClient, OrgConnection)> {
    let app = crate::app()?;
    know_connections(&app);
    let runtime = app.engine.borrow().runtime();
    let org = STATE.with_borrow(|st| st.orgs.active.clone());
    Some((runtime, crate::control::signed(&app, &org.key(), renewal::client(&org)), org))
}

/// The same where whoever acts `may` do what it is for. An agent that may not
/// gets none, and is told.
fn client_where(may: impl FnOnce(&App, &OrgKey) -> bool) -> Option<(tokio::runtime::Handle, OrgHttpClient, OrgConnection)> {
    let app = crate::app()?;
    current_client().filter(|(_, _, org)| may(&app, &org.key()))
}

/// The same for what the member can leave to their agents.
fn client_to(act: Act) -> Option<(tokio::runtime::Handle, OrgHttpClient, OrgConnection)> {
    client_where(|app, org| crate::control::may(app, org, act))
}

/// The same for what waits for the member's own word, whatever they leave to
/// their agents: another computer, a way in or more rights for somebody, and a
/// yes to what an agent asks for.
fn client_at_their_word() -> Option<(tokio::runtime::Handle, OrgHttpClient, OrgConnection)> {
    client_where(|app, org| crate::control::may_at_their_word(app, org, Act::Decide))
}

/// Whether whoever acts now may do this for the member in the organization on
/// screen.
pub(crate) fn may(act: Act) -> bool {
    client_to(act).is_some()
}

/// The same for an organization that need not be on screen.
fn client_of(key: &OrgKey) -> Option<(tokio::runtime::Handle, OrgHttpClient)> {
    let app = crate::app()?;
    let runtime = app.engine.borrow().runtime();
    let org = STATE.with_borrow(|st| st.orgs.get(key).filter(|org| org.has_session()).cloned())?;
    Some((runtime, crate::control::signed(&app, key, renewal::client(&org))))
}

/// Goes to the address in the field. The organization that was on screen keeps
/// its account and its session.
fn use_typed_address(window: &AppWindow) {
    let Some(app) = crate::app() else { return };
    know_connections(&app);
    let typed = window.global::<OrgBridge>().get_server_url();
    let went = STATE.with_borrow_mut(|st| st.orgs.go_to(&typed, app.engine.borrow_mut().settings_mut()));
    if went {
        show_connection(window);
    } else {
        show_address(window);
    }
}

/// Puts the address of the organization on screen back in the field. True when
/// something else stood there.
fn show_address(window: &AppWindow) -> bool {
    let bridge = window.global::<OrgBridge>();
    // Never suggest the local management address as an employee's team.
    let base = STATE.with_borrow(|st| org_client::normalize_org_base_url(&st.orgs.active.base_url));
    let other = bridge.get_server_url() != base.as_str();
    if other {
        bridge.set_server_url(base.into());
    }
    other
}

pub(crate) fn connector_client() -> Option<clarp_net::connectors::Client> {
    let (_, client, org) = current_client()?;
    if !org.has_session() { return None; }
    client.connectors()
}

pub(crate) fn refresh_connector_warnings(window: &AppWindow) {
    if window.global::<OrgBridge>().get_active_tab() == "connectors" {
        console::refresh_warnings(window);
    }
}

/// Puts the organization that is on screen now on the page. What only its
/// server knows, such as the member's name and rights, is asked for again.
fn show_connection(window: &AppWindow) {
    console::reset(window);
    let org = STATE.with_borrow_mut(|st| {
        st.own_workspace(window);
        st.orgs.active.clone()
    });
    let bridge = window.global::<OrgBridge>();
    // What was asked before is not taken any more.
    bridge.set_busy(false);
    bridge.set_visit(bridge.get_visit().wrapping_add(1));
    bridge.set_user_display_name("".into());
    bridge.set_user_email("".into());
    bridge.set_user_groups_label("".into());
    bridge.set_user_admin_groups_label("".into());
    bridge.set_room_form(false);
    bridge.set_audit_rows(Default::default());
    bridge.set_audit_more(false);
    bridge.set_share_form(false);
    bridge.set_directory_users(Default::default());
    bridge.set_scim_users(Default::default());
    bridge.set_created_runner_info("".into());
    bridge.set_device_flow_result("".into());
    if show_address(window) {
        bridge.set_join_address(bridge.get_server_url());
    }
    bridge.set_org_name(org.org_name.clone().into());
    bridge.set_org_id(org.org_id.clone().into());
    bridge.set_signed_in(org.has_session());
    bridge.set_user_id(org.user_id.clone().into());
    bridge.set_user_role(org.role.clone().into());
    bridge.set_device_id(org.device_id.clone().into());
    sync_governance_roles(window, "", &[]);
    if org.scim_token.is_empty() || bridge.get_scim_token().is_empty() {
        bridge.set_scim_token(org.scim_token.into());
    }
    if let Some(app) = crate::app() {
        computers::say_what_becomes_of_them(&app, window);
    }
    picks::sync_skills(window);
    switcher::sync(window);
}

fn apply_profile_to_bridge(window: &AppWindow, profile: &OrgUserProfile) {
    let bridge = window.global::<OrgBridge>();
    if !profile.active || bridge.get_user_id().as_str() != profile.id
        || bridge.get_user_role().as_str() != profile.role
    {
        console::reset(window);
        bridge.set_directory_users(Default::default());
    }
    bridge.set_user_id(profile.id.clone().into());
    bridge.set_user_display_name(profile.display_name.clone().into());
    bridge.set_user_email(profile.email.clone().into());
    bridge.set_user_role(profile.role.clone().into());
    bridge.set_user_groups_label(profile.groups.join(", ").into());
    bridge.set_user_admin_groups_label(profile.admin_groups.join(", ").into());
    if profile.active {
        sync_governance_roles(window, &profile.role, &profile.admin_groups);
    } else {
        sync_governance_roles(window, "", &[]);
    }
    groups::set_profile(window, &profile.groups, &profile.admin_groups);
    STATE.with_borrow_mut(|st| {
        st.orgs.active.user_id.clone_from(&profile.id);
        st.orgs.active.role.clone_from(&profile.role);
        st.own_workspace(window);
        console::profile(window, &st.orgs.active, profile.active);
        if let Some(app) = crate::app() {
            st.orgs.save(app.engine.borrow_mut().settings_mut());
        }
    });
    switcher::sync(window);
    live::sync(window);
}

fn apply_bundle_to_bridge(window: &AppWindow, bundle: &OrgSignedBundle) {
    let vm = org_presenter::project_bundle(bundle);
    let bridge = window.global::<OrgBridge>();
    bridge.set_bundle_revision(vm.revision.into());
    bridge.set_bundle_classification(vm.classification.into());
    bridge.set_bundle_local_stt(vm.local_stt);
    bridge.set_bundle_tools(vm.tools.into());
    bridge.set_bundle_domains(vm.domains.into());
    let rules: Vec<SharedString> =vm.rules.into_iter().map(Into::into).collect();
    bridge.set_bundle_rules(slint::ModelRc::new(slint::VecModel::from(rules)));
}


/// Wires all `OrgBridge` callbacks once at startup.
pub fn wire(window: &AppWindow) {
    let bridge = window.global::<OrgBridge>();
    bridge.bind_connector_action(|key| crate::connectors::org_action(&key));
    bridge.bind_link_clicked(|url| crate::open_link(&url));

    bridge.bind_select_tab(|tab| {
        let Some(window) = crate::window() else { return };
        if !show_tab(&window, &tab) || !STATE.with_borrow(|st| st.orgs.active.has_session()) {
            return;
        }
        if !is_connection_tab(&tab) {
            // An address that was typed and not used is not where the others lead.
            show_address(&window);
        }
        load_tab(&window, &tab);
    });

    bridge.bind_dismiss_banner(|| {
        if let Some(window) = crate::window() {
            let b = window.global::<OrgBridge>();
            b.set_error_message(SharedString::new());
            b.set_status_message(SharedString::new());
        }
    });


    auth::wire(&bridge);
    joining::wire(&bridge);
    groups::wire(&bridge);
    picks::wire(&bridge);
    switcher::wire(&bridge);
    console::wire(window);
    rooms::wire(&bridge);
    agents::wire(&bridge);
    artifacts::wire(&bridge);
    governance::wire(&bridge);
    computers::wire(window);
    calls::wire(&window.global::<OrgBridge>());
    policy_editor::wire(&bridge);
    let gov = window.global::<OrgGovBridge>();
    managed_host::wire(&gov);
    enterprise_gov::wire(&gov);
}

/// Goes to a page. False when the member may not open it.
fn show_tab(window: &AppWindow, tab: &str) -> bool {
    if !enterprise_gov::allowed(window, tab) {
        return false;
    }
    let bridge = window.global::<OrgBridge>();
    if console::is_tab(tab) {
        if !window.global::<crate::OrgConsole>().get_allowed()
            || (tab == "compliance" && bridge.get_org_id().trim().is_empty())
        {
            return false;
        }
        bridge.invoke_dismiss_banner();
    }
    if tab != "rooms" {
        stop_room_stream();
    }
    if tab != "connect" {
        bridge.set_join_form(false);
    }
    enterprise_gov::invalidate_read(window);
    window.global::<OrgGovBridge>().set_confirming("".into());
    console::clear_warnings(window);
    bridge.set_active_tab(tab.into());
    if !console::is_tab(tab) {
        console::select(window);
    }
    true
}

/// The pages about the address and the session.
fn is_connection_tab(tab: &str) -> bool {
    matches!(tab, "connect" | "setup")
}

/// Reads one page from the organization.
fn load_tab(window: &AppWindow, tab: &str) {
    STATE.with_borrow_mut(|st| st.loaded = true);
    match tab {
        tab if console::is_tab(tab) => console::select(window),
        "connectors" => crate::connectors::refresh_org(window),
        "rooms" => run_refresh_rooms(window),
        "agents" => run_refresh_agents(window),
        "artifacts" => artifacts::refresh(window),
        "policies" => run_refresh_policies(window),
        "skills" => run_refresh_gov_skills(window),
        "mcp" => run_refresh_gov_mcp(window),
        "routing" => run_load_routing(window),
        "managed-hosts" => run_refresh_managed_hosts(window),
        "audit" => run_refresh_audit(window),
        _ => {
            groups::load(window);
            run_check_health(window);
            crate::with_window(|app, window| computers::load(app, window));
        }
    }
}

/// The open room is not listened to any more when the Organization page is
/// left. The organizations are, as long as the app runs.
pub fn clear_if_hidden(window: &AppWindow) {
    live::sync(window);
    if window.get_surface() == "organization" {
        return;
    }
    stop_room_stream();
    console::clear_warnings(window);
}

/// Refreshes whichever Organization sub-tab is currently visible (`F5`).
pub fn refresh_active(window: &AppWindow) {
    if window.get_surface() == "organization" {
        load_tab(window, &window.global::<OrgBridge>().get_active_tab());
    }
}

/// Opens the Organization page on the organization that was on screen last.
pub fn open(app: &Rc<App>, window: &AppWindow) {
    open_surface(app, window, false);
}

pub(crate) fn open_link(app: &Rc<App>, window: &AppWindow, link: Link<'_>) {
    // A repeated launch must not reset the epoch of a pending sign-in.
    if window.global::<OrgGovBridge>().get_managed_host_busy() {
        return;
    }
    stop_room_stream();
    let bridge = window.global::<OrgBridge>();
    bridge.set_active_tab("connect".into());
    if let Link::Join(raw) = link {
        put_invitation(window, raw);
    }
    open_surface(app, window, matches!(link, Link::SignIn));
}

/// Puts an invitation in the form. What was said about the last one goes.
fn put_invitation(window: &AppWindow, link: &str) {
    let bridge = window.global::<OrgBridge>();
    bridge.invoke_dismiss_banner();
    bridge.set_join_input(link.into());
}

fn open_surface(app: &Rc<App>, window: &AppWindow, sign_in: bool) {
    window.set_surface("organization".into());
    crate::updates_view::clear_if_hidden(window);
    crate::artifacts_library_view::clear_if_hidden(window);
    crate::intentions_view::clear_if_hidden(window);
    crate::dashboards_view::clear_if_hidden(window);

    let wanted = read_connections(app);
    show_connection(window);
    cards::refresh(app, window);
    let waits = STATE.with_borrow_mut(|st| {
        st.sign_in = sign_in;
        st.reading.contains(&st.orgs.active.key())
    });
    for org in wanted {
        look_up(app, org);
    }
    if !waits {
        load_page(window, true);
    }
    live::sync(window);
    crate::motion::sync(app, window);
    window.invoke_focus_organization();
}

/// Reads the organizations again, since another window may have joined or left
/// one. Returns those whose session has to be looked up.
fn read_connections(app: &Rc<App>) -> Vec<OrgConnection> {
    reload_connections(app);
    STATE.with_borrow_mut(|st| {
        let active = st.orgs.active.key();
        let missing = st.orgs.all().filter(|org| !org.has_session() && st.reading.insert(org.key()));
        let mut wanted: Vec<_> = missing.cloned().collect();
        // The page waits for the one it shows.
        wanted.sort_by_key(|org| org.key() != active);
        wanted
    })
}

/// The organizations, for when the page was not opened yet.
pub(crate) fn know_connections(app: &Rc<App>) {
    if !STATE.with_borrow(|st| st.known) {
        reload_connections(app);
    }
}

fn reload_connections(app: &Rc<App>) {
    let plain = STATE.with_borrow_mut(|st| {
        let mut engine = app.engine.borrow_mut();
        st.known = true;
        let plain = st.orgs.reload(engine.settings());
        if plain {
            // They were in the settings in plain text. They move to the store.
            st.orgs.save(engine.settings_mut());
        }
        plain.then(|| st.orgs.active.clone())
    });
    if let Some(org) = plain {
        credentials::keep(app, &org);
    }
}

fn look_up(app: &Rc<App>, org: OrgConnection) {
    let key = org.key();
    let Some(read) = credentials::stored(app, &org) else {
        return session_found(&key, None);
    };
    let runtime = app.engine.borrow().runtime();
    runtime.spawn(async move {
        let found = read.await;
        let _ = slint::invoke_from_event_loop(move || session_found(&key, found));
    });
}

fn session_found(key: &OrgKey, found: Option<OrgConnection>) {
    let Some(window) = crate::window() else { return };
    let (restored, shown) = STATE.with_borrow_mut(|st| {
        st.reading.remove(key);
        st.looked_up.insert(key.clone());
        (found.is_some_and(|found| st.orgs.restore(&found)), st.orgs.active.key() == *key)
    });
    if shown {
        if restored {
            show_connection(&window);
        }
        load_page(&window, true);
    }
    switcher::sync(&window);
    live::sync(&window);
}

/// Reads what the page shows, once it is known whose session it has. `told`
/// says how it went; otherwise only the page itself changes.
fn load_page(window: &AppWindow, told: bool) {
    if window.get_surface() != "organization" {
        return;
    }
    let (org, sign_in, loaded) = STATE.with_borrow_mut(|st| {
        (st.orgs.active.clone(), std::mem::take(&mut st.sign_in), st.loaded)
    });
    if sign_in {
        // Showing the connection ends a sign-in that is under way, so this
        // had to wait for the stored session.
        if org.base_url.starts_with("https://") {
            managed_host::run_oidc_login(window, org.base_url, true);
        } else {
            set_error(window, {
                // i18n: Organization, sign-in without a usable address
                clarp_core::tr!("Enter your organization’s https:// address before signing in.")
            });
        }
        return;
    }
    if org.base_url.trim().is_empty() {
        return;
    }
    let tab = window.global::<OrgBridge>().get_active_tab();
    let on_connection = is_connection_tab(&tab);
    auth::check(window, told || on_connection);
    crate::with_window(|app, window| computers::load(app, window));
    // Leaving the page ended the open room's live connection.
    if org.has_session() && !on_connection && (!loaded || tab == "rooms") {
        load_tab(window, &tab);
    }
}
