//! What an agent's chat says to listen for: the list a model curated for it
//! ([`clarp_vocabulary::curator`]), and until there is one the names of the chat itself
//! ([`clarp_vocabulary::names`]). A recording takes what is there and never waits for a list:
//! one is made after it, in the background, for those that follow.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use clarp_actor::conversation::{Page, Which};
use clarp_kernel::conversation::Entry;
use clarp_vocabulary::curator::{self, Curated, Material};
use clarp_vocabulary::names::{self, Role, Said};

use crate::config::EffectiveGateway;
use crate::edge::App;
use crate::fleet::{AgentRecord, Directory, Member};

/// How long a list may take. The usual one takes four seconds.
const WITHIN: Duration = Duration::from_secs(90);
/// How long a recording waits for its agent's chat to be read before it goes without.
const CHAT_WITHIN: Duration = Duration::from_millis(150);
/// The rows read of a chat (its tools' work is among them) for a recording, and for a list.
const ROWS: usize = 800;
const ROWS_FOR_A_LIST: usize = 3_000;
/// The messages kept of them, and how old they may be.
const MESSAGES: usize = 300;
const AGE_MS: i64 = 30 * 24 * 60 * 60 * 1_000;

/// What is known of an agent's chat when a recording for it comes.
#[derive(Default)]
pub(super) struct Chat {
    curated: Option<Arc<Curated>>,
    said: Vec<Said>,
    place: Vec<String>,
    /// The agents a user may name, the latest active first, and the one spoken to last.
    agents: Vec<String>,
}

impl Chat {
    /// Where the terms come from, as a run of the vocabulary names it, and the terms.
    pub(super) fn terms(&self, capacity: i64) -> (&'static str, Vec<String>) {
        let (from, terms) = match &self.curated {
            Some(list) => ("curated", list.terms.clone()),
            None if self.said.is_empty() => return ("chat", Vec::new()),
            None => {
                let most = usize::try_from(capacity).unwrap_or(0);
                let peers = &self.agents[..self.agents.len().saturating_sub(1)];
                let terms = names::listen_for(&self.said, &self.place, peers, most);
                ("chat", terms)
            }
        };
        (from, curator::without_lookalikes(terms, &self.agents))
    }
}

/// Whether an agent's chat may be shown to the owner's own Claude account: not one that is
/// bound to a model provider of its own, nor one kept off cloud speech.
fn may_be_shown(record: &AgentRecord) -> bool {
    !record.bound() && record.speaks_to_cloud()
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

fn said_in(page: &Page, now: i64) -> Vec<Said> {
    let mut said: Vec<Said> = page
        .entries
        .iter()
        .rev()
        .filter(|row| row.ts_ms > now - AGE_MS)
        .filter_map(|row| {
            let (role, text) = role_of(&row.entry)?;
            let text = text.trim();
            (!text.is_empty()).then(|| Said {
                role,
                text: text.to_string(),
                revision: row.revision,
            })
        })
        .take(MESSAGES)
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
    let above = name(above).filter(|n| !matches!(n.as_str(), "tmp" | "var" | "home" | "GIT"));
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
    found.truncate(25);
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

fn agents(directory: &Directory, own: &str) -> Vec<String> {
    let mut agents = crate::heard::guidance::active_names(directory);
    agents.retain(|name| name != own.trim());
    agents.push(own.trim().to_string());
    agents
}

/// What to listen for in a recording for this agent. `spoken`: it is a recording and no
/// preview, so its agent's list is made again behind it where that is due.
pub(super) async fn chat(app: &App, directory: &Directory, member: &Member, spoken: bool) -> Chat {
    let record = &member.record;
    let shown = may_be_shown(record) && !EffectiveGateway::for_app(app).profiles_only();
    if shown && spoken {
        tokio::spawn(renew(app.clone(), record.agent_id.clone()));
    }
    let mut chat = Chat {
        agents: agents(directory, &record.persona),
        ..Chat::default()
    };
    chat.curated = shown
        .then(|| app.ears.curated.list(&record.agent_id))
        .flatten();
    if chat.curated.is_none() {
        let reading = member.agent.tail_without_waking(ROWS, Which::All);
        if let Ok(Some(page)) = tokio::time::timeout(CHAT_WITHIN, reading).await {
            chat.said = said_in(&page, app.clock.now_ms());
        }
        chat.place = folder(Path::new(&record.cwd), &home());
    }
    chat
}

/// Makes an agent's list again where it is due. One at a time for each agent.
async fn renew(app: App, agent_id: String) {
    let cache = &app.ears.curated;
    let Some(claim) = cache.claim(&agent_id, Instant::now()) else {
        return;
    };
    let member = |directory: &Directory| {
        let mut members = directory.members.iter();
        members.find(|m| m.record.agent_id == agent_id).cloned()
    };
    let Some(spoken_to) = member(&app.fleet.directory()) else {
        return;
    };
    let reading = spoken_to
        .agent
        .tail_without_waking(ROWS_FOR_A_LIST, Which::All);
    let Some(page) = reading.await else { return };
    let said = said_in(&page, app.clock.now_ms());
    let cwd = spoken_to.record.cwd.clone();
    if !curator::due(
        cache.list(&agent_id).as_deref(),
        &said,
        page.begins_after,
        &cwd,
    ) {
        return;
    }
    // As the agent is now: it may have been bound to a provider since the recording came.
    let directory = app.fleet.directory();
    let Some(now) = member(&directory).filter(|now| may_be_shown(&now.record)) else {
        return;
    };
    if EffectiveGateway::for_app(&app).profiles_only() {
        return;
    }
    let mut agents = agents(&directory, &now.record.persona);
    let own = agents.pop().unwrap_or_default();
    let revision = page.head_revision;
    let made_for = cwd.clone();
    let prompt = tokio::task::spawn_blocking(move || {
        let folder_path = Path::new(&made_for);
        let mut place = folder(folder_path, &home());
        if !place.is_empty() {
            place.extend(contents(folder_path));
        }
        Material {
            agent: &own,
            cwd: &made_for,
            place: &place,
            peers: &agents,
            said: &said,
        }
        .prompt()
    });
    let Ok(asked) = prompt.await else { return };
    let reading = clarp_backend::Reading {
        instructions: curator::INSTRUCTIONS.to_string(),
        asked,
        schema: String::new(),
        model: Some(curator::MODEL.to_string()),
        effort: None,
        read_dir: None,
        web: false,
    };
    let answered = crate::once::read_on(&app, "claude", &reading, WITHIN).await;
    match answered
        .map_err(|why| why.words())
        .and_then(|answer| curator::terms_in(&answer))
    {
        Ok(terms) => claim.keep(Curated {
            terms,
            revision,
            cwd,
        }),
        Err(why) => {
            claim.failed(Instant::now());
            eprintln!("clarp-host: no vocabulary was curated for an agent: {why}");
        }
    }
}
