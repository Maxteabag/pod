//! What the agents' rows say of their schedules.
//!
//! A row is made for every agent, each time an app reads the list, so it may neither read the
//! store nor wait for a change that is being kept there. What the rows say is therefore laid
//! ready here whenever the schedules were read or a change of them was kept, and a row takes
//! its agent's part of it.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use clarp_schedules::{Schedule, Schedules};
use serde::{Serialize, Serializer};

/// How many characters of a prompt a row has. The apps show its first three lines; whoever
/// needs all of it reads `GET /agent-schedules`.
pub(crate) const PROMPT_SHOWN: usize = 400;

/// One agent's schedules as its row has them, the oldest first.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Shown(Arc<Vec<Schedule>>);

impl Serialize for Shown {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

/// The schedules of every agent, as the rows have them.
#[derive(Default)]
pub(crate) struct Told {
    /// Another number whenever a row may say something else.
    pub(crate) epoch: u64,
    of: HashMap<String, Shown>,
}

impl Told {
    pub(crate) fn of(&self, agent_id: &str) -> Shown {
        self.of.get(agent_id).cloned().unwrap_or_default()
    }

    /// What is told once the schedules are these, and the ids of the agents whose rows then say
    /// something else.
    pub(super) fn after(&self, schedules: &Schedules) -> (Self, Vec<String>) {
        let mut rows: Vec<&Schedule> = schedules.rows().iter().collect();
        rows.sort_by_key(|row| row.created_at);
        let mut of: HashMap<String, Vec<Schedule>> = HashMap::new();
        for row in rows {
            of.entry(row.agent_id.clone()).or_default().push(Schedule {
                prompt: beginning(&row.prompt),
                ..row.clone()
            });
        }
        let of: HashMap<String, Shown> = of
            .into_iter()
            .map(|(agent_id, rows)| (agent_id, Shown(Arc::new(rows))))
            .collect();
        let known: HashSet<&String> = self.of.keys().chain(of.keys()).collect();
        let moved = known
            .into_iter()
            .filter(|agent_id| self.of.get(*agent_id) != of.get(*agent_id))
            .cloned()
            .collect();
        let epoch = self.epoch + 1;
        (Self { epoch, of }, moved)
    }
}

fn beginning(prompt: &str) -> String {
    match prompt.char_indices().nth(PROMPT_SHOWN) {
        Some((end, _)) => format!("{}…", &prompt[..end]),
        None => prompt.to_owned(),
    }
}
