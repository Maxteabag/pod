//! Which agents of this computer have something that is shared with an organization.
//!
//! What an archived agent made lies closed once this Host has started again, until somebody asks
//! for it. What waits to go to an organization does not wait for that, and least of all an end
//! that its owner asked for. So it is written down whose books have to be opened for it.
//!
//! An agent that shared something before anybody wrote that down is found by what its log says, and
//! each is looked at once. Nobody is opened for that: a computer may have thousands of them, and
//! each one that is open takes a thread, files and memory.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::{held, links_in};
use crate::edge::App;
use crate::fleet::Member;
use crate::org::Orgs;
use crate::org::members::write_private;

/// Where they stand in the organization's folder, by their ids.
const HOLDERS: &str = "holders.json";

/// How long what was found while everybody is looked at may be lost by a crash, and has to be looked
/// at again.
const KEPT_EVERY: Duration = Duration::from_secs(5);

/// How long that may take before this Host says so.
const LONG: Duration = Duration::from_secs(1);

/// What is written down of them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Holders {
    /// They have something that is shared there, or had.
    agents: BTreeSet<String>,
    /// It is known of them whether they had before they were looked at. One that shares something
    /// for the first time after that is written down as it does.
    looked_at: BTreeSet<String>,
}

fn file(orgs: &Orgs, org_id: &str) -> Option<PathBuf> {
    Some(orgs.folder(org_id)?.join(HOLDERS))
}

fn known(orgs: &Orgs, org_id: &str) -> Holders {
    let bytes = file(orgs, org_id).and_then(|file| fs::read(file).ok());
    bytes
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// These have something that is shared there, or are about to.
pub(super) fn are(orgs: &Orgs, org_id: &str, agents: BTreeSet<String>) -> std::io::Result<()> {
    let looked_at = BTreeSet::new();
    add(orgs, org_id, Holders { agents, looked_at })
}

fn add(orgs: &Orgs, org_id: &str, more: Holders) -> std::io::Result<()> {
    let Some(file) = file(orgs, org_id) else {
        return Ok(());
    };
    let files = orgs.desk().fetched();
    let _one = held(&files);
    let before = known(orgs, org_id);
    let mut all = before.clone();
    all.agents.extend(more.agents);
    all.looked_at.extend(more.looked_at);
    if all == before {
        return Ok(());
    }
    if let Some(folder) = file.parent() {
        crate::crash_hook::ensure_private_dir(folder)?;
    }
    write_private(&file, &serde_json::to_vec(&all)?)
}

/// Opens the books of those that lie closed, once it is known who they are.
pub(super) async fn open(app: &App) {
    let mut holders = look(app).await;
    for org in app.org.all() {
        holders.extend(known(&app.org, &org.org_id()).agents);
    }
    let directory = app.fleet.directory();
    for member in &directory.members {
        if holders.contains(&member.record.agent_id)
            && member.agent.books_if_loaded().is_none()
            && let Err(why) = member.agent.queue().await
        {
            cannot(member, &why.0);
        }
    }
}

fn cannot(member: &Member, why: &str) {
    eprintln!(
        "clarp-host: what {} shared with an organization cannot be looked at: {why}",
        member.record.session
    );
}

/// What is known by now of one organization's, and what of that is not written down yet.
struct Look {
    org_id: String,
    before: BTreeSet<String>,
    found: Holders,
}

/// Looks at everybody who was not looked at yet, one after the other, and answers who has something
/// that is shared. Where this Host ends in the middle it goes on from there at its next start. One
/// whose log cannot be read is not taken for somebody who shared nothing: it is looked at again.
async fn look(app: &App) -> BTreeSet<String> {
    let _one = app.org.desk().looking.lock().await;
    let of_one = |org_id: String| Look {
        before: known(&app.org, &org_id).looked_at,
        found: Holders::default(),
        org_id,
    };
    let mut looks: Vec<Look> = app
        .org
        .all()
        .iter()
        .map(|org| of_one(org.org_id()))
        .collect();
    let (began, mut kept) = (Instant::now(), Instant::now());
    let (mut closed, mut holders) = (0, BTreeSet::new());
    let directory = app.fleet.directory();
    for member in &directory.members {
        let agent_id = &member.record.agent_id;
        let is_new = |look: &Look| !look.before.contains(agent_id);
        if !looks.iter().any(is_new) {
            continue;
        }
        closed += usize::from(member.agent.books_if_loaded().is_none());
        let shares_in = match shares_in(member).await {
            Ok(orgs) => orgs,
            Err(why) => {
                cannot(member, &why);
                continue;
            }
        };
        for look in looks.iter_mut().filter(|look| is_new(look)) {
            look.found.looked_at.insert(agent_id.clone());
            if shares_in.contains(&look.org_id) {
                look.found.agents.insert(agent_id.clone());
                holders.insert(agent_id.clone());
            }
        }
        if kept.elapsed() >= KEPT_EVERY {
            keep(app, &mut looks).await;
            kept = Instant::now();
        }
    }
    keep(app, &mut looks).await;
    if began.elapsed() >= LONG {
        eprintln!(
            "clarp-host: {closed} agents that lie closed were looked at for what they share with \
             an organization, in {} ms",
            began.elapsed().as_millis()
        );
    }
    holders
}

/// The organizations that something of this agent's is shared with.
async fn shares_in(member: &Arc<Member>) -> Result<BTreeSet<String>, String> {
    if member.agent.books_if_loaded().is_none() {
        let closed = member.clone();
        let read = move || closed.agent.read_if_dormant(clarp_actor::artifact_links);
        let read = tokio::task::spawn_blocking(read).await;
        if let Some(links) = read.map_err(|why| why.to_string())? {
            let org_id = |link: &serde_json::Value| Some(link["org_id"].as_str()?.to_owned());
            return Ok(links?.iter().filter_map(org_id).collect());
        }
        // It is being opened just now.
        member.agent.queue().await.map_err(|why| why.0)?;
    }
    let made = links_in(&member.agent.view().books.artifacts);
    Ok(made.into_iter().map(|(_, link)| link.org_id).collect())
}

/// Writes down what was found since the last time.
async fn keep(app: &App, looks: &mut [Look]) {
    for look in looks {
        let found = std::mem::take(&mut look.found);
        if found == Holders::default() {
            continue;
        }
        let (orgs, org_id) = (app.org.clone(), look.org_id.clone());
        let written = tokio::task::spawn_blocking(move || add(&orgs, &org_id, found)).await;
        let why = match written {
            Ok(Ok(())) => continue,
            Ok(Err(why)) => why.to_string(),
            Err(why) => why.to_string(),
        };
        eprintln!("clarp-host: who shares with an organization is not written down: {why}");
    }
}
