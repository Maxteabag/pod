//! Which agents of this computer have something that is shared with an organization.
//!
//! What an archived agent made lies closed once this Host has started again, until somebody asks
//! for it. What waits to go to an organization does not wait for that, and least of all an end
//! that its owner asked for. So it is written down whose books have to be opened for it.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use super::{held, links_in};
use crate::edge::App;
use crate::org::Orgs;
use crate::org::members::write_private;

/// Where they stand in the organization's folder, by their ids.
const HOLDERS: &str = "holders.json";

fn file(orgs: &Orgs, org_id: &str) -> Option<PathBuf> {
    Some(orgs.folder(org_id)?.join(HOLDERS))
}

/// `None`: nobody wrote them down yet.
fn known(orgs: &Orgs, org_id: &str) -> Option<BTreeSet<String>> {
    let bytes = fs::read(file(orgs, org_id)?).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// These have something that is shared there, or are about to.
pub(super) fn are(orgs: &Orgs, org_id: &str, agents: BTreeSet<String>) -> std::io::Result<()> {
    let Some(file) = file(orgs, org_id) else {
        return Ok(());
    };
    let files = orgs.desk().fetched();
    let _one = held(&files);
    let before = known(orgs, org_id);
    let mut all = before.clone().unwrap_or_default();
    all.extend(agents);
    if before.as_ref() == Some(&all) {
        return Ok(());
    }
    if let Some(folder) = file.parent() {
        crate::crash_hook::ensure_private_dir(folder)?;
    }
    write_private(&file, &serde_json::to_vec(&all)?)
}

/// Opens the books of those that lie closed. Where a Host from before wrote none down, everybody's
/// are opened, once.
pub(super) async fn open(app: &App) {
    for org in app.org.all() {
        let org_id = org.org_id();
        let known = known(&app.org, &org_id);
        let directory = app.fleet.directory();
        let is_one = |agent_id: &String| known.as_ref().is_none_or(|all| all.contains(agent_id));
        for member in &directory.members {
            if is_one(&member.record.agent_id)
                && member.agent.books_if_loaded().is_none()
                && let Err(why) = member.agent.queue().await
            {
                eprintln!(
                    "clarp-host: what {} shared with an organization cannot be looked at: {}",
                    member.record.session, why.0
                );
            }
        }
        if known.is_some() {
            continue;
        }
        let shares = |(_, link): &(String, clarp_org::OrgLink)| link.org_id == org_id;
        let holders = directory.members.iter().filter(|member| {
            let made = member.agent.view();
            links_in(&made.books.artifacts).iter().any(shares)
        });
        let holders = holders.map(|member| member.record.agent_id.clone());
        if let Err(why) = are(&app.org, &org_id, holders.collect()) {
            eprintln!("clarp-host: who shares with an organization is not written down: {why}");
        }
    }
}
