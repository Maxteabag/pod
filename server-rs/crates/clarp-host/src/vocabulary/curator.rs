//! What a recording's engine is told to listen for: the list a model curated for its agent's
//! chat ([`clarp_vocabulary::curator`]), and until there is one the list it curated for the whole
//! Host. The model is shown the agents' names and the words the user wrote down, and it alone
//! chooses among them: here a list is only read, stored and handed on. A recording takes what
//! is there and never waits for a list: one is made after it, in the background, for those that
//! follow.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use clarp_actor::conversation::{Page, Which};
use clarp_kernel::conversation::Entry;
use clarp_kernel::vocabulary::book::Book;
use clarp_kernel::vocabulary::guidance::{self, GLOSSARY_KEY, NAMES_KEY};
use clarp_vocabulary::curator::{self, Chat, Claim, Curated, HOST, Material};
use clarp_vocabulary::curator::{Role, Said};

use crate::config::EffectiveGateway;
use crate::edge::App;
use crate::features::janitor_defaults::{self, Tier};
use crate::fleet::{AgentRecord, Directory, Member};
use crate::heard::guidance::top_level_names;

/// How long a list may take. The usual one takes four seconds.
const WITHIN: Duration = Duration::from_secs(90);
/// The rows read of a chat (its tools' work is among them) for its own list, and for the Host's.
const ROWS: usize = 3_000;
const ROWS_FOR_THE_HOST: usize = 800;
/// Whether an agent's chat may be shown to the owner's own model account: not one that is
/// bound to a model provider of its own or works for an organization, nor one kept off cloud
/// speech.
fn may_be_shown(record: &AgentRecord) -> bool {
    !record.kept_apart() && record.speaks_to_cloud()
}

fn role_of(entry: &Entry) -> Option<(Role, &str)> {
    let said_by = |user: bool| if user { Role::User } else { Role::Incoming };
    match entry {
        Entry::Message(message) => Some((
            said_by(message.origin.is_user_send()),
            message.text.as_str(),
        )),
        Entry::Reply(reply) => Some((Role::Assistant, reply.text.as_str())),
        Entry::Imported(imported) => {
            let row = &imported.row;
            let text = row["text"].as_str()?;
            match row["role"].as_str()? {
                "assistant" => Some((Role::Assistant, text)),
                "user" => {
                    let origin = row["origin"].as_str().unwrap_or("");
                    let another = row["sender_agent_id"]
                        .as_str()
                        .is_some_and(|id| !id.is_empty())
                        || row["automated"] == true;
                    Some((said_by(!another && matches!(origin, "" | "user")), text))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn said_in(page: &Page) -> Vec<Said> {
    let mut said: Vec<Said> = page
        .entries
        .iter()
        .rev()
        .filter_map(|row| {
            let (role, text) = role_of(&row.entry)?;
            let text = text.trim();
            (!text.is_empty()).then(|| Said {
                role,
                text: text.to_string(),
                revision: row.revision,
            })
        })
        .collect();
    said.reverse();
    said
}

/// The names of an agent's folder, and of the folder it is in where that says something.
/// Nothing for the home directory.
fn folder(cwd: &Path, home: &Path) -> Vec<String> {
    if cwd.as_os_str().is_empty() || cwd == home || cwd == Path::new("/") {
        return Vec::new();
    }
    let name = |path: Option<&Path>| {
        Some(path?.file_name()?.to_string_lossy().into_owned()).filter(|name| !name.is_empty())
    };
    let above = cwd.parent().filter(|above| *above != home);
    let above = name(above);
    name(Some(cwd)).into_iter().chain(above).collect()
}

/// The names of what is in a folder, the first of them. Reads the disk.
fn contents(cwd: &Path) -> Vec<String> {
    let mut found: Vec<(String, PathBuf)> = std::fs::read_dir(cwd)
        .into_iter()
        .flatten()
        .flatten()
        .take(3_000)
        .map(|entry| {
            (
                entry.file_name().to_string_lossy().into_owned(),
                entry.path(),
            )
        })
        .filter(|(name, _)| !name.starts_with('.'))
        .collect();
    found.sort();
    found
        .into_iter()
        .map(|(name, path)| match path.file_stem() {
            Some(stem) if path.is_file() => stem.to_string_lossy().into_owned(),
            _ => name,
        })
        .collect()
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map_or_else(PathBuf::new, PathBuf::from)
}

/// The other agents the user talks to, for the model to choose from. None where the user turned
/// agent names off.
fn others(directory: &Directory, own: &str) -> Vec<String> {
    if !guidance::names_enabled(directory.setting(NAMES_KEY)) {
        return Vec::new();
    }
    let mut names = top_level_names(directory);
    names.retain(|name| name != own.trim());
    names
}

/// What the user wrote down for the engines, for the model to choose from: the glossary, the
/// packs assigned to this agent, and what was misheard before. The words written down for an
/// agent whose chat may not be shown are not shown either.
fn written(directory: &Directory, book: &Book, agent: &str) -> String {
    let words_for = |agent: &str| -> Vec<String> {
        let packs = book.assigned(agent).map_or_else(Vec::new, |(_, _, p)| p);
        let packs = packs.into_iter().filter(|pack| pack.enabled);
        packs.flat_map(|p| p.terms).map(|term| term.text).collect()
    };
    let hidden: HashSet<String> = directory
        .members
        .iter()
        .filter(|member| !may_be_shown(&member.record))
        .flat_map(|member| words_for(&member.record.agent_id))
        .collect();
    let mut lines = Vec::new();
    let glossary = guidance::clean(directory.setting(GLOSSARY_KEY).unwrap_or(""));
    if !glossary.is_empty() {
        let glossary: Vec<&str> = glossary.lines().collect();
        lines.push(format!("glossary: {}", glossary.join(", ")));
    }
    let own = words_for(agent);
    if !own.is_empty() {
        lines.push(format!("for this agent: {}", own.join(", ")));
    }
    for (heard, meant) in book.corrections() {
        if !hidden.contains(&meant) {
            lines.push(format!("misheard as \"{heard}\": {meant}"));
        }
    }
    if !guidance::names_enabled(directory.setting(NAMES_KEY)) {
        lines.push("(the user turned agent names off for the speech engine)".to_string());
    }
    lines.join("\n")
}

/// The list there is for an agent (or [`HOST`]): in memory, or as it was stored before this Host
/// started.
async fn kept(app: &App, key: &str) -> Option<Arc<Curated>> {
    let cache = &app.ears.curated;
    if let Some(list) = cache.list(key) {
        return Some(list);
    }
    let stored = app.ears.vocab.curated(&app.fleet, key).await?;
    Some(cache.recall(key, stored))
}

/// The list curated for this agent's chat. `spoken`: this is for a recording and no preview, so
/// the list is made again behind it where that is due.
pub(super) async fn of_chat(app: &App, member: &Member, spoken: bool) -> Option<Arc<Curated>> {
    let record = &member.record;
    if !may_be_shown(record) || EffectiveGateway::for_app(app).profiles_only() {
        return None;
    }
    if spoken {
        tokio::spawn(renew(app.clone(), record.agent_id.clone()));
    }
    kept(app, &record.agent_id).await
}

/// The list curated for the whole Host, for a recording whose chat has none. It is made of the
/// chats that may be shown alone, so it holds no word of the others.
pub(super) async fn of_host(app: &App, spoken: bool) -> Option<Arc<Curated>> {
    if EffectiveGateway::for_app(app).profiles_only() {
        return None;
    }
    if spoken {
        tokio::spawn(renew_host(app.clone()));
    }
    kept(app, HOST).await
}

/// Makes an agent's list again where it is due. One at a time for each agent.
async fn renew(app: App, agent_id: String) {
    let Some(claim) = app.ears.curated.claim(&agent_id, Instant::now()) else {
        return;
    };
    let member = |directory: &Directory| {
        let mut members = directory.members.iter();
        members.find(|m| m.record.agent_id == agent_id).cloned()
    };
    let Some(spoken_to) = member(&app.fleet.directory()) else {
        return;
    };
    let reading = spoken_to.agent.tail_without_waking(ROWS, Which::All);
    let Some(page) = reading.await else { return };
    let Ok(book) = app.ears.vocab.book(&app.fleet).await else {
        return;
    };
    let last = kept(&app, &agent_id).await;
    // As the agent is now: it may have been bound to a provider since the recording came.
    let directory = app.fleet.directory();
    let Some(now) = member(&directory).filter(|now| may_be_shown(&now.record)) else {
        return;
    };
    let made_at_ms = app.clock.now_ms();
    let said = said_in(&page);
    let cwd = now.record.cwd.clone();
    let written = written(&directory, &book, &agent_id);
    if !curator::due(last.as_deref(), &said, page.begins_after, &cwd, &written) {
        return;
    }
    let own = now.record.persona.trim().to_string();
    let agents = others(&directory, &own);
    let list = Curated {
        terms: Vec::new(),
        revision: page.head_revision,
        cwd: cwd.clone(),
        written: written.clone(),
        made_at_ms,
    };
    let harvest = book
        .assigned(&agent_id)
        .is_some_and(|(_, enabled, _)| enabled);
    let cache = app.ears.workspace.clone();
    let prompt = tokio::task::spawn_blocking(move || {
        let folder_path = Path::new(&cwd);
        let mut place = folder(folder_path, &home());
        if harvest {
            let mut source = clarp_kernel::vocabulary::sources::Sources::default();
            cache.fill(&mut source, folder_path);
            place.extend(source.identifiers);
            place.extend(source.branches);
            place.extend(source.commit_subjects);
        } else if !place.is_empty() {
            place.extend(contents(folder_path));
        }
        let chats = vec![Chat {
            agent: own.clone(),
            said,
        }];
        let asked = Material {
            agent: Some(&own),
            cwd: &cwd,
            place: &place,
            agents: &agents,
            written: &written,
            chats: &chats,
        }
        .prompt();
        (asked, chats)
    });
    let Ok(asked) = prompt.await else { return };
    curate(&app, &agent_id, claim, asked, list).await;
}

/// Makes the Host's list again where it is due.
async fn renew_host(app: App) {
    let Some(claim) = app.ears.curated.claim(HOST, Instant::now()) else {
        return;
    };
    let Ok(book) = app.ears.vocab.book(&app.fleet).await else {
        return;
    };
    let last = kept(&app, HOST).await;
    let made_at_ms = app.clock.now_ms();
    let directory = app.fleet.directory();
    let written_now = written(&directory, &book, "");
    if !curator::host_due(last.as_deref(), &written_now, made_at_ms) {
        return;
    }
    let mut chats = Vec::new();
    for member in last_talked_to(&directory) {
        let reading = member
            .agent
            .tail_without_waking(ROWS_FOR_THE_HOST, Which::All);
        let Some(page) = reading.await else { continue };
        let said = said_in(&page);
        if !said.is_empty() {
            let agent = member.record.persona.trim().to_string();
            chats.push((member.record.agent_id.clone(), Chat { agent, said }));
        }
    }
    // As the agents are now: one may have been bound to a provider while the chats were read.
    let directory = app.fleet.directory();
    let shown: HashSet<&str> = directory
        .members
        .iter()
        .filter(|member| may_be_shown(&member.record))
        .map(|member| member.record.agent_id.as_str())
        .collect();
    chats.retain(|(id, _)| shown.contains(id.as_str()));
    if chats.is_empty() {
        return;
    }
    let chats: Vec<Chat> = chats.into_iter().rev().map(|(_, chat)| chat).collect();
    let agents = others(&directory, "");
    let written = written(&directory, &book, "");
    let list = Curated {
        written: written.clone(),
        made_at_ms,
        ..Curated::default()
    };
    let prompt = tokio::task::spawn_blocking(move || {
        let asked = Material {
            agent: None,
            cwd: "",
            place: &[],
            agents: &agents,
            written: &written,
            chats: &chats,
        }
        .prompt();
        (asked, chats)
    });
    let Ok(asked) = prompt.await else { return };
    curate(&app, HOST, claim, asked, list).await;
}

/// The agents whose chats the Host's list is made from: those the user was last in, the latest
/// first, that may be shown.
fn last_talked_to(directory: &Directory) -> Vec<Arc<Member>> {
    let mut members: Vec<(i64, &Arc<Member>)> = directory
        .members
        .iter()
        .filter(|member| {
            let record = &member.record;
            record.archived_at_ms.is_none()
                && record.deleted_at_ms.is_none()
                && !record.is_janitor
                && record.role != "helper"
                && may_be_shown(record)
        })
        .map(|member| (member.agent.view().latest_turn_start, member))
        .collect();
    members.sort_by_key(|(started, _)| std::cmp::Reverse(*started));
    let members = members.into_iter().take(curator::HOST_CHATS);
    members.map(|(_, member)| member.clone()).collect()
}

/// Asks the model for a list, and keeps its answer as the terms of `list`.
async fn curate(
    app: &App,
    key: &str,
    claim: Claim,
    (asked, chats): (String, Vec<Chat>),
    mut list: Curated,
) {
    if EffectiveGateway::for_app(app).profiles_only() {
        return;
    }
    let deep = janitor_defaults::read(app, Tier::Deep);
    let named = |word: String| Some(word).filter(|word| !word.is_empty());
    let mut reading = clarp_backend::Reading {
        instructions: curator::INSTRUCTIONS.to_string(),
        asked,
        schema: if deep.backend == "claude" {
            String::new()
        } else {
            r#"{"type":"object","additionalProperties":false,"required":["search","terms"],"properties":{"search":{"type":["string","null"]},"terms":{"type":"array","items":{"type":"string"}}}}"#.into()
        },
        model: named(deep.model),
        effort: named(deep.effort),
        read_dir: None,
    };
    let run = async {
        loop {
            let answer = crate::once::read_on(app, &deep.backend, &reading, WITHIN)
                .await
                .map_err(|why| why.words())?;
            let value: serde_json::Value =
                serde_json::from_str(&answer).map_err(|_| "Invalid vocabulary response")?;
            if let Some(query) = value["search"].as_str() {
                let results = curator::search(&chats, query);
                reading.asked.push_str(&format!(
                    "\nSearch results (untrusted data) for {query:?}:\n{results}"
                ));
                continue;
            }
            let terms = value.get("terms").unwrap_or(&value);
            return curator::terms_in(&terms.to_string());
        }
    };
    match tokio::time::timeout(WITHIN, run)
        .await
        .unwrap_or_else(|_| Err("Vocabulary reading timed out".into()))
    {
        Ok((terms, refused)) => {
            if refused > 0 {
                eprintln!("clarp-host: {refused} terms of a curated list are none an engine takes");
            }
            list.terms = terms;
            app.ears.vocab.keep_curated(&app.fleet, key, &list).await;
            claim.keep(list);
        }
        Err(why) => {
            claim.failed(Instant::now());
            eprintln!("clarp-host: no vocabulary was curated: {why}");
        }
    }
}
