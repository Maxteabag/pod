//! Pure headless presenter for Agent Launch: New Session Hub, Start/Relaunch
//! dialog, and Instant New Chat Canvas projection, validation, and filtering.

// i18n-screen: new session

use clarp_core::catalog::{ANTIGRAVITY_ACP, GATEWAY, antigravity_label, tier_label};
use clarp_core::json;
use clarp_core::protocol::display_name;
use clarp_core::tr;
use serde_json::Value;

use crate::ports::LaunchDataPort;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HubRow {
    pub key: String,
    pub name: String,
    pub session: String,
    pub subtitle: String,
    pub in_chat: bool,
    /// Somebody from an organization, and no agent.
    pub team: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HubState {
    pub submitting: bool,
    pub backend: String,
    pub model: String,
    pub effort: String,
    pub show_all: bool,
    pub new_contact: bool,
    pub choosing_directory: bool,
    pub directory: String,
    pub query: String,
    pub name: String,
    pub selected_key: String,
    pub pending_launch: Option<bool>,
    pub directory_query: String,
    pub directory_index: usize,
    pub confirm_when_ready: bool,
    pub focus_request: i32,
    /// Those of the organizations' people whose name fits the query.
    pub people: Vec<HubRow>,
    /// There are organizations with people to write to.
    pub people_offered: bool,
    /// They are being looked up.
    pub looking: bool,
    /// Why an organization gave no answer.
    pub people_problem: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderChipVm {
    pub id: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirRowVm {
    pub path: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContactCardVm {
    pub key: String,
    pub name: String,
    pub subtitle: String,
    pub initial: String,
    pub in_chat: bool,
    pub team: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HubViewModel {
    pub connected: bool,
    pub providers: Vec<ProviderChipVm>,
    pub provider_index: i32,
    pub model_ids: Vec<String>,
    pub model_labels: Vec<String>,
    pub model_index: i32,
    pub effort_ids: Vec<String>,
    pub effort_labels: Vec<String>,
    pub effort_index: i32,
    pub directory: String,
    pub choosing_directory: bool,
    pub directory_empty: String,
    pub directory_current: i32,
    pub directory_rows: Vec<DirRowVm>,
    pub show_all: bool,
    pub new_contact: bool,
    pub selected_key: String,
    pub current: i32,
    pub empty_text: String,
    /// What stands under the list.
    pub people_note: String,
    pub confirm_label: String,
    pub can_confirm: bool,
    /// Nothing about an agent is to be chosen.
    pub person_chosen: bool,
    pub rows: Vec<ContactCardVm>,
    pub error: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartState {
    pub replace_session: String,
    pub backend: String,
    pub model: String,
    pub effort: String,
    pub mode: String,
    pub past_session_id: String,
    pub mcp_servers: Vec<String>,
    pub focus_request: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpChoiceVm {
    pub name: String,
    pub on: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PastRowVm {
    pub title: String,
    pub cwd: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartViewModel {
    pub resolved_backend: String,
    pub relaunch: bool,
    pub suggestions: Vec<DirRowVm>,
    pub favorites: Vec<DirRowVm>,
    pub backend_ids: Vec<String>,
    pub backend_labels: Vec<String>,
    pub backend_index: i32,
    pub model_ids: Vec<String>,
    pub model_labels: Vec<String>,
    pub model_index: i32,
    pub effort_ids: Vec<String>,
    pub effort_labels: Vec<String>,
    pub effort_index: i32,
    pub mcp_servers: Vec<McpChoiceVm>,
    pub can_resume: bool,
    pub can_fork: bool,
    pub mode: String,
    pub past_current: i32,
    pub past_sessions: Vec<PastRowVm>,
    pub past_loading: bool,
    pub past_ready: bool,
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstantViewModel {
    pub connected: bool,
    pub resolved_backend: String,
    pub resolved_directory: String,
    pub resolved_persona: String,
    pub backend_label: String,
    pub model_label: String,
    pub directory_short: String,
    pub personas: Vec<String>,
    pub persona_index: i32,
}

pub fn initial(name: &str) -> String {
    name.chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_default()
}

/// `{id, label}` choices as ids and labels, without the catalog's own default row.
pub fn choices(values: &[Value]) -> Vec<(String, String)> {
    values
        .iter()
        .filter_map(Value::as_object)
        .map(|o| (json::string(o, "id"), json::string(o, "label")))
        .filter(|(id, _)| !id.is_empty())
        .map(|(id, label)| (id.clone(), if label.is_empty() { id } else { label }))
        .collect()
}

// Preserve the catalog's qualified default when a provider model has
// the same name as the translated default. Managed tiers have no such row.
pub(crate) fn personal_models(values: &[Value]) -> Vec<(String, String)> {
    let label = values.iter()
        .find(|row| row["id"] == "")
        .and_then(|row| row["label"].as_str())
        .filter(|label| !label.is_empty())
        .map(str::to_owned)
        // i18n: Model picker, use the provider default when the catalog has no label
        .unwrap_or_else(|| tr!("model" => "Default"));
    let mut rows = choices(values);
    rows.insert(0, (String::new(), label));
    rows
}

pub fn raw_choices(values: &[Value]) -> Vec<(String, String)> {
    values
        .iter()
        .filter_map(Value::as_object)
        .map(|o| (json::string(o, "id"), json::string(o, "label")))
        .collect()
}

pub fn providers(port: &dyn LaunchDataPort) -> Vec<(String, String)> {
    choices(&port.backend_options())
}

pub fn default_backend_for(port: &dyn LaunchDataPort) -> String {
    let saved = port.last_backend();
    let offered = providers(port);
    if (!port.managed() && antigravity_label(&saved).is_some()) || offered.iter().any(|(id, _)| *id == saved) {
        saved
    } else {
        offered.first().map(|p| p.0.clone()).unwrap_or_default()
    }
}

/// The last folder of a path, for a suggestion's button.
pub fn path_label(path: &str) -> String {
    let trimmed = path.strip_suffix('/').unwrap_or(path);
    trimmed.rsplit('/').next().unwrap_or(trimmed).to_owned()
}

pub fn server_name(value: &Value) -> String {
    match value {
        Value::String(name) => name.clone(),
        Value::Object(row) => json::string(row, "name"),
        _ => String::new(),
    }
}

pub fn past_id(value: &Value) -> String {
    let Some(row) = value.as_object() else {
        return String::new();
    };
    let id = json::string(row, "id");
    if id.is_empty() {
        json::string(row, "session_id")
    } else {
        id
    }
}

pub fn provider_index(port: &dyn LaunchDataPort, backend: &str) -> Option<usize> {
    providers(port).iter().position(|(id, _)| *id == backend)
}

/// Idle contacts and people by name, then (with `show_all`) the active chats.
pub fn hub_rows(port: &dyn LaunchDataPort, state: &HubState) -> Vec<HubRow> {
    let needle = state.query.trim().to_lowercase();
    // No agent starts on a computer that is away.
    let agents = port.connected() || !state.people_offered;
    let contacts = if agents { port.matching_contacts(&state.query) } else { Vec::new() };
    let mut idle: Vec<HubRow> = contacts
        .iter()
        .filter_map(Value::as_object)
        .map(|c| {
            let name = json::string(c, "name");
            HubRow {
                key: format!("contact:{name}"),
                subtitle: json::string(c, "description"),
                name,
                session: String::new(),
                in_chat: false,
                team: false,
            }
        })
        .chain(state.people.iter().cloned())
        .collect();
    idle.sort_by_key(|r| r.name.to_lowercase());
    if !state.show_all || !agents {
        return idle;
    }
    let mut chats: Vec<HubRow> = port
        .roster_agents()
        .iter()
        .filter(|a| !a.janitor && (needle.is_empty() || display_name(a).to_lowercase().contains(&needle)))
        .map(|a| HubRow {
            key: format!("agent:{}", a.session),
            name: display_name(a).to_owned(),
            session: a.session.clone(),
            subtitle: port.session_tier_label(a).unwrap_or_else(|| {
                antigravity_label(&a.backend).map_or(a.backend.as_str(), |label| label).to_owned()
            }),
            in_chat: true,
            team: false,
        })
        .collect();
    chats.sort_by_key(|r| r.name.to_lowercase());
    idle.extend(chats);
    idle
}

pub fn selected_row(port: &dyn LaunchDataPort, state: &HubState) -> Option<HubRow> {
    hub_rows(port, state)
        .into_iter()
        .find(|r| r.key == state.selected_key)
}

pub fn starting(port: &dyn LaunchDataPort, state: &HubState) -> bool {
    state.submitting || !port.starting_contact().is_empty()
}

pub fn can_confirm(port: &dyn LaunchDataPort, state: &HubState) -> bool {
    if starting(port, state) || state.choosing_directory || state.pending_launch.is_some() {
        return false;
    }
    if !state.new_contact && selected_row(port, state).is_some_and(|row| row.team) {
        return true;
    }
    if !port.connected() {
        return false;
    }
    let has_backend = provider_index(port, &state.backend).is_some();
    if state.new_contact {
        has_backend && !state.name.trim().is_empty()
    } else {
        selected_row(port, state).is_some_and(|row| row.in_chat || has_backend)
    }
}

pub fn ready_to_launch(port: &dyn LaunchDataPort, backend: &str) -> bool {
    port.connected() && (backend != ANTIGRAVITY_ACP || !port.model_catalog_pending())
}

/// Directory picker choices: `"~"` until the Host answers an empty query;
/// nothing while a typed query is pending.
pub fn directory_choices(
    port: &dyn LaunchDataPort,
    directory_query: &str,
    timer_running: bool,
) -> Vec<(String, String)> {
    let typed = !directory_query.trim().is_empty();
    let home = || {
        if typed {
            Vec::new()
        } else {
            vec![("~".to_owned(), "~".to_owned())]
        }
    };
    if !port.connected() || timer_running || port.launch_directories_loading() {
        return home();
    }
    let found: Vec<(String, String)> = port
        .launch_directories()
        .iter()
        .filter_map(Value::as_object)
        .map(|o| {
            let path = json::string(o, "path");
            let label = json::string(o, "label");
            (path.clone(), if label.is_empty() { path } else { label })
        })
        .filter(|(path, _)| !path.is_empty())
        .collect();
    if found.is_empty() { home() } else { found }
}

pub fn format_model_summary(
    models: &[(String, String)],
    efforts: &[(String, String)],
    model: &str,
    effort: &str,
) -> String {
    let find_label = |list: &[(String, String)], id: &str| {
        list.iter()
            .find(|(i, _)| i == id)
            .map(|(_, l)| l.clone())
            .unwrap_or_else(|| id.to_owned())
    };
    // i18n: New Session dialog, model and effort choice: the backend's own default (noun-like choice)
    let model_label = if model.is_empty() && !models.iter().any(|(id, _)| id.is_empty()) {
        // i18n: New session, option to use the provider's default model
        tr!("model" => "Default")
    } else {
        find_label(models, model)
    };
    if effort.is_empty() {
        model_label
    } else {
        format!("{model_label}, {}", crate::mentions::effort_name(efforts, effort))
    }
}

fn looking_for_people() -> String {
    // i18n: New chat dialog, while colleagues are being looked up
    tr!("Looking for people…")
}

pub fn project_hub(
    port: &dyn LaunchDataPort,
    state: &HubState,
    directory_timer_running: bool,
) -> HubViewModel {
    let offered = providers(port);
    let provider_idx = offered
        .iter()
        .position(|(id, _)| *id == state.backend)
        .map_or(-1, |i| i as i32);
    let tiered = state.backend == GATEWAY;
    let catalog = port.models_for_backend(&state.backend);
    let models = if tiered { choices(&catalog) } else { personal_models(&catalog) };
    let efforts = choices(&port.efforts_for_model(&state.backend, &state.model));
    let model_index = models
        .iter()
        .position(|(id, _)| *id == state.model)
        .map_or(if tiered { -1 } else { 0 }, |i| i as i32);
    let effort_index = efforts
        .iter()
        .position(|(id, _)| *id == state.effort)
        .map_or(if tiered { -1 } else { 0 }, |i| i as i32 + i32::from(!tiered));

    let (model_ids, model_labels) = models.into_iter().unzip();
    let (effort_ids, effort_labels) = (!tiered)
        // i18n: New chat, effort picker option to use the provider default
        .then(|| (String::new(), tr!("model" => "Default")))
        .into_iter()
        .chain(efforts)
        .unzip();

    let folders = directory_choices(port, &state.directory_query, directory_timer_running);
    let loading = directory_timer_running || port.launch_directories_loading();
    // i18n: New Session dialog, folder list: nothing matches what was typed
    let directory_empty = if port.connected() && !loading && folders.is_empty() {
        // i18n: New session, empty state when directory search returns no matches
        tr!("No matching directories")
    } else {
        String::new()
    };
    let directory_current = if folders.is_empty() {
        -1
    } else {
        state.directory_index.min(folders.len() - 1) as i32
    };
    let directory_rows = folders
        .into_iter()
        .map(|(path, label)| DirRowVm { path, label })
        .collect();

    let rows = hub_rows(port, state);
    let selected_key = if rows.iter().any(|r| r.key == state.selected_key) {
        state.selected_key.clone()
    } else {
        rows.first().map(|r| r.key.clone()).unwrap_or_default()
    };
    let current_pos = rows.iter().position(|r| r.key == selected_key);
    // Said once: where the rows will be, or under those that are there.
    let looking = state.looking && state.people.is_empty();
    let people_note = if state.people_problem.is_empty() && looking && !rows.is_empty() {
        looking_for_people()
    } else {
        state.people_problem.clone()
    };
    let empty_text = if looking {
        looking_for_people()
    } else if !state.query.is_empty() && state.people_offered {
        // i18n: New chat dialog, list of agents and people: nothing matches what was typed
        tr!("No agent or person matches")
    } else if !port.connected() && state.people_offered {
        // i18n: New chat dialog without a connected computer: you are the only one in your organizations
        tr!("Nobody else is in your organizations yet")
    } else if !state.query.is_empty() {
        // i18n: New Session dialog, agent list: nothing matches what was typed
        tr!("No agent matches")
    } else if state.show_all {
        // i18n: New Session dialog, agent list: there are no saved agents
        tr!("No agents")
    } else {
        // i18n: New Session dialog, agent list: every agent already has a chat; Show all is a toggle in the dialog
        tr!("Every agent is in a chat. Show all to open one")
    };
    let person_chosen = !state.new_contact && current_pos.is_some_and(|i| rows[i].team);
    let in_chat = person_chosen || current_pos.is_some_and(|i| rows[i].in_chat);
    let confirm_label = if starting(port, state) {
        // i18n: New Session dialog, confirm button while the agent starts
        tr!("Starting…")
    } else if !state.new_contact && in_chat {
        // i18n: New Session dialog, confirm button: open the agent's existing chat (imperative)
        tr!("Open chat")
    } else {
        // i18n: New Session dialog, confirm button: start a new chat (imperative)
        tr!("Create chat")
    };
    let mut state_for_confirm = state.clone();
    state_for_confirm.selected_key = selected_key.clone();
    let can_confirm_now = can_confirm(port, &state_for_confirm);

    HubViewModel {
        connected: port.connected(),
        providers: offered
            .iter()
            .map(|(id, label)| ProviderChipVm {
                id: id.clone(),
                label: label.clone(),
            })
            .collect(),
        provider_index: provider_idx,
        model_ids,
        model_labels,
        model_index,
        effort_ids,
        effort_labels,
        effort_index,
        directory: state.directory.clone(),
        choosing_directory: state.choosing_directory,
        directory_empty,
        directory_current,
        directory_rows,
        show_all: state.show_all,
        new_contact: state.new_contact,
        selected_key,
        current: current_pos.map_or(-1, |i| i as i32),
        empty_text,
        people_note,
        confirm_label,
        can_confirm: can_confirm_now,
        person_chosen,
        rows: rows
            .into_iter()
            .map(|r| ContactCardVm {
                initial: initial(&r.name),
                key: r.key,
                name: r.name,
                subtitle: r.subtitle,
                in_chat: r.in_chat,
                team: r.team,
            })
            .collect(),
        error: port.error().to_owned(),
    }
}

/// Label each folder with its shortest unambiguous suffix across both
/// lists. A favorite can also be suggested. Keep its exact Host path for
/// the tooltip and for selection, including any trailing slash.
fn workspace_choices(suggestions: &[String], favorites: &[String]) -> (Vec<DirRowVm>, Vec<DirRowVm>) {
    use std::collections::{HashMap, HashSet};
    let mut counts = HashMap::new();
    let mut seen = HashSet::new();
    for path in suggestions.iter().chain(favorites) {
        let path = path.trim_end_matches('/');
        if seen.insert(path) {
            *counts.entry(path).or_insert(0usize) += 1;
            for (i, _) in path.match_indices('/') {
                *counts.entry(&path[i + 1..]).or_insert(0usize) += 1;
            }
        }
    }
    let row = |path: &String| {
        let trimmed = path.trim_end_matches('/');
        let label = trimmed.rmatch_indices('/')
            .map(|(i, _)| &trimmed[i + 1..])
            .find(|part| counts.get(part) == Some(&1))
            .unwrap_or(if trimmed.is_empty() { path.as_str() } else { trimmed });
        DirRowVm { path: path.clone(), label: label.to_owned() }
    };
    (suggestions.iter().map(row).collect(), favorites.iter().map(row).collect())
}

pub fn project_start(port: &dyn LaunchDataPort, state: &StartState) -> StartViewModel {
    let (suggestions, favorites) = workspace_choices(&port.directory_suggestions(), &port.favorite_paths());
    let backends = providers(port);
    let resolved_backend =
        if (port.managed() || antigravity_label(&state.backend).is_none()) && !backends.iter().any(|(id, _)| *id == state.backend) {
            backends.first().map(|b| b.0.clone()).unwrap_or_default()
        } else {
            state.backend.clone()
        };
    let models = raw_choices(&port.models_for_backend(&resolved_backend));
    let efforts = raw_choices(&port.efforts_for_model(&resolved_backend, &state.model));
    let index = |list: &[(String, String)], id: &str| {
        list.iter().position(|(i, _)| i == id).map_or(0, |i| i as i32)
    };
    let mcp_servers = if resolved_backend == "claude" {
        port.available_mcp_servers()
            .iter()
            .map(server_name)
            .filter(|n| !n.is_empty())
            .map(|name| McpChoiceVm {
                on: state.mcp_servers.contains(&name),
                name,
            })
            .collect()
    } else {
        Vec::new()
    };
    let past = port.past_sessions();
    let past_current = past
        .iter()
        .position(|p| !state.past_session_id.is_empty() && past_id(p) == state.past_session_id)
        .map_or(-1, |i| i as i32);
    let past_sessions = past
        .iter()
        .filter_map(Value::as_object)
        .map(|p| {
            let title = ["title", "preview", "id", "session_id"]
                .iter()
                .map(|k| json::string(p, k))
                .find(|t| !t.is_empty())
                .unwrap_or_default();
            PastRowVm {
                title,
                cwd: json::string(p, "cwd"),
            }
        })
        .collect();

    let backend_index = backends
        .iter()
        .position(|(id, _)| *id == resolved_backend)
        .map_or(-1, |i| i as i32);
    let model_index = index(&models, &state.model);
    let effort_index = index(&efforts, &state.effort);
    let (backend_ids, backend_labels) = backends.into_iter().unzip();
    let (model_ids, model_labels) = models.into_iter().unzip();
    let (effort_ids, effort_labels) = efforts.into_iter().unzip();
    StartViewModel {
        backend_index,
        backend_ids,
        backend_labels,
        model_index,
        model_ids,
        model_labels,
        effort_index,
        effort_ids,
        effort_labels,
        can_resume: port.backend_supports_resume(&resolved_backend),
        can_fork: port.backend_supports_fork(&resolved_backend),
        resolved_backend,
        relaunch: !state.replace_session.is_empty(),
        suggestions,
        favorites,
        mcp_servers,
        mode: state.mode.clone(),
        past_current,
        past_sessions,
        past_loading: port.past_sessions_loading(),
        past_ready: state.mode == "fresh" || past_current >= 0,
        error: port.error().to_owned(),
    }
}

pub fn instant_persona_list(port: &dyn LaunchDataPort) -> Vec<String> {
    // i18n: New session, first option in the persona list, lets the app choose
    let mut list = vec![tr!("Auto")];
    let mut idle: Vec<String> = port
        .matching_contacts("")
        .iter()
        .filter_map(Value::as_object)
        .map(|c| json::string(c, "name"))
        .filter(|n| !n.is_empty())
        .collect();
    idle.sort_by_key(|n| n.to_lowercase());
    list.extend(idle);
    list
}

pub fn instant_model_pill(
    port: &dyn LaunchDataPort,
    backend: &str,
    model: &str,
    effort: &str,
) -> String {
    if backend == GATEWAY {
        return tier_label(port.launch_tiers(), model, "");
    }
    let mut models = personal_models(&port.models_for_backend(backend));
    // In the picker "Default" stands under "Model"; alone it must say what it is.
    // i18n: Model picker, the provider's default model (adjective-like choice)
    let bare = tr!("model" => "Default");
    for (_, label) in models.iter_mut().filter(|(id, label)| id.is_empty() && (*label == bare || label == "Default")) {
        // i18n: New chat, the model pill while the provider's own default model is used (noun phrase)
        *label = tr!("Default model");
    }
    let efforts = choices(&port.efforts_for_model(backend, model));
    format_model_summary(&models, &efforts, model, effort)
}

pub fn project_instant(
    port: &dyn LaunchDataPort,
    backend: &str,
    model: &str,
    effort: &str,
    directory: &str,
    persona: &str,
) -> InstantViewModel {
    let resolved_backend = if backend.is_empty() || (port.managed() && provider_index(port, backend).is_none()) {
        default_backend_for(port)
    } else {
        backend.to_owned()
    };
    let resolved_directory = if directory.is_empty() || directory == "~" {
        let last = port.last_working_directory();
        if !last.is_empty() {
            last
        } else {
            "~".to_owned()
        }
    } else {
        directory.to_owned()
    };
    let offered = providers(port);
    let backend_label = offered
        .iter()
        .find(|(id, _)| *id == resolved_backend)
        .map(|(_, l)| l.clone())
        .or_else(|| antigravity_label(&resolved_backend).map(str::to_owned))
        .filter(|l| !l.is_empty())
        .unwrap_or_else(|| {
            if resolved_backend.is_empty() {
                // i18n: New session, label when no specific provider was selected
                tr!("Default")
            } else {
                resolved_backend.clone()
            }
        });
    let model_label = instant_model_pill(port, &resolved_backend, model, effort);
    let backend_label = if resolved_backend == GATEWAY { model_label.clone() } else { backend_label };
    let personas = instant_persona_list(port);
    let p_index = if persona.is_empty() {
        0
    } else {
        personas.iter().position(|p| p == persona).unwrap_or(0)
    };
    let resolved_persona = if p_index == 0 {
        String::new()
    } else {
        persona.to_owned()
    };
    InstantViewModel {
        connected: port.connected(),
        resolved_backend,
        directory_short: path_label(&resolved_directory),
        resolved_directory,
        resolved_persona,
        backend_label,
        model_label,
        personas,
        persona_index: p_index as i32,
    }
}

#[cfg(test)]
#[path = "launch_tests.rs"]
mod tests;
