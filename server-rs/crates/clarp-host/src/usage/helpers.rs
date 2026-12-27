//! What an agent's helpers used, for the rows of its chat (issue 903).
//!
//! Every page of a chat says under a turn what the helpers it launched used: each `GET /log`,
//! and each event that carries rows. The sums come from the turns this Host kept over the last
//! seven days, and on a live Host those were 10,206 records on 27 Dec 2026: read and parsed for
//! every page, whether or not the chat had a helper. So they are read once, and the sums
//! ([`HelperLedger`]) are kept here from then on, moved by the one that writes a turn's use
//! ([`super::keep`]).

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use clarp_kernel::usage::{HelperLedger, TurnHelperCost, Used};

use super::KIND;
use crate::edge::App;
use crate::fleet::Directory;

/// What helpers used, under the turn of the agent that launched them.
pub type HelperCosts = BTreeMap<String, TurnHelperCost>;

/// The sums of the kept turns, read from the store when they are first asked for.
#[derive(Default)]
pub struct HelperUse {
    held: Mutex<Held>,
    /// One read of the store at a time: chats opened together wait for the same one.
    fill: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct Held {
    /// `None` until read, and again once the store changed in a way the sums cannot follow.
    ledger: Option<HelperLedger>,
    /// Counts the writes of the kept turns, begun and done.
    moves: u64,
    /// Writes begun and not done: the store may have them or not.
    writing: usize,
}

/// What a write did to the kept turns.
pub(super) enum Wrote<'a> {
    /// One turn more.
    Turn(&'a Used),
    /// Nothing new: a Host that starts again tells the last turn of each agent once more.
    Nothing,
    /// Turns let go, or a write that failed: the sums are read anew when next asked for.
    Unknown,
}

impl HelperUse {
    fn held(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A write of the kept turns begins: sums read while it goes on are not kept.
    pub(super) fn writing(&self) {
        let mut held = self.held();
        held.moves += 1;
        held.writing += 1;
    }

    /// The write begun last is done.
    pub(super) fn wrote(&self, what: Wrote<'_>) {
        let mut held = self.held();
        held.moves += 1;
        held.writing = held.writing.saturating_sub(1);
        match what {
            Wrote::Turn(used) => {
                if let Some(ledger) = &mut held.ledger {
                    ledger.add(used);
                }
            }
            Wrote::Nothing => {}
            Wrote::Unknown => held.ledger = None,
        }
    }

    /// The costs from the sums kept here; `None` where they are yet to be read.
    fn costs(&self, agent_id: &str, directory: &Directory) -> Option<HelperCosts> {
        let held = self.held();
        Some(costs_from(held.ledger.as_ref()?, agent_id, directory))
    }

    /// Keeps sums that were read, unless a turn was written since `moves`: they may lack it.
    fn keep(&self, ledger: HelperLedger, moves: u64) {
        let mut held = self.held();
        if held.moves == moves && held.writing == 0 {
            held.ledger = Some(ledger);
        }
    }
}

fn costs_from(ledger: &HelperLedger, agent_id: &str, directory: &Directory) -> HelperCosts {
    ledger.costs_for(agent_id, |id| {
        let record = &directory
            .anyone(id)
            .filter(|member| member.record.agent_id == id)?
            .record;
        Some((
            record.parent_agent_id.as_deref()?,
            record.parent_turn_id.as_deref(),
        ))
    })
}

/// Descendant helper turn costs aggregated per launching parent turn ID (issue 903).
pub async fn helper_turn_costs(app: &App, agent_id: &str) -> HelperCosts {
    let directory = app.fleet.directory();
    if let Some(costs) = app.helper_use.costs(agent_id, &directory) {
        return costs;
    }
    let _filling = app.helper_use.fill.lock().await;
    if let Some(costs) = app.helper_use.costs(agent_id, &directory) {
        return costs;
    }
    let moves = app.helper_use.held().moves;
    let Ok(kept) = app.fleet.kept_listed(KIND).await else {
        return HelperCosts::new();
    };
    let read = crate::packed::run_heavy(move || {
        let mut ledger = HelperLedger::default();
        for (_, written) in kept {
            if let Ok(used) = serde_json::from_slice::<Used>(&written) {
                ledger.add(&used);
            }
        }
        ledger
    });
    let Some(ledger) = read.await else {
        return HelperCosts::new();
    };
    let costs = costs_from(&ledger, agent_id, &directory);
    app.helper_use.keep(ledger, moves);
    costs
}

#[cfg(test)]
#[path = "helpers_tests.rs"]
mod tests;
