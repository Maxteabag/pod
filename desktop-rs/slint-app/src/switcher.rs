//! Ctrl+K ranks commands and settings, then lists matching saved Hosts.
//! Chat search, recent chats and idle contacts each have their own mode.
//! The selection survives a refresh by identity.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use clarp_core::features::DesktopFeatureRegistry;
use clarp_core::protocol::{Agent, display_name};
use clarp_engine::Engine;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Agent,
    /// A teammate; the target is what the window calls their chat.
    Person,
    Command,
    /// An idle contact to start (launch dialogs).
    Contact,
    /// A message found by message search (`search_view.rs`): the target is
    /// its chat and id, the detail its snippet as Markdown.
    Message,
    /// A saved Host to switch to; the target is its address.
    Host,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub kind: Kind,
    /// The session (agent) or action (command).
    pub target: String,
    pub label: String,
    pub detail: String,
    pub key: String,
    pub group: &'static str,
    /// What it does, one line (commands and settings).
    pub description: String,
    pub aliases: &'static [&'static str],
    /// A setting's current value ("On", "Paper").
    pub value: String,
    /// The catalogue id it is described by; its place breaks ties.
    pub entry: &'static str,
}

impl Kind {
    fn name(&self) -> &'static str {
        match self {
            Self::Agent => "Agent",
            Self::Person => "Person",
            Self::Command => "Command",
            Self::Contact => "Contact",
            Self::Message => "Message",
            Self::Host => "Host",
        }
    }
}

impl Item {
    pub fn key_of(&self) -> String {
        [self.kind.name(), ":", self.target.as_str()].concat()
    }

    pub fn message(target: String, label: String, snippet: String) -> Self {
        Item {
            kind: Kind::Message,
            target,
            label,
            detail: snippet,
            key: String::new(),
            group: "message",
            description: String::new(),
            aliases: &[],
            value: String::new(),
            entry: "",
        }
    }
}

/// A command or setting `id` as the catalogue describes it.
fn described(id: &str, target: String, key: &str) -> Item {
    let entry = crate::catalogue::find(id);
    Item {
        kind: Kind::Command,
        target,
        label: entry.map_or_else(|| id.to_owned(), |e| e.label_text()),
        detail: String::new(),
        key: key.into(),
        group: entry.map_or("view", |e| e.group),
        description: entry.map_or_else(String::new, |e| e.description_text()),
        aliases: entry.map_or(&[][..], |e| e.aliases),
        value: String::new(),
        entry: entry.map_or("", |e| e.id),
    }
}

fn command(action: &str, key: &str) -> Item {
    described(action, action.into(), key)
}

/// About the agent of the open chat, so there are none where it is with a person.
const OF_AGENTS: &[&str] = &[
    "rename-agent", "agent-terminal", "send-queued", "toggle-queue", "show-work", "chat-view", "fork-message", "saved-chats", "agent-processes", "release-agent",
];

/// What the commands depend on.
#[derive(Debug, Clone, Default)]
pub struct Toggles {
    pub preview_versions: bool,
    /// The open chat is with a person.
    pub teammate: bool,
    /// What was recorded in a call there waits to become text.
    pub recorded: bool,
    /// The queue strip shows: its command says Hide queue, else Show queue.
    pub queue_shown: bool,
    /// Commands owned by currently inactive optional features (from [`DesktopFeatureRegistry`]).
    pub inactive_commands: HashSet<&'static str>,
}

impl Toggles {
    pub fn from_registry(
        registry: &DesktopFeatureRegistry,
        preview_versions: bool,
        queue_shown: bool,
    ) -> Self {
        Self {
            preview_versions,
            queue_shown,
            teammate: false,
            recorded: false,
            inactive_commands: registry.inactive_command_ids(),
        }
    }
}

/// The commands; the settings come from the settings page (`settings`).
pub fn commands(toggles: Toggles) -> Vec<Item> {
    let mut rows: Vec<Item> = [
        ("edit-keymap", "Ctrl+Alt+,"),
        ("choose-font", ""),
        ("reset-font", ""),
        ("new-workspace", "Ctrl+T"),
        ("next-workspace", "Ctrl+Tab"),
        ("previous-workspace", "Ctrl+Shift+Tab"),
        ("close-workspace", "Ctrl+W"),
        ("quick-new-agent", "Ctrl+Shift+N"),
        ("rename-agent", "F2"),
        ("new", "Ctrl+N"),
        ("preview-versions", ""),
        ("new-contact", "Ctrl+Alt+N"),
        ("agent-terminal", "Ctrl+Alt+T"),
        ("split-right", "Ctrl+Alt+V"),
        ("split-down", "Ctrl+Alt+S"),
        ("close-pane", "Ctrl+Alt+X"),
        ("zoom", "Ctrl+Alt+Z"),
        ("toggle-zen-reading", ""),
        ("balance", "Ctrl+Alt+="),
        ("chat-zoom-in", "Ctrl+="),
        ("chat-zoom-out", "Ctrl+-"),
        ("chat-zoom-reset", "Ctrl+0"),
        ("ui-larger", "Ctrl+Alt+PageUp"),
        ("ui-smaller", "Ctrl+Alt+PageDown"),
        ("ui-reset", "Ctrl+Alt+0"),
        ("send-queued", "Ctrl+Shift+Enter"),
        ("toggle-queue", ""),
        ("list-all", ""),
        ("list-unread", ""),
        ("list-working", ""),
        ("list-needs-you", ""),
        ("list-done", ""),
        ("list-snoozed", ""),
        ("snooze-chat", ""),
        ("snooze-chat-hour", ""),
        ("snooze-chat-today", ""),
        ("snooze-chat-morning", ""),
        ("wake-chat", ""),
        ("list-rooms", ""),
        ("list-archive", ""),
        ("link-hints", "F"),
        ("open-in-browser", "B"),
        ("jump-latest", "Ctrl+End"),
        ("retry-message", "Ctrl+Alt+R"),
        ("dismiss-error", "Esc"),
        ("dismiss-layout-warning", "Esc"),
        ("keep-layout", "Ctrl+Shift+S"),
        ("change-directory", "Ctrl+Alt+D"),
        ("recent-agents", "Ctrl+R"),
        ("find-in-chat", "Ctrl+F"),
        ("search-messages", "Ctrl+Shift+F"),
        ("select-text", "V"),
        ("show-work", "W"),
        ("chat-view", "C"),
        ("fork-message", "Ctrl+Shift+B"),
        ("saved-chats", ""),
        ("list-watch", ""),
        ("copy-brief", ""),
        ("refresh", "F5"),
        ("refresh-agents", "Shift+F5"),
        ("agent-profile", "Ctrl+I"),
        ("agent-processes", "Ctrl+Shift+P"),
        ("chats", "Ctrl+1"),
        ("updates", "Ctrl+2"),
        ("artifacts-library", ""),
        ("uploads", ""),
        ("calls", ""),
        ("oracle", ""),
        ("meetings", ""),
        ("intentions", ""),
        ("dashboards", ""),
        ("organization", ""),
        ("settings", "Ctrl+,"),
        ("next-attention", "Ctrl+J"),
        ("next-agent", ""),
        ("previous-agent", ""),
        ("release-agent", "Ctrl+Shift+R"),
        ("stop-agent", "Ctrl+."),
        ("talk", "Ctrl+Shift+Space"),
        ("delete-recording", ""),
    ]
    .into_iter()
    .map(|(action, key)| command(action, key))
    .collect();
    rows.retain(|c| {
        (c.target != "preview-versions" || toggles.preview_versions)
            && (c.target != "delete-recording" || toggles.recorded)
            && !toggles.inactive_commands.contains(c.target.as_str())
            && !(toggles.teammate && OF_AGENTS.contains(&c.target.as_str()))
    });
    if let Some(profile) = rows.iter_mut().find(|c| toggles.teammate && c.target == "agent-profile") {
        // i18n: command palette, in a chat with a colleague: opens their profile (noun)
        profile.label = clarp_core::tr!("Profile");
        // i18n: command palette, the line under the command “Profile” of a colleague saying what it does
        profile.description = clarp_core::tr!("Opens the profile of the person this chat is with.");
        profile.aliases = &["person", "teammate", "contact", "about", "details", "mute", "shared"];
    }
    if let Some(queue) = rows.iter_mut().find(|c| c.target == "toggle-queue") {
        queue.label = if toggles.queue_shown {
            // i18n: command palette: hide the waiting messages (imperative)
            clarp_core::tr!("Hide queue")
        } else {
            // i18n: command palette: show the waiting messages (imperative)
            clarp_core::tr!("Show queue")
        };
    }
    rows
}

/// One row of the settings page: `(kind, id, label, detail, on)`.
pub type SettingRow = (String, String, String, String, bool);

/// Every row of the settings page that does something, as a switcher row
/// with its current value: Enter switches a toggle, opens a choice's picker
/// (`settingpicker:ID`) and runs an action.
pub fn settings(rows: &[SettingRow]) -> Vec<Item> {
    // Rows backed by existing commands or the palette itself.
    const COMMANDS: &[&str] = &["font", "reset-font", "key-bindings", "command-palette"];
    let mut items = Vec::new();
    for (kind, id, label, detail, on) in rows {
        if id.is_empty() || COMMANDS.contains(&id.as_str()) {
            continue;
        }
        let (target, value) = match kind.as_str() {
            "toggle" => (format!("settingrow:{id}:1"), if *on {
                // i18n: command palette, a switch setting's value (adjective)
                clarp_core::tr!("On")
            } else {
                // i18n: command palette, a switch setting's value (adjective)
                clarp_core::tr!("Off")
            }),
            "choice" | "number" => (format!("settingpicker:{id}"), detail.clone()),
            "action" if id == "theme-studio" => (id.clone(), String::new()),
            "action" => (format!("settingrow:{id}:1"), String::new()),
            _ => continue,
        };
        let mut item = described(id, target, "");
        // The page's own label (the Host's name for its connection).
        if crate::catalogue::find(id).is_none() || kind == "action" {
            item.label = label.clone();
        }
        item.value = value;
        if kind == "action" {
            item.detail = detail.clone();
        }
        items.push(item);
    }
    items
}

/// A choice's options as rows (`settingpick:ID:VALUE`), the current marked.
pub fn picker(id: &str, options: &[(String, String, String, bool)], query: &str) -> Vec<Item> {
    let compiled = clarp_presenter::settings::CompiledQuery::new(query);
    let mut rows: Vec<(u32, Item)> = options
        .iter()
        .filter_map(|(value, label, description, current)| {
            let score =
                clarp_presenter::settings::score_compiled(&compiled, label, &[], description)?;
            let item = Item {
                kind: Kind::Command,
                target: format!("settingpick:{id}:{value}"),
                label: label.clone(),
                detail: String::new(),
                key: String::new(),
                group: "settings",
                description: description.clone(),
                aliases: &[],
                // i18n: command palette, settings picker: marks the value in use (adjective)
                value: if *current { clarp_core::tr!("Current") } else { String::new() },
                entry: "",
            };
            Some((score, item))
        })
        .collect();
    rows.sort_by_key(|a| std::cmp::Reverse(a.0));
    rows.into_iter().map(|(_, item)| item).collect()
}

/// Commands and settings matching `query`, best first; ties keep the
/// catalogue's order. An empty query keeps them all in their own order.
pub fn rank(items: Vec<Item>, query: &str) -> Vec<Item> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return items;
    }
    let compiled = clarp_presenter::settings::CompiledQuery::new(trimmed);
    let exact = trimmed.to_lowercase();
    let is_english = clarp_core::i18n::current() == "en";
    let score_items = |items: &[Item], allow_fuzzy: bool| -> Vec<(u32, usize, usize)> {
        items
            .iter()
            .enumerate()
            .filter_map(|(idx, item)| {
                // Shown in the app's language; a catalogue entry is also found by its English words.
                let shown = clarp_presenter::settings::score_compiled_with_opts(
                    &compiled,
                    &item.label,
                    item.aliases,
                    &item.description,
                    item.group,
                    allow_fuzzy,
                );
                let entry = crate::catalogue::find(item.entry);
                let english = entry.as_ref().and_then(|e| {
                    if is_english
                        && e.label == item.label
                        && e.description == item.description
                        && e.aliases == item.aliases
                    {
                        None
                    } else {
                        clarp_presenter::settings::score_compiled_with_opts(
                            &compiled,
                            e.label,
                            e.aliases,
                            e.description,
                            "",
                            allow_fuzzy,
                        )
                    }
                });
                let mut score = shown.max(english)?;
                // An exact alias of a command (e.g. "jobs" -> Background processes) outranks a
                // non-leading word in a setting's label (e.g. "Background jobs done"), while staying
                // below a label that starts with the query.
                let is_command = !item.target.starts_with("settingrow:")
                    && !item.target.starts_with("settingpicker:");
                if is_command
                    && (item.aliases.iter().any(|a| a.eq_ignore_ascii_case(&exact))
                        || entry.as_ref().is_some_and(|e| {
                            e.aliases.iter().any(|a| a.eq_ignore_ascii_case(&exact))
                        }))
                {
                    score = score.max(950);
                }
                Some((score, crate::catalogue::order(item.entry), idx))
            })
            .collect()
    };
    // Exact pass first; a typo is forgiven only while nothing matches as typed.
    let mut scored = score_items(&items, false);
    if scored.is_empty() {
        scored = score_items(&items, true);
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut slots: Vec<Option<Item>> = items.into_iter().map(Some).collect();
    scored
        .into_iter()
        .filter_map(|(_, _, idx)| slots[idx].take())
        .collect()
}


fn chat_item(engine: &Engine, agent: &Agent) -> Item {
    let preview = agent.last_message_preview.as_ref().and_then(clarp_core::chat_preview::line);
    let detail = crate::view::one_line(preview.as_deref().unwrap_or(&agent.last_message));
    // Keep same-named chats on different Hosts distinguishable.
    let detail = match (agent.host.is_empty(), detail.is_empty()) {
        (true, _) => detail,
        (false, true) => agent.host.clone(),
        (false, false) => format!("{}, {detail}", agent.host),
    };
    let unread = agent.unread && !crate::triage::is_snoozed(engine, &agent.session);
    Item {
        kind: Kind::Agent,
        target: agent.session.clone(),
        label: display_name(agent).to_owned(),
        detail,
        key: String::new(),
        group: if unread { "unread" } else if agent.busy { "active" } else { "agent" },
        description: String::new(),
        aliases: &[],
        value: String::new(),
        entry: "",
    }
}

fn matches_chat(agent: &Agent, needle: &str) -> bool {
    needle.is_empty()
        || [display_name(agent), &agent.session, &agent.working_directory].iter()
            .any(|field| clarp_presenter::settings::contains_ignore_case(field, needle))
}

fn chat_rank(agent: &Agent, needle: &str) -> u8 {
    if needle.is_empty() { 0 } else { clarp_core::roster::switcher_rank(display_name(agent), &agent.session, needle) }
}

/// A teammate whose name fits what was typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    /// What the window calls their chat.
    pub chat: String,
    pub name: String,
    pub detail: String,
    pub unread: bool,
    /// When their chat was last opened, 0 for never.
    pub visited_ms: i64,
    /// It is the one that is open.
    pub open: bool,
}

impl Person {
    fn rank(&self, needle: &str) -> u8 {
        if needle.is_empty() { 0 } else { clarp_core::roster::switcher_rank(&self.name, "", needle) }
    }
}

fn person_item(person: Person) -> Item {
    Item {
        kind: Kind::Person,
        target: person.chat,
        label: person.name,
        detail: person.detail,
        key: String::new(),
        group: if person.unread { "unread" } else { "agent" },
        description: String::new(),
        aliases: &[],
        value: String::new(),
        entry: "",
    }
}

/// Global search includes helpers. Teammates stand among the agents, the
/// better match first.
pub fn chats(engine: &Engine, people: Vec<Person>, query: &str) -> Vec<Item> {
    let needle = query.trim().to_lowercase();
    let agents = engine.roster().agents().iter().filter(|a| matches_chat(a, &needle));
    let mut rows: Vec<(u8, Item)> = agents.map(|a| (chat_rank(a, &needle), chat_item(engine, a))).collect();
    rows.extend(people.into_iter().map(|person| (person.rank(&needle), person_item(person))));
    rows.sort_by_key(|(rank, _)| *rank);
    rows.into_iter().map(|(_, item)| item).collect()
}

/// Ctrl+R leaves out the open chat so Enter goes back to the previous one.
pub fn recent(engine: &Engine, visits: &[(i64, String)], people: Vec<Person>, query: &str) -> Vec<Item> {
    let needle = query.trim().to_lowercase();
    let agents = recent_chats(engine.roster().agents(), engine.selected_session(), visits, &needle);
    let agents = agents.into_iter().map(|(place, a)| ((place.0, place.1, place.2, place.3.to_owned()), chat_item(engine, a)));
    let people = people.into_iter().filter(|person| !person.open && (!needle.is_empty() || person.visited_ms > 0));
    let people = people.map(|person| {
        let place = (person.visited_ms == 0, person.rank(&needle), Reverse(person.visited_ms), person.name.to_lowercase());
        (place, person_item(person))
    });
    let mut rows: Vec<_> = agents.chain(people).collect();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    rows.into_iter().map(|(_, item)| item).collect()
}

/// Whether it was never opened, how well it fits, when it was last opened,
/// and its name.
type Recency<'a> = (bool, u8, Reverse<i64>, &'a str);

fn recent_chats<'a>(agents: &'a [Agent], selected: &str, visits: &[(i64, String)], needle: &str) -> Vec<(Recency<'a>, &'a Agent)> {
    let visits: HashMap<_, _> = visits.iter().map(|(at, session)| (session.as_str(), *at)).collect();
    let mut rows: Vec<_> = agents.iter()
        .filter(|a| a.session != selected && a.is_personal_chat())
        .filter(|a| if needle.is_empty() { visits.contains_key(a.session.as_str()) } else { matches_chat(a, needle) })
        .map(|a| {
            // Search expands beyond history. Rank matches within each group and
            // break ties without relying on the roster's background activity order.
            let visit = visits.get(a.session.as_str());
            ((visit.is_none(), chat_rank(a, needle), Reverse(visit.copied().unwrap_or(0)), a.session.as_str()), a)
        })
        .collect();
    rows.sort_by_key(|(place, _)| *place);
    rows
}

// ---- launch dialogs
/// Idle contacts matching `query`, each started with the quick-start backend.
pub fn contacts(engine: &Engine, query: &str) -> Vec<Item> {
    let backend = engine.quick_start_backend();
    let usual = Some(engine.last_backend()).filter(|b| !b.is_empty()).unwrap_or_else(|| "claude".into());
    // The provider is named only when it is not the usual one.
    let provider = if engine.uses_tiers("", &backend) || backend == usual { "" } else { clarp_core::protocol::backend_name(&backend) };
    engine
        .matching_contacts(query)
        .iter()
        .filter_map(|c| c.get("name").and_then(|n| n.as_str()))
        .map(|name| Item {
            kind: Kind::Contact,
            target: name.to_owned(),
            label: name.to_owned(),
            detail: provider.to_owned(),
            key: String::new(),
            group: "contact",
            description: String::new(),
            aliases: &[],
            value: String::new(),
            entry: "",
        })
        .collect()
}

/// The saved Hosts other than the one in use, matching `query` by name or
/// address, most recently used first.
pub fn hosts(engine: &Engine, query: &str) -> Vec<Item> {
    let needle = query.trim().to_lowercase();
    let current = engine.base_url().to_owned();
    engine
        .saved_hosts()
        .into_iter()
        .filter(|host| host.url != current)
        .filter(|host| needle.is_empty() || [host.label(), host.url.clone()].iter().any(|f| f.to_lowercase().contains(&needle)))
        .map(|host| Item {
            kind: Kind::Host,
            // i18n: command palette, row that switches to another saved computer (imperative); {} is the computer's name
            label: clarp_core::tr!("Switch to {}", host.label()),
            detail: host.url.clone(),
            target: host.url,
            key: String::new(),
            group: "host",
            description: String::new(),
            aliases: &[],
            value: String::new(),
            entry: "",
        })
        .collect()
}

/// Ctrl+K searches only commands, settings and saved Hosts.
pub fn results(engine: &Engine, query: &str, toggles: Toggles, rows: &[SettingRow]) -> Vec<Item> {
    let offered = |item: &Item| match item.target.as_str() {
        "fork-message" => engine.branches_offered(engine.selected_session()),
        "saved-chats" => engine.history_offered(engine.selected_session()),
        _ => true,
    };
    let items = commands(toggles).into_iter().filter(offered).chain(settings(rows)).collect();
    rank(items, query).into_iter().chain(hosts(engine, query)).collect()
}

/// The row to select after a rebuild: the one selected before, else the first.
pub fn keep_selection(results: &[Item], selected_key: &str) -> i32 {
    if results.is_empty() {
        return -1;
    }
    // Split once. A target may itself be a Host URL or a compound key.
    // Rebuilding a large list must not allocate a formatted ID per row.
    let Some((kind, target)) = selected_key.split_once(':') else { return 0 };
    results.iter().position(|item| item.target == target && item.kind.name() == kind).unwrap_or(0) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(session: &str) -> Agent {
        Agent { session: session.into(), persona: session.into(), ..Agent::default() }
    }

    fn found<'a>(agents: &'a [Agent], selected: &str, visits: &[(i64, String)], needle: &str) -> Vec<&'a Agent> {
        recent_chats(agents, selected, visits, needle).into_iter().map(|(_, agent)| agent).collect()
    }

    fn desktop() -> Engine {
        Engine::new(clarp_engine::Config {
            base_url: "https://current.invalid".into(),
            token: "fixture".into(),
            settings: clarp_core::settings::Settings::in_memory(),
            workspace_store: None,
            keyring: false,
            transcript_cache: None,
            form_events: None,
        }, || {}).unwrap()
    }

    #[test]
    fn teammates_stand_among_the_chats_one_was_in_last() {
        let person = |chat: &str, name: &str, visited_ms: i64| Person {
            chat: chat.into(), name: name.into(), detail: "Team member, org-alpha".into(), unread: false, visited_ms, open: false,
        };
        let engine = desktop();
        let people = vec![person("teammate:0", "bob", 30), person("teammate:1", "carol", 0), Person { open: true, ..person("teammate:2", "dave", 40) }];
        let names = |items: Vec<Item>| items.into_iter().map(|item| item.label).collect::<Vec<_>>();
        assert_eq!(names(recent(&engine, &[], people.clone(), "")), ["bob"], "neither the open chat nor one that was never opened");
        let found = vec![person("teammate:3", "bobby", 0), person("teammate:4", "abbot", 0), person("teammate:0", "my bob", 30)];
        assert_eq!(names(recent(&engine, &[], found.clone(), "  BoB ")), ["my bob", "bobby", "abbot"], "where one was before comes first");
        assert_eq!(names(chats(&engine, found, " bOB  ")), ["bobby", "my bob", "abbot"], "the better match");
        let row = &recent(&engine, &[], people, "")[0];
        assert_eq!((&row.kind, row.target.as_str(), row.key_of().as_str()), (&Kind::Person, "teammate:0", "Person:teammate:0"));
    }

    #[test]
    fn recent_excludes_helpers_and_non_personal_chats_even_with_stale_visits() {
        let roster = [
            chat("test-open"), chat("test-previous"),
            Agent { role: "helper".into(), ..chat("test-orphan") },
            Agent { parent_agent_id: "parent".into(), ..chat("test-child") },
            Agent { helper_chat: true, ..chat("test-moved") },
            Agent { role: "internal".into(), ..chat("test-internal") },
            Agent { quiet: true, ..chat("test-quiet") },
            Agent { janitor: true, ..chat("test-janitor") },
            Agent { archived: true, ..chat("test-archived") },
        ];
        let visits: Vec<_> = roster.iter().map(|a| (1, a.session.clone())).collect();
        for query in ["", "test"] {
            assert_eq!(found(&roster, "test-open", &visits, query), [&roster[1]]);
        }
    }

    #[test]
    fn recent_requires_personal_history_until_search_and_ranks_matches_within_groups() {
        let roster = [
            Agent { last_activity: i64::MAX, busy: true, ..chat("team") },
            chat("my-team"), chat("team-alpha"), chat("other-team"),
        ];
        assert!(found(&roster, "", &[], "").is_empty());
        let visits = [(9, "my-team".into()), (4, "team-alpha".into())];
        assert_eq!(found(&roster, "", &visits, ""), [&roster[1], &roster[2]]);
        assert_eq!(found(&roster, "my-team", &visits, ""), [&roster[2]]);
        assert_eq!(found(&roster, "", &visits, "team"),
            [&roster[2], &roster[1], &roster[0], &roster[3]]);
        assert_eq!(found(&roster, "", &visits, "other"), [&roster[3]]);
    }

    fn row(kind: &str, id: &str, label: &str, detail: &str, on: bool) -> SettingRow {
        (kind.to_owned(), id.to_owned(), label.to_owned(), detail.to_owned(), on)
    }

    #[test]
    fn artifact_opens_the_library_before_related_commands_and_hosts() {
        let mut prefs = clarp_core::settings::Settings::in_memory();
        prefs.set(clarp_core::hosts::KEY, serde_json::json!([{"name":"Artifacts Host","url":"https://artifacts.invalid"}]));
        let engine = Engine::new(clarp_engine::Config {
            base_url: "https://current.invalid".into(),
            token: "fixture".into(),
            settings: prefs,
            workspace_store: None,
            keyring: false,
            transcript_cache: None,
            form_events: None,
        }, || {}).unwrap();
        let settings = [row("toggle", "example", "Open artifact previews", "", false)];
        for query in ["artifact", " ArtIFActs "] {
            let hits = results(&engine, query, Toggles::default(), &settings);
            assert_eq!(hits[0].target, "artifacts-library");
            assert!(hits.iter().any(|item| item.kind == Kind::Host));
            assert!(hits.iter().all(|item| matches!(item.kind, Kind::Command | Kind::Host)));
        }
    }

    #[test]
    fn commands_filter_by_every_term() {
        let rows = commands(Toggles::default());
        let split = rank(rows.clone(), "split right");
        assert_eq!(split.len(), 1);
        assert_eq!(split[0].target, "split-right");
        assert!(rows.iter().all(|c| c.target != "preview-versions"), "only where previews can install");
        assert!(commands(Toggles { preview_versions: true, ..Toggles::default() }).iter().any(|c| c.target == "preview-versions"));
        // A person has no queue, terminal or processes, and a profile of their own.
        let with_a_person = commands(Toggles { teammate: true, ..Toggles::default() });
        assert!(OF_AGENTS.iter().all(|gone| rows.iter().any(|c| c.target == *gone) && with_a_person.iter().all(|c| c.target != *gone)));
        assert!(with_a_person.iter().all(|c| c.target != "delete-recording"), "only while something waits to become text");
        assert_eq!(rank(with_a_person, "person")[0].label, "Profile");
        let recorded = commands(Toggles { teammate: true, recorded: true, ..Toggles::default() });
        assert_eq!(rank(recorded, "delete recording")[0].target, "delete-recording");
    }

    #[test]
    fn background_processes_are_found_by_what_one_calls_them() {
        let rows = commands(Toggles::default());
        for query in ["processes", "jobs", "background", "tasks", "running", "helpers", "kill", "stop job", "output", "logs"] {
            let top = rank(rows.clone(), query).into_iter().next().map(|i| i.target);
            assert_eq!(top.as_deref(), Some("agent-processes"), "{query:?}");
        }
        let row = rows.iter().find(|c| c.target == "agent-processes").expect("listed");
        assert_eq!((row.label.as_str(), row.key.as_str()), ("Background processes", "Ctrl+Shift+P"));
    }

    #[test]
    fn jobs_ranks_background_processes_above_notification_setting() {
        let rows: Vec<Item> = commands(Toggles::default())
            .into_iter()
            .chain(settings(&[
                row("toggle", "notify-job-done", "Background jobs done", "", true),
                row("toggle", "desktop-notifications", "Desktop notifications", "", true),
            ]))
            .collect();
        let top = rank(rows, "jobs").into_iter().next().expect("a hit");
        assert_eq!((top.target.as_str(), top.label.as_str(), top.key.as_str()), ("agent-processes", "Background processes", "Ctrl+Shift+P"));
    }

    #[test]
    fn zen_reading_is_searchable_by_name_and_purpose() {
        for query in ["zen", "reading", "focus", "distraction free"] {
            let rows = rank(commands(Toggles::default()), query);
            assert!(rows.iter().any(|row| row.target == "toggle-zen-reading" && row.label == "Reading mode"), "{query}");
        }
    }

    #[test]
    fn the_font_commands_are_in_the_palette() {
        let rows = commands(Toggles::default());
        let find = |target: &str| rows.iter().find(|c| c.target == target).map(|c| c.label.clone());
        assert_eq!(find("choose-font").as_deref(), Some("Choose font…"));
        assert_eq!(find("reset-font").as_deref(), Some("Reset font to theme default"));
    }

    #[test]
    fn the_queue_command_says_what_it_will_do() {
        let label = |queue_shown| commands(Toggles { queue_shown, ..Toggles::default() }).into_iter().find(|c| c.target == "toggle-queue").map(|c| c.label);
        assert_eq!(label(true).as_deref(), Some("Hide queue"));
        assert_eq!(label(false).as_deref(), Some("Show queue"));
    }

    #[test]
    fn every_command_is_described_with_aliases() {
        for item in commands(Toggles { preview_versions: true, recorded: true, ..Toggles::default() }) {
            let entry = crate::catalogue::find(&item.target);
            assert!(entry.is_some_and(|e| !e.description.is_empty() && e.aliases.len() >= 2), "{} ({}) needs a catalogue entry", item.label, item.target);
            assert_eq!(item.description, entry.map(|e| e.description).unwrap_or_default());
        }
    }

    #[test]
    fn every_settings_row_becomes_a_described_row_with_its_value() {
        let items = settings(&[
            row("section", "", "APPEARANCE", "", false),
            row("toggle", "nav-rail", "Activity bar", "", true),
            row("toggle", "timestamps", "Timestamps", "", false),
            row("choice", "voice-provider", "Voice engine", "Kokoro", false),
            row("action", "connection", "studio", "http://host, connected", false),
            row("action", "theme-studio", "Theme Studio", "", false),
            row("info", "", "Pod version on the computer", "1.0", false),
        ]);
        let shown: Vec<(&str, &str, &str)> = items.iter().map(|i| (i.target.as_str(), i.label.as_str(), i.value.as_str())).collect();
        assert_eq!(
            shown,
            [
                ("settingrow:nav-rail:1", "Activity bar", "On"),
                ("settingrow:timestamps:1", "Timestamps", "Off"),
                ("settingpicker:voice-provider", "Voice engine", "Kokoro"),
                ("settingrow:connection:1", "studio", ""),
                ("theme-studio", "Theme Studio", ""),
            ],
            "sections and information are left out; a choice opens its picker"
        );
        assert!(items[0].description.contains("far left"));
        assert_eq!(items[3].detail, "http://host, connected", "an action keeps its detail");
    }

    #[test]
    fn hide_ranks_the_activity_bar_among_the_commands() {
        let rows: Vec<Item> = commands(Toggles::default())
            .into_iter()
            .chain(settings(&[
                row("toggle", "timestamps", "Timestamps", "", false),
                row("toggle", "workspace-bar", "Workspace bar", "", true),
                row("toggle", "explorer", "Explorer", "", true),
                row("toggle", "nav-rail", "Activity bar", "", true),
                row("toggle", "chatheader", "Chat header", "", true),
                row("toggle", "auto-hide-input", "Auto-hide input bar when unfocused", "", false),
                row("choice", "activity", "Tool activity", "Grouped", false),
            ]))
            .collect();
        for query in ["hide", "collapse", "toggle", "colapse", "left bar", "icons", "rail"] {
            let top: Vec<String> = rank(rows.clone(), query).into_iter().take(3).map(|i| i.label).collect();
            assert!(top.iter().any(|l| l == "Activity bar"), "{query:?}: {top:?}");
        }
    }

    #[test]
    fn a_picker_lists_the_options_and_marks_the_current() {
        let options = [("paper".into(), "Paper".into(), "Warm light".into(), true), ("night".into(), "Night".into(), "Dark blue".into(), false)];
        let all = picker("reading-theme", &options, "");
        assert_eq!(all.iter().map(|i| i.target.as_str()).collect::<Vec<_>>(), ["settingpick:reading-theme:paper", "settingpick:reading-theme:night"]);
        assert_eq!(all[0].value, "Current");
        assert_eq!(picker("reading-theme", &options, "dark")[0].label, "Night", "the options' descriptions are searched too");
    }

    #[test]
    fn the_selection_survives_a_rebuild() {
        let a = Item { kind: Kind::Agent, target: "rachel".into(), label: "Rachel".into(), ..command("new", "") };
        let b = Item { target: "mike".into(), label: "Mike".into(), ..a.clone() };
        assert_eq!(keep_selection(&[a.clone(), b.clone()], &b.key_of()), 1);
        assert_eq!(keep_selection(&[b.clone(), a.clone()], &b.key_of()), 0, "the row moved; the selection follows it");
        assert_eq!(keep_selection(&[a], "Agent:gone"), 0);
        assert_eq!(keep_selection(&[], "x"), -1);
    }

    #[test]
    fn selection_distinguishes_kinds_and_preserves_the_whole_target() {
        let mut items = Vec::new();
        let target = "https://example.invalid:8443/team:Ø";
        for kind in [Kind::Command, Kind::Agent, Kind::Person, Kind::Contact, Kind::Message, Kind::Host] {
            let row = Item { kind, target: target.into(), ..command("new", "") };
            assert_eq!(row.key_of(), format!("{:?}:{target}", row.kind));
            items.push(row);
        }
        for (i, row) in items.iter().enumerate() {
            assert_eq!(keep_selection(&items, &row.key_of()), i as i32);
        }
        items.push(items[2].clone());
        assert_eq!(keep_selection(&items, &items[2].key_of()), 2);
        assert_eq!(keep_selection(&items, "Host:https"), 0);
        assert_eq!(keep_selection(&items, ""), 0);
        assert_eq!(keep_selection(&[], ""), -1);
    }

    #[test]
    fn disabled_module_commands_are_hidden_from_the_palette() {
        let registry = DesktopFeatureRegistry::from_catalog();
        let minimal = commands(Toggles::from_registry(&registry, false, false));
        for hidden in ["updates", "next-attention", "intentions", "dashboards", "organization", "talk"] {
            assert!(minimal.iter().all(|c| c.target != hidden), "{hidden} should be omitted when disabled");
        }
        assert!(minimal.iter().any(|c| c.target == "chats"), "core chats stays listed");
        assert!(minimal.iter().any(|c| c.target == "settings"), "core settings stays listed");
    }
}
