//! Who a helper belongs to, also where the agent that made it is archived
//! and so not in the list.

use super::*;

/// Archived agents by id, each with the id of the agent that made it.
pub type ArchivedLinks = HashMap<String, String>;

impl Roster {
    /// The agent a helper is listed under: the one that made it or, where
    /// that one is archived, the nearest agent above it that is not. Without
    /// one (the way up ends, or runs in a ring) it is the one that made it,
    /// which no list holds, so the helper stands at the top level.
    pub fn listed_parent_id<'a>(&'a self, agent: &'a Agent) -> &'a str {
        let made_by = agent.parent_agent_id.as_str();
        let mut above = made_by;
        // A way up is never longer than the links it takes: a ring ends here.
        for _ in 0..=self.archived_links.len() {
            match self.archived_links.get(above) {
                Some(next) => above = next,
                None if above.is_empty() || above == agent.agent_id => return made_by,
                None => return above,
            }
        }
        made_by
    }

    pub fn archived_links(&self) -> &ArchivedLinks {
        &self.archived_links
    }

    /// Reads who made the archived agents from a snapshot: from its
    /// `archived_ancestors`, or from the archived rows of a full one. True
    /// when that changed.
    pub(super) fn read_archived_links(&mut self, snapshot: &Object, rows: &[Value]) -> bool {
        if self.archived_only {
            return false;
        }
        let told = snapshot
            .get("archived_ancestors")
            .and_then(Value::as_object);
        let mut links: ArchivedLinks = told
            .into_iter()
            .flatten()
            .map(|(id, by)| (id.clone(), by.as_str().unwrap_or_default().to_owned()))
            .collect();
        for row in rows.iter().filter_map(Value::as_object) {
            let id = json::string(row, "agent_id");
            if !id.is_empty() && !matches!(row.get("archived_at"), None | Some(Value::Null)) {
                links.insert(id, json::string(row, "parent_agent_id"));
            }
        }
        let changed = links != self.archived_links;
        self.archived_links = links;
        changed
    }

    pub fn find_by_agent_id(&self, agent_id: &str) -> Option<&Agent> {
        (!agent_id.is_empty())
            .then(|| self.agents.iter().find(|a| a.agent_id == agent_id))
            .flatten()
    }

    /// Helpers listed under `agent_id`, in list order.
    pub fn helpers_of(&self, agent_id: &str) -> Vec<&Agent> {
        if agent_id.is_empty() {
            return Vec::new();
        }
        self.agents
            .iter()
            .filter(|a| a.is_helper() && self.listed_parent_id(a) == agent_id)
            .collect()
    }

    pub(super) fn running_map(&self, agents: &[Agent]) -> HashMap<String, i32> {
        let mut running: HashMap<String, i32> = HashMap::new();
        for agent in agents.iter().filter(|a| a.helper_running()) {
            *running
                .entry(self.listed_parent_id(agent).to_owned())
                .or_default() += 1;
        }
        running
    }

    pub(super) fn recount_helpers(&mut self) {
        let running = self.running_map(&self.agents);
        if running == self.running_helpers_by_parent {
            return;
        }
        let touched: HashSet<String> = running
            .keys()
            .chain(self.running_helpers_by_parent.keys())
            .cloned()
            .collect();
        self.running_helpers_by_parent = running;
        for row in 0..self.agents.len() {
            if touched.contains(&self.agents[row].agent_id) {
                self.notify_row(row, &[Role::RunningChildren, Role::ProcessCount]);
            }
        }
    }

    /// Running helpers: the Host's `running_children`, or the helpers visible
    /// in this list when that is larger (or the Host predates the field).
    pub fn running_children(&self, agent: &Agent) -> i32 {
        if agent.agent_id.is_empty() {
            return agent.running_children;
        }
        agent.running_children.max(
            self.running_helpers_by_parent
                .get(&agent.agent_id)
                .copied()
                .unwrap_or(0),
        )
    }
}
