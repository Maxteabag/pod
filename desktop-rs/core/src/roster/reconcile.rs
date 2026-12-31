//! Merge fresh and paged snapshots without undoing newer local changes.

use super::*;

impl Roster {
    pub fn apply_snapshot(&mut self, snapshot: &Object) {
        self.reconcile(snapshot, self.suppress_ops);
    }

    pub(super) fn reconcile(&mut self, snapshot: &Object, replace_once: bool) {
        self.reconcile_rows(snapshot, replace_once, false, None);
    }

    /// A later page must preserve the rows the reader has now. Replaying
    /// the original page would bring back outdated or withheld previews.
    pub fn apply_archived_page(&mut self, page: &Object, append: bool, changed_during_read: &HashSet<String>) {
        if self.archived_only {
            self.reconcile_rows(page, self.suppress_ops, append, Some(changed_during_read));
        }
    }

    /// Drop restored chats without rebuilding the others from old replies.
    pub fn retain_archived(&mut self, keep: impl Fn(&str) -> bool) {
        if !self.archived_only || self.agents.iter().all(|a| keep(&a.session)) {
            return;
        }
        let retained = self.agents.iter().filter(|a| keep(&a.session)).cloned().collect();
        self.publish_rows(retained, self.suppress_ops, false);
    }

    fn reconcile_rows(&mut self, snapshot: &Object, replace_once: bool, append: bool, changed_during_read: Option<&HashSet<String>>) {
        let was_live = self.transport_available;
        self.transport_available = true;
        // A snapshot never says the Host is updating: read after the
        // stream dropped, it is the Host back up (every row is rewritten).
        let cleared_host_updating = std::mem::take(&mut self.host_updating_down) && self.host_updating.take().is_some();
        let raw_agents = snapshot.get("agents").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
        let regrouped = !append && self.read_archived_links(snapshot, raw_agents);
        let mut next = if append { self.agents.clone() } else { Vec::with_capacity(raw_agents.len()) };
        let mut seen: HashSet<&str> = HashSet::with_capacity(raw_agents.len());
        for object in raw_agents.iter().filter_map(Value::as_object) {
            self.turn_clock |= object.contains_key("turn_started_at");
            let session = object.get("session").and_then(Value::as_str).unwrap_or_default();
            let archived = !matches!(object.get("archived_at"), None | Some(Value::Null));
            if session.is_empty() || archived != self.archived_only || (append && self.find(session).is_some()) {
                continue;
            }
            // A session is one row: a snapshot listing it twice keeps the
            // first (reordering assumes unique sessions).
            if !seen.insert(session) {
                eprintln!("Roster: the snapshot lists {session} more than once; keeping the first");
                continue;
            }
            if changed_during_read.is_some_and(|changed| changed.contains(session))
                && !json::boolean(object, "words_withheld")
                && let Some(held) = self.find(session)
                && held.agent_id == json::string(object, "agent_id")
                && held.conversation_id == json::string(object, "conversation_id")
            {
                next.push(held.clone());
                continue;
            }
            let mut agent = Agent::from_json(object);
            self.gate(&mut agent);
            if self.outgoing_ranks.get(&agent.session).is_some_and(|(_, known, _)| agent.last_activity > *known) {
                self.outgoing_ranks.remove(&agent.session);
            }
            self.keep_newer(&mut agent, json::boolean(object, "words_withheld"));
            next.push(agent);
        }

        self.publish_rows(next, replace_once, !was_live || cleared_host_updating || regrouped);
    }

    fn publish_rows(&mut self, mut next: Vec<Agent>, replace_once: bool, global_refresh: bool) {
        let rank = |session: &str, ranks: &HashMap<String, (u64, i64, i64)>| ranks.get(session).map_or(0, |r| r.0);
        next.sort_by(|left, right| {
            rank(&right.session, &self.outgoing_ranks)
                .cmp(&rank(&left.session, &self.outgoing_ranks))
                .then_with(|| right.last_activity.cmp(&left.last_activity))
                .then_with(|| name_order(display_name(left), display_name(right)))
                .then_with(|| left.session.cmp(&right.session))
        });

        // The engine consumes one change bit, not a sequence of moves.
        // Publish the sorted snapshot at once. Repeated row moves and index
        // shifts were quadratic when many workers changed rank together.
        if replace_once {
            if self.agents != next {
                let order_changed = self.agents.len() != next.len()
                    || self.agents.iter().zip(&next).any(|(a,b)| a.session != b.session);
                self.running_helpers_by_parent = self.running_map(&next);
                self.branch_index.take();
                self.agents = next;
                if order_changed {
                    self.rebuild_index();
                }
                self.changed = true;
            } else if !self.agents.is_empty() && global_refresh {
                self.running_helpers_by_parent = self.running_map(&next);
                self.changed = true;
            }
            self.outgoing_ranks.retain(|s, _| self.by_session.contains_key(s));
            return;
        }
        let desired: HashSet<&str> = next.iter().map(|a| a.session.as_str()).collect();
        self.outgoing_ranks.retain(|session, _| desired.contains(session.as_str()));
        let mut structure_changed = false;
        for row in (0..self.agents.len()).rev() {
            if !desired.contains(self.agents[row].session.as_str()) {
                self.remove_row(row);
                structure_changed = true;
            }
        }
        drop(desired);
        // Parent rows count their helpers, so the counts must be current
        // before the first row notification below reaches a view.
        let running = self.running_map(&next);
        let old_helpers = std::mem::replace(&mut self.running_helpers_by_parent, running);

        for (desired_row, agent) in next.into_iter().enumerate() {
            match self.index_of_session(&agent.session) {
                None => {
                    self.insert_row(desired_row, agent);
                    structure_changed = true;
                }
                Some(current_row) => {
                    if current_row != desired_row {
                        self.move_row(current_row, desired_row);
                        structure_changed = true;
                    }
                    let helpers_changed =
                        old_helpers.get(&agent.agent_id) != self.running_helpers_by_parent.get(&agent.agent_id);
                    if global_refresh || helpers_changed || self.agents[desired_row] != agent {
                        self.branch_index.take();
                        self.agents[desired_row] = agent;
                        self.notify_row(desired_row, &ALL_ROLES);
                    }
                }
            }
        }
        if structure_changed {
            self.changed = true;
            if !self.suppress_ops {
                self.ops.push(Op::Signal(Signal::CountChanged));
            }
        }
    }

    /// What the list holds newer than a row the Host made earlier: this
    /// desktop's unread mark, a later activity, revision, state or queue
    /// an event already brought.
    pub(super) fn keep_newer(&mut self, agent: &mut Agent, words_withheld: bool) {
        if self.find(&agent.session).is_some_and(|old| !old.agent_id.is_empty()
            && !agent.agent_id.is_empty() && old.agent_id != agent.agent_id)
        {
            // A recycled route never carries the previous owner's activity,
            // queue or locally tracked unread state to the replacement.
            self.outgoing_ranks.remove(&agent.session);
            self.pending_queue_events.remove(&agent.session);
            return;
        }
        if let Some(old) = self.find(&agent.session) {
            if agent.agent_id != old.agent_id {
                return;
            }
            agent.unread = old.unread && !agent.quiet && !agent.janitor;
            if agent.unread {
                agent.unread_count = old.unread_count;
            }
            agent.last_activity = agent.last_activity.max(old.last_activity);
            if !agent.conversation_id.is_empty()
                && agent.conversation_id == old.conversation_id
                && agent.head_revision < old.head_revision
            {
                agent.head_revision = old.head_revision;
                if !words_withheld {
                    agent.last_message = old.last_message.clone();
                    agent.last_message_preview = old.last_message_preview.clone();
                    agent.last_completed_message = old.last_completed_message.clone();
                }
            }
            let changed_chat = !old.conversation_id.is_empty() && !agent.conversation_id.is_empty()
                && old.conversation_id != agent.conversation_id;
            if !changed_chat && agent.latest_state_timestamp < old.latest_state_timestamp {
                agent.latest_state_timestamp = old.latest_state_timestamp;
                agent.latest_state = old.latest_state.clone();
                if !words_withheld {
                    agent.status_text = old.status_text.clone();
                    agent.working_with = old.working_with.clone();
                }
                agent.busy = old.busy;
                agent.turn_started_at = old.turn_started_at;
                agent.working_audience = old.working_audience.clone();
                agent.stalled_since = old.stalled_since;
                agent.stalled_action = old.stalled_action.clone();
            }
            if agent.queue_revision < old.queue_revision {
                agent.queue_revision = old.queue_revision;
                agent.queued_turn_count = old.queued_turn_count;
                agent.queue_paused = old.queue_paused;
            }
        }
        if let Some(pending) = self.pending_queue_events.remove(&agent.session)
            && !Self::other_queue_owner(agent, &pending)
        {
            let revision = json::integer(&pending, "queue_revision");
            if revision >= agent.queue_revision {
                agent.queue_revision = revision;
                agent.queued_turn_count = json::integer(&pending, "queue_depth") as i32;
                agent.queue_paused = json::boolean(&pending, "queue_paused");
            }
        }
    }
}
