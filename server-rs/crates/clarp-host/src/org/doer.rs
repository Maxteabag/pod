//! Who does something at an organization for its member: they themselves, or an agent of theirs.
//!
//! An organization's server takes whatever comes without an agent's name for the member's own act.
//! So what an agent does for its owner goes there under its name, and with whether they told it to.
//! Where that cannot be said nothing of it is asked there.

use std::sync::Arc;

use super::artifacts::told_as;
use super::members::Membership;
use super::routes::beside;
use super::server::{OnBehalf, OrgRefusal, Server};
use super::who::Asker;
use crate::bound_privacy::{Asked, Reader};
use crate::client_control::{controlled, nameless};
use crate::edge::App;

pub(super) struct Doer {
    /// The owner themselves, in an app that no agent uses or in a terminal.
    pub(super) in_person: bool,
    /// Whoever asks: the agent, also where it has an app do this.
    pub(super) by: Asker,
    /// The owner told the agent to, in their own chat with it.
    pub(super) told_to: bool,
}

impl Doer {
    pub(super) async fn of(app: &App, asker: &Asker) -> Result<Self, OrgRefusal> {
        let is_driven = controlled();
        Ok(Self {
            in_person: asker.0 == Reader::Owner && !is_driven,
            by: asker.who_acts(app),
            told_to: !is_driven && asker.is_told_to(app).await?,
        })
    }

    /// Whether their owner has still to be asked for what they alone decide.
    pub(super) fn has_to_ask(&self) -> bool {
        !self.in_person && !self.told_to
    }

    /// What whoever does it is called there. Where an app does not say which agent uses it, no agent
    /// is named for that one. `None`: the member themselves.
    pub(super) fn called(&self, app: &App) -> Option<String> {
        if self.in_person {
            return None;
        }
        let agent = || Some(told_as(&self.by.agent(app)?.record.persona));
        let name = nameless().map(str::to_owned).or_else(agent);
        Some(name.unwrap_or_default())
    }

    /// What its server is told of whoever does it. `None`: the member themselves.
    pub(super) async fn on_behalf(
        &self,
        app: &App,
        org: &Arc<Membership>,
    ) -> Result<Option<OnBehalf>, OrgRefusal> {
        match self.called(app) {
            Some(name) => told(org, name, self.told_to).await.map(Some),
            None => Ok(None),
        }
    }

    /// Their way to the server, signed in as this Host is there. It is asked for before anything
    /// else is: where an agent cannot do this under its own name nothing of it is asked there.
    pub(super) async fn way(&self, app: &App, org: &Arc<Membership>) -> Result<Server, OrgRefusal> {
        let by = self.on_behalf(app, org).await?;
        Ok(org.server().on_behalf(by))
    }
}

/// What whoever asked for this on a card is called there: as the card said.
pub(super) fn asked_as(app: &App, asked: &Asked) -> String {
    let directory = app.fleet.directory();
    let agent = || Some(told_as(&directory.by_id(&asked.asker_id)?.record.persona));
    asked.called.clone().or_else(agent).unwrap_or_default()
}

/// What its server is told where something is done that its owner has said yes to on a card.
pub(super) async fn agreed_to(
    app: &App,
    org: &Arc<Membership>,
    asked: &Asked,
) -> Result<OnBehalf, OrgRefusal> {
    told(org, asked_as(app, asked), true).await
}

async fn told(org: &Arc<Membership>, name: String, told_to: bool) -> Result<OnBehalf, OrgRefusal> {
    let org = org.clone();
    beside(move || OnBehalf::of(&org.card()?, &name, told_to)).await
}
