//! Starting and changing agents (the Qt controller's "agent launch and
//! lifecycle" and "past sessions, launch directories, paths, assignment"
//! sections): the model catalog, launch defaults, idle contacts, creation
//! and its wait for the roster, per-agent settings, contact assignment and
//! the agent's terminal on its Host.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use clarp_core::chat_key::Session;
use clarp_core::directory::Contact;
use clarp_core::json::{self, Object};
use clarp_core::protocol::display_name;
use clarp_core::settings::Settings;
use serde_json::{Value, json};

use crate::{Change, Engine, Message};
use clarp_core::tr;

// i18n-screen: errors

/// Snapshots asked for while a created session is awaited, before the
/// launch says it is still loading.
mod actions;
mod tiers;
#[cfg(test)]
mod workspace_tests;
use clarp_core::catalog::{GATEWAY, Tier, selected_tier};

const CREATED_SNAPSHOT_ATTEMPTS: u32 = 5;
const CREATED_SNAPSHOT_RETRY: Duration = Duration::from_millis(200);

/// A terminal launch: the launcher program, its arguments and the working
/// directory it starts in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalCommand {
    pub program: String,
    pub arguments: Vec<String>,
    pub directory: String,
}

/// Runs a [`TerminalCommand`].
pub type TerminalLauncher = Arc<dyn Fn(&TerminalCommand) -> std::io::Result<()> + Send + Sync>;

/// Starts the command detached, without the preview-restore variables.
/// `CLARP_TEST_TERMINAL_LOG=<file>` appends the command to that file as a
/// JSON line (`program`, `arguments`, `directory`) instead, so tests never
/// open a real terminal.
pub fn default_terminal_launcher() -> TerminalLauncher {
    Arc::new(|command: &TerminalCommand| {
        #[cfg(any(debug_assertions, feature = "e2e"))]
        if let Some(log) = std::env::var_os("CLARP_TEST_TERMINAL_LOG").filter(|path| !path.is_empty()) {
            use std::io::Write;
            let line = json!({"program": command.program, "arguments": command.arguments, "directory": command.directory});
            let mut file = std::fs::OpenOptions::new().create(true).append(true).open(log)?;
            return writeln!(file, "{line}");
        }
        let mut process = std::process::Command::new(&command.program);
        for variable in clarp_core::launch::RESTORE_VARIABLES {
            process.env_remove(variable);
        }
        #[cfg(unix)]
        process.stdin(std::process::Stdio::null());
        process.args(&command.arguments).current_dir(&command.directory).spawn().map(drop)
    })
}

/// This desktop's own program, which bridges an agent's terminal to its
/// Host (`--agent-terminal`). A binary replaced on disk since it started
/// reads as `<path> (deleted)`: the path it was started from runs the new one.
pub(super) fn terminal_bridge() -> Option<String> {
    let path = std::env::current_exe().ok()?.to_string_lossy().into_owned();
    Some(path.strip_suffix(" (deleted)").map(str::to_owned).unwrap_or(path))
}

pub(crate) struct Launch {
    catalog: Object,
    catalog_owner: Option<(String, String)>,
    // The profile list and server-info can arrive in either order. Keep
    // the list's identity across reconnects, even after Forget removes
    // the saved Host at the same address.
    roster_owner: Option<(String, String)>,
    // The concurrent startup snapshot may come from a previous Host.
    // Only a request sent after identity was confirmed can release Relaunch.
    roster_after: Option<u64>,
    tiers: Option<Vec<Tier>>,
    raw_services: Vec<Value>,
    catalog_result: Option<bool>,
    acp_offered: bool,
    contacts: Vec<Contact>,
    available_mcp_servers: Vec<Value>,
    starting_contact: String,
    starting_backend: String,
    /// `create_agent` was sent and not answered yet.
    creating: bool,
    last_working_directory: String,
    last_backend: String,
    /// The launch dialog's folder; empty means home. Not saved: creating
    /// an agent saves it as the last working directory.
    launch_directory: String,
    /// A session the Host created that the roster does not show yet.
    pending_created_session: String,
    created_snapshot_attempts: u32,
    past_sessions: Vec<Value>,
    past_sessions_loading: bool,
    past_sessions_generation: u64,
    launch_directories: Vec<Value>,
    launch_directories_loading: bool,
    launch_directory_generation: u64,
    directory_suggestions: Vec<Value>,
    suggestion_generation: u64,
    suggestions_loading: bool,
    favorite_paths: Vec<Value>,
    favorite_generation: u64,
    assignment_session: String,
    assignment_contacts: Vec<Value>,
    terminal: TerminalLauncher,
}

impl Launch {
    pub(crate) fn new(settings: &Settings) -> Self {
        Self {
            catalog: Object::new(),
            catalog_owner: None,
            roster_owner: None,
            roster_after: None,
            tiers: None,
            raw_services: Vec::new(),
            catalog_result: None,
            acp_offered: false,
            contacts: Vec::new(),
            available_mcp_servers: Vec::new(),
            starting_contact: String::new(),
            starting_backend: String::new(),
            creating: false,
            last_working_directory: settings.string("launch/workingDirectory", "~"),
            last_backend: settings.string("launch/backend", ""),
            launch_directory: String::new(),
            pending_created_session: String::new(),
            created_snapshot_attempts: 0,
            past_sessions: Vec::new(),
            past_sessions_loading: false,
            past_sessions_generation: 0,
            launch_directories: Vec::new(),
            launch_directories_loading: false,
            launch_directory_generation: 0,
            directory_suggestions: Vec::new(),
            suggestion_generation: 0,
            suggestions_loading: false,
            favorite_paths: Vec::new(),
            favorite_generation: 0,
            assignment_session: String::new(),
            assignment_contacts: Vec::new(),
            terminal: default_terminal_launcher(),
        }
    }
}

/// Paths as strings: the Host sends `/dirs` matches as strings and
/// favourites as rows with a `path`.
fn path_strings(values: &[Value]) -> Vec<String> {
    values
        .iter()
        .filter_map(|value| match value {
            Value::String(path) => Some(path.clone()),
            Value::Object(row) => Some(json::string(row, "path")),
            _ => None,
        })
        .filter(|path| !path.is_empty())
        .collect()
}

impl Engine {
    // ---- catalog and backends --------------------------------------------

    pub fn model_catalog_loaded(&self) -> bool {
        self.launch.catalog_result == Some(true)
    }

    /// Keep personal Fresh starts available during a refresh of this
    /// Host's catalog. On a cold failure core offers its offline defaults.
    /// Managed choices and past sessions always need a current catalog.
    pub fn fresh_catalog_available(&self) -> bool {
        if self.model_catalog_loaded() {
            return true;
        }
        if !self.server_info_loaded || self.is_managed_host() {
            return false;
        }
        match &self.launch.catalog_owner {
            Some((url, id)) => !id.is_empty() && *url == self.base_url && *id == self.server_id,
            None => self.launch.catalog_result == Some(false),
        }
    }

    /// Reopening Start or Relaunch retries a failed lookup once. Repaints
    /// and an already outstanding request never initiate a retry.
    pub fn retry_failed_launch_catalog(&mut self) {
        if self.server_info_loaded && self.launch.catalog_result == Some(false) {
            self.load_model_catalog();
        }
    }

    pub fn model_catalog_pending(&self) -> bool {
        self.launch.catalog_result.is_none()
    }

    pub(crate) fn reset_model_catalog_result(&mut self) {
        self.launch.catalog_result = None;
        self.launch.tiers = None;
        self.launch.raw_services.clear();
    }

    pub(crate) fn antigravity_acp_offered(&self) -> bool {
        self.launch.acp_offered
    }

    /// The Host that supplied a retained Relaunch profile. A new server-info
    /// reply alone cannot transfer the old profile to its replacement.
    pub fn relaunch_roster_id(&self) -> Option<&str> {
        self.launch
            .roster_owner
            .as_ref()
            .filter(|(address, _)| address == &self.base_url)
            .map(|(_, id)| id.as_str())
    }

    /// Start and Relaunch use the primary connection. The displayed roster
    /// also includes rows qualified with a different Host's ID.
    pub fn relaunch_agent(&self, session: &str) -> Option<&clarp_core::protocol::Agent> {
        if session.is_empty() || clarp_core::all_hosts::is_peer_session(session) {
            return None;
        }
        self.roster.find(session)
    }

    pub(crate) fn await_relaunch_roster(&mut self) {
        self.launch.roster_after = Some(self.snapshot_generation);
    }

    pub(crate) fn confirm_relaunch_roster(&mut self) {
        if self.server_info_loaded
            && let Some(before) = self.launch.roster_after
            && self.snapshot_generation > before
        {
            self.launch.roster_after = None;
            self.launch.roster_owner = Some((self.base_url.clone(), self.server_id.clone()));
            self.changes.push(Change::Launch);
        }
    }

    /// A live snapshot, or a validated 304 for it, must agree with the
    /// current connection before a profile can authorize a relaunch.
    pub fn relaunch_roster_ready(&self) -> bool {
        self.roster_loaded
            && self.snapshot_applied
            && self.launch.roster_after.is_none()
            && self
                .confirmed_server_id()
                .is_some_and(|id| self.relaunch_roster_id() == Some(id))
    }

    pub(crate) fn launch_server_info(&mut self, info: &Object) {
        let server = json::string(info, "server_id");
        if self.launch.catalog_owner.as_ref().is_some_and(|(url, id)| {
            *url != self.base_url || *id != server || server.is_empty()
        }) {
            self.launch.catalog_owner = None;
            self.launch.catalog.clear();
            self.changes.push(Change::Launch);
        }
        let offered = info.get("contract").and_then(|contract| contract.pointer("/features/backend_agy_acp"))
            .and_then(Value::as_u64).is_some_and(|introduced| introduced >= 165);
        if offered != self.launch.acp_offered {
            self.launch.acp_offered = offered;
            self.changes.push(Change::Launch);
        }
    }

    pub(crate) fn reset_launch_capabilities(&mut self) {
        self.clear_start_choices();
        self.launch.acp_offered = false;
        self.reset_model_catalog_result();
    }

    fn load_model_catalog(&mut self) {
        self.reset_model_catalog_result();
        // Session history needs a current catalog. A hung lookup must
        // eventually report its error, as the roster and Updates do.
        self.api.get_with_timeout("model-catalog", "/agent-model-options", Duration::from_secs(60));
    }

    /// Installed providers as `{id, label}`.
    pub fn backend_options(&self) -> Vec<Value> {
        let mut options = if self.is_managed_host() {
            self.managed_options()
        } else {
            clarp_core::catalog::backend_options(&self.launch.catalog)
        };
        if !self.model_catalog_loaded() || !self.antigravity_acp_offered() {
            options.retain(|option| option["id"] != clarp_core::catalog::ANTIGRAVITY_ACP);
        }
        options
    }

    fn check_launch_backend(&mut self, backend: &str) -> bool {
        use clarp_core::catalog::{ANTIGRAVITY_ACP, LEGACY_ANTIGRAVITY};

        if self.is_managed_host() && !self.backend_options().iter().any(|v| v["id"] == backend) {
            // i18n: New chat, error when the organization has no selectable tier.
            self.set_error(&tr!("No tiers available"));
            return false;
        }
        if backend == LEGACY_ANTIGRAVITY {
            // i18n: error banner: the agent's backend can no longer start sessions; the user picks another in the New Session dialog
            self.set_error(&tr!("Choose a provider for the new chat"));
            return false;
        }
        if backend == ANTIGRAVITY_ACP
            && !self
                .backend_options()
                .iter()
                .any(|choice| choice["id"] == backend)
        {
            // i18n: error banner when starting an agent (Antigravity is a product name)
            self.set_error(&tr!(
                "Antigravity is unavailable for new chats on this computer"
            ));
            return false;
        }
        true
    }
    pub fn models_for_backend(&self, backend: &str) -> Vec<Value> {
        if backend == GATEWAY {
            return self.session_tiers("").iter().map(Tier::choice).collect();
        }
        clarp_core::catalog::models_for_backend(&self.launch.catalog, backend)
    }
    pub fn efforts_for_model(&self, backend: &str, model: &str) -> Vec<Value> {
        if backend == GATEWAY {
            return selected_tier(self.session_tiers(""), model).map(Tier::effort_choices).unwrap_or_default();
        }
        clarp_core::catalog::efforts_for_model(&self.launch.catalog, backend, model)
    }
    pub fn default_effort_for_model(&self, backend: &str, model: &str) -> String {
        if backend == GATEWAY {
            return selected_tier(self.session_tiers(""), model).map(|tier| tier.default_effort.clone()).unwrap_or_default();
        }
        clarp_core::catalog::default_effort_for_model(&self.launch.catalog, backend, model)
    }
    pub fn backend_supports_resume(&self, backend: &str) -> bool {
        clarp_core::catalog::backend_supports(&self.launch.catalog, backend, "supports_resume")
    }
    pub fn backend_supports_fork(&self, backend: &str) -> bool {
        clarp_core::catalog::backend_supports(&self.launch.catalog, backend, "supports_fork")
    }
    /// The snapshot's MCP servers a new agent may be given.
    pub fn available_mcp_servers(&self) -> &[Value] {
        &self.launch.available_mcp_servers
    }

    // ---- launch defaults -----------------------------------------------------

    pub fn last_backend(&self) -> String {
        if self.uses_tiers("", &self.launch.last_backend) {
            return GATEWAY.to_owned();
        }
        self.launch.last_backend.clone()
    }
    pub fn last_working_directory(&self) -> String {
        self.launch.last_working_directory.clone()
    }
    pub fn launch_directory(&self) -> String {
        if self.launch.launch_directory.is_empty() { "~".into() } else { self.launch.launch_directory.clone() }
    }
    pub fn set_launch_directory(&mut self, path: &str) {
        self.launch.launch_directory = path.trim().to_owned();
    }

    /// A fresh Host proposes its workspace root; only a still-default "~"
    /// is replaced, never a folder the user chose.
    fn apply_host_launch_directory_default(&mut self, directory: &str) {
        let directory = directory.trim();
        let last = &self.launch.last_working_directory;
        if directory.is_empty() || (!last.trim().is_empty() && last != "~") {
            return;
        }
        let changed = self.launch.last_working_directory != directory || self.launch.launch_directory != directory;
        self.launch.last_working_directory = directory.to_owned();
        self.launch.launch_directory = directory.to_owned();
        if changed {
            self.changes.push(Change::Launch);
        }
    }

    /// The last launch's backend, else the selected agent's, else Claude.
    pub fn quick_start_backend(&self) -> String {
        if self.is_managed_host() {
            return self.last_backend();
        }
        if !self.launch.last_backend.is_empty() {
            return self.launch.last_backend.clone();
        }
        let selected = self.roster.find(&self.selected).map(|a| a.backend.clone()).unwrap_or_default();
        if selected.is_empty() { "claude".into() } else { selected }
    }

    // ---- paths -----------------------------------------------------------------

    pub fn past_sessions(&self) -> &[Value] {
        &self.launch.past_sessions
    }
    pub fn past_sessions_loading(&self) -> bool {
        self.launch.past_sessions_loading
    }
    pub fn launch_directories(&self) -> &[Value] {
        &self.launch.launch_directories
    }
    pub fn launch_directories_loading(&self) -> bool {
        self.launch.launch_directories_loading
    }
    pub fn directory_suggestions_loading(&self) -> bool {
        self.launch.suggestions_loading
    }
    pub fn directory_suggestions(&self) -> Vec<String> {
        path_strings(&self.launch.directory_suggestions)
    }
    pub fn favorite_paths(&self) -> Vec<String> {
        path_strings(&self.launch.favorite_paths)
    }

    /// Native sessions a backend can resume in `working_directory` (or in
    /// every project).
    pub fn load_past_sessions(&mut self, working_directory: &str, backend: &str, all_projects: bool) {
        let cwd = working_directory.trim();
        if cwd.is_empty() || backend.is_empty() {
            return;
        }
        self.launch.past_sessions_loading = true;
        self.launch.past_sessions.clear();
        self.launch.past_sessions_generation += 1;
        self.changes.push(Change::Launch);
        let mut query = vec![("cwd", cwd), ("backend", backend)];
        if all_projects {
            query.push(("scope", "all"));
        }
        self.api.get(&format!("past-sessions:{}", self.launch.past_sessions_generation), "/past-sessions", &query);
    }

    pub fn load_launch_directories(&mut self, query: &str) {
        self.launch.launch_directories.clear();
        self.launch.launch_directories_loading = true;
        self.launch.launch_directory_generation += 1;
        self.changes.push(Change::Launch);
        self.api.get(&format!("launch-directories:{}", self.launch.launch_directory_generation), "/launch-directories", &[("q", query)]);
    }

    /// Invalidate replies as soon as Workspace changes, even while the
    /// next lookup is waiting for the user to finish typing.
    pub fn clear_workspace_results(&mut self) {
        self.clear_directory_suggestions();
        self.launch.past_sessions_generation += 1;
        if self.launch.past_sessions_loading || !self.launch.past_sessions.is_empty() {
            self.launch.past_sessions_loading = false;
            self.launch.past_sessions.clear();
            self.changes.push(Change::Launch);
        }
    }

    /// Favorites belong to the dialog and Host, not to a typed prefix.
    pub fn clear_start_choices(&mut self) {
        self.clear_workspace_results();
        self.launch.favorite_generation += 1;
        if !self.launch.favorite_paths.is_empty() {
            self.launch.favorite_paths.clear();
            self.changes.push(Change::Launch);
        }
    }

    fn clear_directory_suggestions(&mut self) {
        self.launch.suggestion_generation += 1;
        if self.launch.suggestions_loading || !self.launch.directory_suggestions.is_empty() {
            self.launch.suggestions_loading = false;
            self.launch.directory_suggestions.clear();
            self.changes.push(Change::Launch);
        }
    }

    /// Folders under a typed path. Two prefixes can yield identical
    /// labels for different paths, so retire both old rows and replies.
    pub fn request_directory_suggestions(&mut self, prefix: &str) {
        self.clear_directory_suggestions();
        let path = prefix.trim();
        if !path.is_empty() {
            self.launch.suggestions_loading = true;
            self.changes.push(Change::Launch);
            self.api.get(&format!("directory-suggestions:{}", self.launch.suggestion_generation), "/dirs", &[("path", path)]);
        }
    }

    pub fn load_favorite_paths(&mut self) {
        self.launch.favorite_generation += 1;
        self.api.get(&format!("favorite-paths:{}", self.launch.favorite_generation), "/favorite-paths", &[("limit", "5")]);
    }

    // ---- contacts --------------------------------------------------------------

    /// Idle contacts whose name contains `query`, as `{name, description,
    /// symbol, avatarUrl}`.
    pub fn matching_contacts(&self, query: &str) -> Vec<Value> {
        let needle = query.trim().to_lowercase();
        self.launch
            .contacts
            .iter()
            .filter(|c| c.name.to_lowercase().contains(&needle))
            .map(|c| json!({"name": c.name, "description": c.description, "symbol": c.avatar_symbol, "avatarUrl": c.avatar_url}))
            .collect()
    }

    /// The contact (or "anonymous", "pool", "resume") a launch is starting;
    /// empty when none is.
    pub fn starting_contact(&self) -> String {
        self.launch.starting_contact.clone()
    }

    /// A new agent may still come of the last start. False once the Host
    /// refused it, the connection it was asked on is gone, or the agent the
    /// Host confirmed did not show up in time.
    pub fn launching(&self) -> bool {
        if self.launch.pending_created_session.is_empty() {
            return self.launch.creating || !self.launch.starting_contact.is_empty();
        }
        self.launch.created_snapshot_attempts <= CREATED_SNAPSHOT_ATTEMPTS
    }

    /// A snapshot applied to the roster: contacts and MCP servers follow
    /// it, and an awaited creation is looked for. True while that creation
    /// is still missing, so the snapshot selects nothing yet.
    pub(crate) fn lifecycle_snapshot(&mut self, object: &Object) -> bool {
        let servers = json::array(object, "available_mcp_servers");
        let active: HashSet<String> = self.roster.agents().iter().map(|a| display_name(a).to_lowercase()).collect();
        let contacts = clarp_core::directory::contacts_from_snapshot(object, &active);
        if servers != self.launch.available_mcp_servers || contacts != self.launch.contacts {
            self.launch.available_mcp_servers = servers;
            self.launch.contacts = contacts;
            self.changes.push(Change::Launch);
        }
        self.check_pending_created()
    }

    // ---- starting agents ---------------------------------------------------------

    /// A launch already created a session the roster has not shown yet: ask
    /// again instead of creating a second agent.
    fn retry_created_agent(&mut self) -> bool {
        if self.launch.pending_created_session.is_empty() {
            return false;
        }
        self.launch.created_snapshot_attempts = 0;
        self.set_error("");
        self.request_snapshot();
        true
    }

    fn post_contact_create(&mut self, starting: &str, backend: &str, mut body: Value) {
        self.set_error("");
        self.launch.starting_contact = starting.to_owned();
        self.launch.starting_backend = backend.to_owned();
        self.changes.push(Change::Launch);
        body["cwd"] = json!(self.launch_directory());
        // A resumed native session only reopens; a new agent speaks unless muted.
        body["synthesize_audio"] = json!(starting != "resume" && !self.muted);
        self.api.post_json("contact-create", "/agents", body, None);
    }

    pub fn start_anonymous_agent(&mut self, backend: &str, model: &str, effort: &str) -> bool {
        if !self.check_launch_backend(backend) {
            return false;
        }
        if self.retry_created_agent() {
            return true;
        }
        if !self.connected || backend.is_empty() || !self.launch.starting_contact.is_empty() {
            return false;
        }
        let body = self.with_llm(json!({"anonymous": true, "backend": backend}), model, effort);
        self.post_contact_create("anonymous", backend, body);
        true
    }

    /// Starts whichever contact the Host's pool has free; an empty pool
    /// answers with [`Change::LaunchPoolEmpty`].
    pub fn start_available_contact(&mut self, backend: &str, model: &str, effort: &str) -> bool {
        if !self.check_launch_backend(backend) {
            return false;
        }
        if self.retry_created_agent() {
            return true;
        }
        if !self.connected || backend.is_empty() || !self.launch.starting_contact.is_empty() {
            return false;
        }
        let body = self.with_llm(json!({"auto_contact": true, "backend": backend}), model, effort);
        self.post_contact_create("pool", backend, body);
        true
    }

    /// Starts an idle contact by name (any case); an empty backend is the
    /// quick-start one.
    pub fn quick_start_contact(&mut self, name: &str, backend: &str, model: &str, effort: &str) -> bool {
        if !self.launch.starting_contact.is_empty() {
            return false;
        }
        if !self.connected {
            // i18n: error banner: an agent (a saved agent persona) cannot start while the computer is not connected
            self.set_error(&tr!("Connect to a computer before starting an agent"));
            return false;
        }
        let wanted = name.trim().to_lowercase();
        let Some(contact) = self
            .launch
            .contacts
            .iter()
            .find(|c| c.name.to_lowercase() == wanted)
            .map(|c| c.name.clone())
        else {
            // i18n: error banner: the agent already has a running chat
            self.set_error(&tr!(
                "This agent is no longer idle; choose its existing chat"
            ));
            return false;
        };
        let backend = backend.trim();
        let backend = if backend.is_empty() { self.quick_start_backend() } else { backend.to_owned() };
        if !self.check_launch_backend(&backend) {
            return false;
        }
        let body = self.with_llm(json!({"name": contact, "backend": backend}), model, effort);
        self.post_contact_create(&contact, &backend, body);
        true
    }

    /// Creates a named agent in `working_directory`, remembering the folder
    /// and backend. `replace_session` replaces that agent; `mode` "resume"
    /// or "fork" continues `past_session_id`. MCP servers are chosen by name.
    #[allow(clippy::too_many_arguments)]
    pub fn create_agent(
        &mut self, name: &str, working_directory: &str, backend: &str, model: &str, effort: &str, replace_session: &str, mode: &str,
        past_session_id: &str, mcp_servers: Vec<Value>,
    ) {
        if clarp_core::all_hosts::is_peer_session(replace_session) {
            return;
        }
        if self.retry_created_agent() {
            return;
        }
        let (name, directory, backend) = (name.trim(), working_directory.trim(), backend.trim());
        if name.is_empty() || directory.is_empty() || backend.is_empty() {
            // i18n: New Session dialog, error: a field is empty
            self.set_error(&tr!("Name, workspace and provider are required"));
            return;
        }
        if !self.check_launch_backend(backend) {
            return;
        }
        let mut body = self.with_llm(
            json!({"name": name, "session": name.to_lowercase(), "cwd": directory, "backend": backend, "synthesize_audio": !self.muted}),
            model,
            effort,
        );
        let servers: Vec<Value> =
            mcp_servers.iter().filter_map(Value::as_str).filter(|name| !name.is_empty()).map(Value::from).collect();
        if !servers.is_empty() {
            body["mcp_servers"] = Value::Array(servers);
        }
        let changed = self.launch.last_working_directory != directory || self.launch.last_backend != backend;
        self.launch.last_working_directory = directory.to_owned();
        self.launch.last_backend = backend.to_owned();
        self.settings.set("launch/workingDirectory", directory);
        self.settings.set("launch/backend", backend);
        if changed {
            self.changes.push(Change::Launch);
        }
        if !replace_session.is_empty() {
            body["replace_sid"] = json!(replace_session);
        }
        match mode {
            "resume" if !past_session_id.is_empty() => body["resume_session_id"] = json!(past_session_id),
            "fork" if !past_session_id.is_empty() => body["fork_session_id"] = json!(past_session_id),
            _ => {}
        }
        self.launch.creating = true;
        self.api.post_json(&format!("agent-create:{replace_session}"), "/agents", body, None);
    }

    pub(super) fn created_agent(&mut self, tag: &str, object: &Object) {
        self.launch.creating = false;
        if tag == "contact-create" {
            let backend = self.launch.starting_backend.clone();
            if !backend.is_empty() && self.launch.last_backend != backend {
                self.launch.last_backend = backend.clone();
                self.settings.set("launch/backend", backend);
                self.changes.push(Change::Launch);
            }
            let created_cwd = json::object(object, "agent").get("cwd").and_then(Value::as_str).map(str::to_owned);
            let directory = created_cwd.unwrap_or_else(|| self.launch.launch_directory.clone());
            if !directory.is_empty() && self.launch.last_working_directory != directory {
                self.launch.last_working_directory = directory.clone();
                self.settings.set("launch/workingDirectory", directory);
                self.changes.push(Change::Launch);
            }
            self.launch.starting_backend.clear();
        }
        let session = json::string(object, "session");
        if session.is_empty() {
            self.launch.starting_contact.clear();
            self.changes.push(Change::Launch);
            // i18n: error banner after starting an agent: the computer's answer lacked the new session
            self.set_error(&tr!("The computer did not return the new chat."));
            return;
        }
        let created = json::object(object, "agent");
        let upserted = json::string(&created, "session") == session && self.mutate_roster(|r| r.upsert_created_agent(&created));
        // Old fleet responses must not undo this authoritative creation.
        if self.snapshot_in_flight {
            self.forget_snapshot_validators();
        }
        self.snapshot_generation += 1;
        self.snapshot_in_flight = false;
        self.snapshot_dirty = false;
        self.freshness.abandoned();
        if upserted {
            // A rapid reopen can precede the next roster snapshot.
            // Apply the same case-insensitive idle-contact filter now.
            if let Some(agent) = self.roster.find(&session) {
                let active = display_name(agent).to_lowercase();
                self.launch.contacts.retain(|contact| contact.name.to_lowercase() != active);
            }
            self.launch.pending_created_session.clear();
            self.launch.starting_contact.clear();
            self.changes.push(Change::Launch);
            self.finish_created(&session);
            return;
        }
        // Hosts that only return a session id: wait for the roster to show
        // it, ignoring any snapshot already in flight from before the creation.
        self.launch.pending_created_session = session;
        self.launch.created_snapshot_attempts = 0;
        self.force_snapshot();
    }

    /// A start the old connection never answered is not under way any more:
    /// another may be made. One the Host confirmed is still awaited.
    pub(crate) fn settle_launch(&mut self) {
        if self.launch.pending_created_session.is_empty() && self.launching() {
            self.launch.creating = false;
            self.launch.starting_contact.clear();
            self.launch.starting_backend.clear();
            // i18n: Quick chat setup, fallback error when session creation fails
            self.outage.unanswered = tr!("Couldn’t start the chat. Try again.");
            self.changes.push(Change::Launch);
        }
    }

    /// Another Host: an agent the last one was starting never appears here,
    /// and its idle agents are not this one's.
    pub(crate) fn forget_launches(&mut self) {
        self.launch.pending_created_session.clear();
        self.launch.created_snapshot_attempts = 0;
        self.launch.contacts.clear();
        self.launch.available_mcp_servers.clear();
        self.launch.assignment_session.clear();
        self.launch.assignment_contacts.clear();
        self.settle_launch();
        self.changes.push(Change::Launch);
    }

    pub(super) fn finish_created(&mut self, session: &str) {
        self.select(&Session::new(session));
        self.changes.push(Change::ChatCreated(session.to_owned()));
        self.changes.push(Change::AgentMutated(session.to_owned()));
    }

    /// After every applied snapshot while a created session is awaited.
    pub(super) fn check_pending_created(&mut self) -> bool {
        let expected = self.launch.pending_created_session.clone();
        if expected.is_empty() {
            return false;
        }
        if self.roster.find(&expected).is_none() {
            self.launch.created_snapshot_attempts += 1;
            if self.launch.created_snapshot_attempts <= CREATED_SNAPSHOT_ATTEMPTS {
                self.after(CREATED_SNAPSHOT_RETRY, Message::CreatedAgentDue(expected));
            } else {
                // i18n: error banner: the new agent is not ready yet (Enter is the keyboard key)
                self.set_error(&tr!("Your new agent is still loading. Press Enter to retry."));
            }
            return true;
        }
        self.launch.pending_created_session.clear();
        self.launch.starting_contact.clear();
        self.changes.push(Change::Launch);
        self.finish_created(&expected);
        false
    }

    pub(crate) fn created_agent_due(&mut self, expected: &str) {
        if self.launch.pending_created_session == expected {
            self.request_snapshot();
        }
    }

    // ---- changing agents -----------------------------------------------------------

}

#[cfg(test)]
mod contact_visibility {
    use super::*;

    #[test]
    fn acknowledged_start_leaves_the_idle_picker_before_the_next_snapshot() {
        let mut engine = Engine::new(
            crate::Config {
                base_url: "http://127.0.0.1:1".into(),
                token: "fixture".into(),
                settings: Settings::in_memory(),
                workspace_store: None,
                keyring: false,
                transcript_cache: None,
                form_events: None,
            },
            || {},
        )
        .unwrap();
        let roster = json!({"personas": [{"name": "Quinn"}, {"name": "Rosa"}]});
        engine.lifecycle_snapshot(roster.as_object().unwrap());
        assert_eq!(engine.matching_contacts("").len(), 2);
        let reply = json!({
            "session": "quinn-new",
            "agent": {"agent_id": "q", "session": "quinn-new", "persona": "QUINN", "alive": true}
        });
        engine.created_agent("contact-create", reply.as_object().unwrap());
        assert!(engine.matching_contacts("quinn").is_empty());
        assert_eq!(engine.matching_contacts("")[0]["name"], "Rosa");
    }
}
