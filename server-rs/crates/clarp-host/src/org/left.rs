//! Organizations that this computer has left while agents here work for them.
//!
//! Such an agent runs no turn: nobody says any more by which rules it does, and it is not its
//! owner's own. Its owner is told of it for as long as it works for that organization, with what
//! that one was called here, and makes it their own without asking anything of its server. Whoever
//! leaves an organization may have that done with all of them at once.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::binding;
use super::members::write_private;
use super::routes::{beside, queried};
use super::server::OrgRefusal;
use crate::edge::App;
use crate::fleet::Member;

/// In the organization's folder, from when it is left until nobody here works for it any more.
const KEPT: &str = "left.json";

#[derive(Serialize, Deserialize)]
struct Called {
    name: String,
}

/// Keeps what an organization was called here: once it is left there is nobody to ask for that.
pub(super) fn is_called(folder: &Path, name: String) {
    let kept = serde_json::to_vec(&Called { name }).map_err(io::Error::other);
    let kept = kept.and_then(|called| {
        crate::crash_hook::ensure_private_dir(folder)?;
        write_private(&folder.join(KEPT), &called)
    });
    if let Err(why) = kept {
        eprintln!("clarp-host: what an organization was called that is left is not kept: {why}");
    }
}

/// What it was called here, where that is known still.
pub(super) fn name(folder: &Path) -> Option<String> {
    let kept = fs::read(folder.join(KEPT)).ok()?;
    let called: Called = serde_json::from_slice(&kept).ok()?;
    Some(called.name)
}

pub(super) fn forget(folder: &Path) {
    let _ = fs::remove_file(folder.join(KEPT));
}

fn working_for(app: &App, org_id: &str) -> Vec<Arc<Member>> {
    let directory = app.fleet.directory();
    let all = directory.members.iter();
    let its = all.filter(|agent| agent.record.org_id.as_deref() == Some(org_id));
    its.cloned().collect()
}

/// The agents here that work for this organization.
pub(super) fn agents_of(app: &App, org_id: &str) -> Vec<String> {
    let its = working_for(app, org_id).into_iter();
    its.map(|agent| agent.record.session.clone()).collect()
}

/// The organizations that agents here work for and that this computer does not belong to, each with
/// those agents.
pub(super) async fn rows(app: &App) -> Result<Vec<Value>, OrgRefusal> {
    let mut left: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for agent in &app.fleet.directory().members {
        let record = &agent.record;
        if let Some(org_id) = record.org_id.as_ref().filter(|id| !app.org.knows(id)) {
            let agents = left.entry(org_id.clone()).or_default();
            agents.push(record.session.clone());
        }
    }
    let orgs = app.org.clone();
    beside(move || {
        let rows = left.into_iter().map(|(org_id, agents)| {
            let name = orgs.called(&org_id);
            json!({ "org_id": org_id, "name": name, "agents": agents })
        });
        Ok(rows.collect())
    })
    .await
}

/// What becomes of the agents that work for an organization once this computer has left it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Become {
    /// They go on working for it, and run no turn.
    Kept,
    /// They are their owner's own. What was said with them is open to their owner's others then.
    Released,
}

impl Become {
    /// As whoever leaves the organization says (`agents=release|keep`).
    pub(super) fn read(query: Option<&str>) -> Result<Self, OrgRefusal> {
        match queried(query, "agents").as_deref() {
            None | Some("keep") => Ok(Self::Kept),
            Some("release") => Ok(Self::Released),
            Some(_) => {
                let why = "Say what becomes of the agents that work for it: release makes them \
                           their owner's own, and with keep they stay as they are and run no turn.";
                Err(OrgRefusal::new(400, "invalid_request", why))
            }
        }
    }

    /// Does that, once the organization is left. Answers who is its owner's own by now: whoever
    /// cannot be written down stays as it was, and is told as one that works for it still.
    pub(super) async fn of_all(self, app: &App, org_id: &str) -> Vec<String> {
        let mut released = Vec::new();
        if self == Self::Kept {
            return released;
        }
        let all = working_for(app, org_id);
        // A helper goes along with the one that made it.
        let goes_along = |agent: &Member| {
            let maker = agent.record.parent_agent_id.as_deref();
            let is_maker = |one: &Arc<Member>| Some(one.record.agent_id.as_str()) == maker;
            agent.record.is_helper() && all.iter().any(is_maker)
        };
        for agent in all.iter().filter(|agent| !goes_along(agent)) {
            match binding::moved(app, &agent.record, None).await {
                Ok(moved) => released.extend(moved),
                Err((_, why)) => eprintln!(
                    "clarp-host: {} works for an organization still that is left: {}",
                    agent.record.session, why["message"]
                ),
            }
        }
        released
    }
}

/// Once nobody here works for an organization any more that is left, what it was called is
/// forgotten.
pub(super) async fn look(app: &App, org_id: &str) {
    if app.org.knows(org_id) || !working_for(app, org_id).is_empty() {
        return;
    }
    let Some(folder) = app.org.folder(org_id) else {
        return;
    };
    let _ = beside(move || {
        forget(&folder);
        Ok(())
    })
    .await;
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests;
