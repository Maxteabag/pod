//! Keep the observed definitions separate from provider-reported test runs.
//! Only the count summary crosses back into the original repair's context.
use super::{Entry, REVISION_STEP, Versioned};
use crate::{Actor, ActorError, TurnId};
use clarp_kernel::{chat_view::TestInventory, journal::kind};
use clarp_ports::log::{AgentLog, NewItem};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
struct Record {
    observation: String,
    followups: Vec<u64>,
    before: Option<TestInventory>,
    change: Option<String>,
}

fn key(turn: u64) -> String {
    format!("casual-inventory-{turn}")
}

fn load(log: &dyn AgentLog, turn: u64) -> Result<Option<(u64, Record)>, ActorError> {
    let Some(item) = log
        .find(&key(turn))?
        .filter(|item| item.kind == kind::CASUAL_INVENTORY)
    else {
        return Ok(None);
    };
    let data =
        serde_json::from_slice(&item.body).map_err(|e| ActorError::Corrupt(e.to_string()))?;
    Ok(Some((item.seq, data)))
}

impl Record {
    fn item(&self, turn: u64, now: i64) -> Result<NewItem, ActorError> {
        let body = serde_json::to_vec(self).map_err(|e| ActorError::Corrupt(e.to_string()))?;
        Ok(NewItem::new(kind::CASUAL_INVENTORY, now, body).keyed(key(turn)))
    }
}

fn difference(first: &TestInventory, last: &TestInventory) -> Option<String> {
    if first.directory != last.directory || first.tests == last.tests {
        return None;
    }
    let added = last.tests.difference(&first.tests).count();
    let removed = first.tests.difference(&last.tests).count();
    let n = first.tests.len();
    let noun = if n == 1 { "test" } else { "tests" };
    let lost = if removed == 0 {
        String::new()
    } else {
        format!(" and {removed} removed")
    };
    let verb = if last.tests.len() == 1 { "is" } else { "are" };
    Some(format!(
        "I counted {n} {noun} when you asked. With {added} added{lost}, there {verb} {} now.",
        last.tests.len()
    ))
}

impl Actor {
    pub(crate) fn inventory_item(
        &self,
        turn: u64,
        snapshot: TestInventory,
        observation: &str,
        now: i64,
    ) -> Result<Option<NewItem>, ActorError> {
        if self.live_turn() != Some(TurnId(turn))
            || self.mark(turn)?.is_some()
            || !self.live_origin().is_some_and(|o| o.is_user())
        {
            return Ok(None);
        }
        // Only already waiting owner constraints may refer back to this
        // observation. Do not send source or test identifiers to a model.
        let followups = self
            .queue()?
            .into_iter()
            .filter(|w| w.origin.is_user() && w.sender_agent_id.is_none() && w.read_together)
            .filter(|w| {
                let lower = w.text.trim().to_ascii_lowercase();
                ["keep ", "maintain ", "preserve ", "and no new ", "no new "]
                    .iter()
                    .any(|prefix| lower.starts_with(prefix))
            })
            .map(|w| w.turn.0)
            .collect();
        Record {
            observation: observation.to_owned(),
            followups,
            before: Some(snapshot),
            change: None,
        }
        .item(turn, now)
        .map(Some)
    }

    pub(crate) fn inventory_context(&self, turn: TurnId) -> Result<String, ActorError> {
        let log = self.recorder.log();
        let record = match load(log, turn.0)? {
            Some((_, data)) => Some(data),
            None => {
                let Some(last) = self.recorder.agent().last() else {
                    return Ok(String::new());
                };
                load(log, last.id.0)?
                    .map(|(_, data)| data)
                    .filter(|data| data.followups.contains(&turn.0))
            }
        };
        let Some(data) = record else {
            return Ok(String::new());
        };
        Ok(format!(
            "\nObserved test definitions for this repair: {} In the final report, separate the count at question time from subsequent changes and the number of tests actually run. Verify added and removed tests by name across files. Never infer additions from pass or failure totals.",
            data.observation
        ))
    }

    /// Called once at settlement, before the Host releases the next launch.
    /// No filesystem access on subsequent page reads.
    pub fn settle_inventory(
        &mut self,
        turn: TurnId,
        now: i64,
        observe: impl FnOnce([u8; 32]) -> Option<TestInventory>,
    ) -> Result<bool, ActorError> {
        let Some((_, mut record)) = load(self.recorder.log(), turn.0)? else {
            return Ok(false);
        };
        let Some(before) = record.before.take() else {
            return Ok(false);
        };
        let Some(end) = self.turn_end(turn.0)? else {
            return Ok(false);
        };
        if end.status != "completed" || self.mark(turn.0)?.is_some() {
            return Ok(false);
        }
        record.change = observe(before.directory).and_then(|after| difference(&before, &after));
        if record.change.is_none() {
            return Ok(false);
        }
        let mut batch = self.recorder.batch();
        batch.item(record.item(turn.0, now)?);
        batch.commit()?;
        Ok(true)
    }
}

pub(super) fn annotate(log: &dyn AgentLog, row: &mut Versioned) -> Result<(), ActorError> {
    let (Entry::Reply(reply), Some(end)) = (&mut row.entry, &row.turn) else {
        return Ok(());
    };
    if end.status != "completed"
        || end.closes != reply.id
        || end.turn != reply.turn
        || end.trace_id.is_none()
        || reply.trace_id != end.trace_id
        || !reply.origin.is_user_send()
    {
        return Ok(());
    }
    if let Some((seq, data)) = load(log, end.turn)?
        && let Some(change) = data.change
    {
        reply.text.push_str("\n\n");
        reply.text.push_str(&change);
        row.revision = row.revision.max(seq * REVISION_STEP);
    }
    Ok(())
}

#[test]
fn casual_inventory_counts_changes_by_name_and_rejects_another_checkout() {
    let inventory = |dir, ids: &[u8]| TestInventory {
        directory: [dir; 32],
        tests: ids.iter().map(|n| [*n; 32]).collect(),
    };
    let first = inventory(1, &[1, 2, 3, 4]);
    assert_eq!(difference(&first, &first), None);
    assert_eq!(difference(&first, &inventory(2, &[1, 2, 3, 4, 5])), None);
    let replaced = inventory(1, &[1, 2, 3, 5]);
    assert!(
        difference(&first, &replaced)
            .unwrap()
            .contains("1 added and 1 removed, there are 4 now")
    );
}
