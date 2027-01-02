//! Where an agent shares what it made, as that goes along with it to another computer.
//!
//! An artifact comes there with its library. With its link it stays one and the same with what the
//! organization has: the others see nothing of the move, and what was changed and not sent yet is
//! sent from there. One computer at a time has the link. Should the move be taken back, what is here
//! gets the one that it had, and goes on from there.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::sync::Arc;

use clarp_kernel::artifacts::history::{InOrg, Revision};
use clarp_kernel::artifacts::shared::Linked;
use clarp_org::{LinkState as State, OrgLink};

use super::settle::{Asking, ROUNDS, Work, too_fast, written};
use super::{ANY, links_in};
use crate::agent::Unavailable;
use crate::edge::App;
use crate::fleet::Member;
use crate::org::server::OrgRefusal;

/// The links of everything that this agent shares, by what each is called here.
pub(in crate::org) async fn links_of(
    app: &App,
    agent_id: &str,
) -> Result<BTreeMap<String, OrgLink>, Unavailable> {
    let Some(agent) = app.fleet.directory().member_by_id(agent_id).cloned() else {
        return Ok(BTreeMap::new());
    };
    // What an agent made lies closed until somebody asks for it.
    if agent.agent.books_if_loaded().is_none() {
        agent.agent.queue().await?;
    }
    let made = agent.agent.view();
    Ok(links_in(&made.books.artifacts).into_iter().collect())
}

impl Work {
    fn of(app: &App, agent: &Arc<Member>, artifact_id: &str) -> Self {
        Self {
            app: app.clone(),
            runtime: tokio::runtime::Handle::current(),
            holder: agent.clone(),
            artifact_id: artifact_id.to_owned(),
            made: RefCell::default(),
            missing: Cell::default(),
        }
    }

    /// An artifact that came without its link gets it. One that is not here, or is shared from here
    /// by now, stays as it is. So does one that is older here than its link: what it says would be
    /// taken for a change of what others have.
    fn gets(&self, link: &OrgLink) -> Result<(), OrgRefusal> {
        for _ in 0..ROUNDS {
            let books = self.holder.agent.view().books.clone();
            let Some(artifact) = books.artifacts.get(&self.artifact_id) else {
                return Ok(());
            };
            if artifact.org_sync.is_some() || artifact.deleted_at.is_some() {
                return Ok(());
            }
            if !fits(link, books.artifacts.rows(&self.artifact_id)) {
                eprintln!(
                    "clarp-host: {} is not kept up to date here: it is another than its link says",
                    self.artifact_id
                );
                return Ok(());
            }
            let linked = Linked {
                at: Some(books.artifacts.current_revision(&artifact.as_shown())),
                link: Some(written(&link.comes_along())?),
                ..Linked::default()
            };
            if self.write(linked, Vec::new())? {
                return Ok(());
            }
        }
        Err(too_fast())
    }
}

/// Whether what came here knows the revision that its link says it was made from. Nothing is made
/// from one before it is shared, or once that ends.
fn fits(link: &OrgLink, rows: &[Revision]) -> bool {
    let is_it =
        |org: &InOrg| org.artifact_id == link.org_artifact_id && org.revision == link.revision;
    match link.state {
        State::Live | State::Sending(_) | State::Conflict(..) => {
            rows.iter().any(|row| row.org.as_ref().is_some_and(is_it))
        }
        _ => true,
    }
}

/// These came along with the agent that made them, and go on from here.
pub(in crate::org) async fn come_along(
    app: &App,
    agent: &Arc<Member>,
    links: &BTreeMap<String, OrgLink>,
) -> Result<(), OrgRefusal> {
    for (artifact_id, link) in links {
        let one = app.org.desk().one(artifact_id).lock_owned().await;
        let (work, link) = (Work::of(app, agent, artifact_id), link.clone());
        work.on_its_own(one, move |work| work.gets(&link)).await?;
        app.org.desk().hears(artifact_id, ANY);
    }
    Ok(())
}

/// What was changed here of these and waits to be sent is sent now, where that can be done. Otherwise
/// it is only here.
pub(in crate::org) async fn sends<'a>(
    app: &App,
    agent: &Arc<Member>,
    artifact_ids: impl Iterator<Item = &'a String>,
) {
    for artifact_id in artifact_ids {
        let one = app.org.desk().one(artifact_id).lock_owned().await;
        let work = Work::of(app, agent, artifact_id);
        let sent = work.on_its_own(one, |work| match work.now()? {
            Some(now) if now.link.waits() => work.settle(Asking::Itself).map(|_| ()),
            _ => Ok(()),
        });
        if let Err(why) = sent.await {
            eprintln!("clarp-host: a change of {artifact_id} stays on this computer: {why}");
        }
    }
}

/// These are another computer's to keep up to date from here on. Nobody in the organization sees
/// anything of that.
pub(in crate::org) async fn let_go<'a>(
    app: &App,
    agent: &Arc<Member>,
    artifact_ids: impl Iterator<Item = &'a String>,
) -> Result<(), OrgRefusal> {
    for artifact_id in artifact_ids {
        let one = app.org.desk().one(artifact_id).lock_owned().await;
        let work = Work::of(app, agent, artifact_id);
        work.on_its_own(one, |work| work.relink(|_| None)).await?;
    }
    Ok(())
}
