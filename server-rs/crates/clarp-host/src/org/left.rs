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
use super::who::Asker;
use crate::bound_privacy::{Reader, ask_org};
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
    /// They are their owner's own.
    Released,
    /// Their owner is asked for that.
    Asked,
}

/// Those that are their owner's own by now, and what the owner was asked of others, each on a card.
#[derive(Debug, Default)]
pub(super) struct Done {
    pub(super) released: Vec<String>,
    pub(super) asked: Vec<Value>,
}

impl Become {
    /// As whoever leaves the organization says (`agents=release|keep`). What was said with such an
    /// agent is open to its owner's others then. So the owner says it: in an app that is theirs, or
    /// to the agent that does it for them. An agent that does it of its own accord asks them.
    pub(super) async fn read(
        app: &App,
        asker: &Asker,
        query: Option<&str>,
    ) -> Result<Self, OrgRefusal> {
        match queried(query, "agents").as_deref() {
            None | Some("keep") => Ok(Self::Kept),
            Some("release") => {
                let by = asker.who_asks(app).await?;
                let is_their_word = by.0 == Reader::Owner || by.is_told_to(app).await?;
                Ok(match is_their_word {
                    true => Self::Released,
                    false => Self::Asked,
                })
            }
            Some(_) => {
                let why = "Say what becomes of the agents that work for it: release makes them \
                           their owner's own, and with keep they stay as they are and run no turn.";
                Err(OrgRefusal::new(400, "invalid_request", why))
            }
        }
    }

    /// Does that, once the organization is left. Whoever cannot be written down stays as it was,
    /// and is told as one that works for it still.
    pub(super) async fn of_all(self, app: &App, asker: &Asker, org_id: &str) -> Done {
        let mut done = Done::default();
        if self == Self::Kept {
            return done;
        }
        let all = working_for(app, org_id);
        // A helper goes along with the one that made it.
        let goes_along = |agent: &Member| {
            let maker = agent.record.parent_agent_id.as_deref();
            let is_maker = |one: &Arc<Member>| Some(one.record.agent_id.as_str()) == maker;
            agent.record.is_helper() && all.iter().any(is_maker)
        };
        for agent in all.iter().filter(|agent| !goes_along(agent)) {
            let record = &agent.record;
            let said = match self {
                Self::Asked => ask_org(app, &asker.0, record, None)
                    .await
                    .map(|asked| done.asked.push(asked)),
                _ => binding::moved(app, record, None)
                    .await
                    .map(|moved| done.released.extend(moved)),
            };
            if let Err((_, why)) = said {
                eprintln!(
                    "clarp-host: {} works for an organization still that is left: {}",
                    record.session, why["message"]
                );
            }
        }
        done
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
