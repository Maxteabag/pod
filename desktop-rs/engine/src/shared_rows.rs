//! Artifacts an organization keeps, under names only this window knows. Each
//! has a row here like those of a Host, so that the same cards, lists and
//! viewers show it. No Host has them: whatever looks for the Host of such a
//! name finds none, and asks nobody ([`only_here`]).

use std::collections::HashMap;

use clarp_core::artifact_summary::complete;
use clarp_core::chat_key::names_shared;
use clarp_core::org_client::OrgKey;
use serde_json::Value;

use crate::{Change, Engine, Hydration, StatusTone};

pub(crate) use clarp_core::chat_key::only_here;

#[derive(Default)]
pub(crate) struct SharedRows(HashMap<String, Shared>);

struct Shared {
    keeper: OrgKey,
    row: Value,
    /// Why what a list left out of the row could not be read.
    problem: Option<String>,
    /// How the last thing that was done with it went.
    status: (String, StatusTone),
}

impl Engine {
    /// Shows `row` under `name`, in place of what was there.
    pub fn show_shared(&mut self, name: &str, keeper: &OrgKey, row: Value) {
        if !names_shared(name) {
            return;
        }
        let held = self.shared.0.get(name);
        if held.is_some_and(|held| held.keeper == *keeper && held.row == row && held.problem.is_none()) {
            return;
        }
        let status = held.map(|held| held.status.clone()).unwrap_or_default();
        self.shared.0.insert(name.to_owned(), Shared { keeper: keeper.clone(), row, problem: None, status });
        self.changes.push(Change::Updates);
    }

    /// What a list left out of the artifact could not be read.
    pub fn shared_failed(&mut self, name: &str, problem: &str) {
        if let Some(shared) = self.shared.0.get_mut(name) {
            shared.problem = Some(problem.to_owned());
            self.changes.push(Change::Updates);
        }
    }

    /// The person may not read it any more, or nothing shows it.
    pub fn forget_shared(&mut self, name: &str) {
        if self.shared.0.remove(name).is_some() {
            self.changes.push(Change::Updates);
        }
    }

    /// The organization was left.
    pub fn forget_shared_of(&mut self, keeper: &OrgKey) {
        let before = self.shared.0.len();
        self.shared.0.retain(|_, shared| shared.keeper != *keeper);
        if self.shared.0.len() != before {
            self.changes.push(Change::Updates);
        }
    }

    /// The organization that keeps the artifact. None for a Host's.
    pub fn shared_keeper(&self, name: &str) -> Option<&OrgKey> {
        self.shared.0.get(name).map(|shared| &shared.keeper)
    }

    pub(crate) fn shared_row(&self, name: &str) -> Option<&Value> {
        self.shared.0.get(name).map(|shared| &shared.row)
    }

    /// The organization's own part of the app reads what is missing.
    pub(crate) fn shared_hydration(&self, name: &str) -> Hydration {
        match self.shared.0.get(name) {
            None => Hydration::Unknown,
            Some(shared) if complete(&shared.row) => Hydration::Ready,
            Some(shared) => shared.problem.clone().map_or(Hydration::Loading, Hydration::Failed),
        }
    }

    pub(crate) fn shared_status(&self, name: &str) -> (&str, StatusTone) {
        self.shared.0.get(name).map_or(("", StatusTone::Plain), |shared| (&shared.status.0, shared.status.1))
    }

    pub(crate) fn set_shared_status(&mut self, name: &str, status: &str, tone: StatusTone) {
        if let Some(shared) = self.shared.0.get_mut(name) {
            shared.status = (status.to_owned(), tone);
            self.changes.push(Change::Updates);
        }
    }
}
