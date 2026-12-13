//! A read of an old chat has no associated work or notification. Its receipt
//! identifies which agent's words the voice could repeat on a later call.

use super::*;

impl Begun {
    fn reads_chat(&self) -> bool {
        matches!(
            self.tool.as_str(),
            "read_agent_transcript" | "read_agent_messages"
        )
    }
}

/// The read permission covers the whole chat. Even a row labelled "user"
/// can be an incoming agent message. An empty read supplied no chat words.
fn empty_read(result: &Value) -> bool {
    result["messages"].as_array().is_some_and(Vec::is_empty)
}

impl Memory {
    /// End the action with its first answer. The owner lookup verifies
    /// any delegation the receipt links to this thread.
    pub fn finish(
        &mut self,
        opened: Opened,
        place: (i64, usize),
        result: &Value,
        owner_of: &dyn Fn(&str) -> Option<String>,
        now_ms: i64,
    ) -> Result<(), &'static str> {
        self.finish_with_source(opened, place, result, None, owner_of, now_ms)
    }

    /// Keep the source with the first receipt, before its words can reach the voice.
    pub fn finish_with_source(
        &mut self,
        opened: Opened,
        (revision, index): (i64, usize),
        result: &Value,
        transcript_agent: Option<&str>,
        owner_of: &dyn Fn(&str) -> Option<String>,
        now_ms: i64,
    ) -> Result<(), &'static str> {
        self.owned(opened, true)?;
        let at = |row: &&mut Begun| {
            row.thread_id == opened.thread_id
                && row.revision == revision
                && row.action_index == index
        };
        let mut pending = self.begun.iter_mut().find(at).filter(|row| !row.completed);
        if let Some(id) = transcript_agent.filter(|_| !empty_read(result)) {
            // A stale checkpoint can reuse an action position. Never deliver
            // a new quote under a missing or already settled receipt.
            let read = pending
                .as_deref_mut()
                .filter(|row| row.reads_chat())
                .ok_or(CONFLICT)?;
            read.transcript_agent_id = Some(id.to_owned());
        }
        if let Some(row) = pending {
            row.completed = true;
            row.result_json = Some(python::canonical(result));
            row.updated_at = now_ms;
            self.changed.insert((BEGUN, row.name()));
        }
        match result["operation_id"].as_str().filter(|id| !id.is_empty()) {
            Some(operation_id) => self.link(opened, operation_id, owner_of, now_ms),
            None => Ok(()),
        }
    }

    /// Earliest turn on which each author could have been quoted. A legacy
    /// receipt's name or session may now belong to somebody else. Keep an
    /// empty ID for that uncertainty unless the read returned no messages.
    pub fn transcript_sources(&self, thread_id: &str) -> BTreeMap<String, i64> {
        let mut sources = BTreeMap::new();
        for row in &self.begun {
            if row.thread_id != thread_id || !row.completed || !row.reads_chat() {
                continue;
            }
            let id = row.transcript_agent_id.as_deref().unwrap_or_default();
            if id.is_empty()
                && row
                    .result_json
                    .as_deref()
                    .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                    .is_some_and(|result| empty_read(&result))
            {
                continue;
            }
            let first = sources.entry(id.to_owned()).or_insert(row.revision);
            *first = (*first).min(row.revision);
        }
        sources
    }

    /// A voice can repeat an earlier answer much later. Preserve turns before
    /// the first withheld read and replies from managed calls that already
    /// excluded that much history. A connection name alone proves nothing.
    pub fn withhold_transcript_quotes(
        &mut self,
        opened: Opened,
        saved: &mut Value,
        from: i64,
    ) -> Option<()> {
        let thread = self.active_mut(opened).ok()?;
        let rows = saved.get_mut("recent_conversation")?.as_array_mut()?;
        rows.retain(|row| match row["role"].as_str() {
            Some("user") => true,
            Some("assistant") => {
                row["revision"]
                    .as_i64()
                    .is_some_and(|at| (0..from).contains(&at))
                    || row["provider_session"]
                        .as_str()
                        .and_then(|id| thread.filtered_from.get(id))
                        .is_some_and(|&prior| prior <= from)
            }
            _ => false,
        });
        // Only a new direct call starts without the excluded words. Never
        // grant that property retroactively to fragments already on file.
        if !opened.connection.is_empty()
            && !fragments(&thread.state).any(|row| row["provider_session"] == opened.connection)
        {
            thread.setup_filter = Some(from);
        }
        Some(())
    }
}

fn fragments(state: &Value) -> impl Iterator<Item = &Value> {
    state["fragments"].as_array().into_iter().flatten()
}

impl Thread {
    /// Store only the filters of voices still represented in the bounded
    /// checkpoint, in the same write as their replies. Never copy the words.
    pub(super) fn keep_transcript_filters(&mut self, state: &Value) {
        if self.filtered_from.is_empty() && self.setup_filter.is_none() {
            return;
        }
        let sessions: BTreeSet<_> = fragments(state)
            .filter(|row| row["role"] == "assistant")
            .filter_map(|row| row["provider_session"].as_str())
            .collect();
        self.filtered_from
            .retain(|id, _| sessions.contains(id.as_str()));
        if let Some(from) = self.setup_filter
            && sessions.contains(self.active_connection.as_str())
        {
            self.filtered_from
                .insert(self.active_connection.clone(), from);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn open<'a>(memory: &mut Memory, connection: &'a str) -> Opened<'a> {
        let opening = Opening {
            owner: "phone",
            contact: "contact",
            thread_id: None,
            connection,
            fresh: false,
            new_id: "thread",
        };
        assert_eq!(memory.open(&opening, 1).unwrap(), "thread");
        Opened {
            thread_id: "thread",
            owner: "phone",
            connection,
        }
    }

    #[test]
    fn only_completed_chat_reads_with_possible_quotes_constrain_history() {
        let mut memory = Memory::default();
        let opened = open(&mut memory, "operator");
        let read = "read_agent_transcript";
        let args = json!({"agent":"worker"});
        let quote = json!({"messages":[{"role":"assistant","text":"reply"}]});
        for (index, tool, response) in [
            (0, read, None),
            (1, read, Some(json!({"messages":[]}))),
            (2, "list_agents", Some(json!({"agents":[]}))),
        ] {
            let place = (1, index);
            memory.admission(opened, place, (tool, &args), 1).unwrap();
            if let Some(result) = response {
                memory.finish(opened, place, &result, &|_| None, 1).unwrap();
            }
        }
        assert!(memory.transcript_sources("thread").is_empty());
        let finish = |memory: &mut Memory, place| {
            memory.finish_with_source(opened, place, &quote, Some("id"), &|_| None, 2)
        };
        assert_eq!(finish(&mut memory, (1, 1)), Err(CONFLICT));
        assert_eq!(finish(&mut memory, (2, 0)), Err(CONFLICT));
        for at in [5, 2, 4] {
            memory.admission(opened, (at, 0), (read, &args), 2).unwrap();
            finish(&mut memory, (at, 0)).unwrap();
        }
        memory.admission(opened, (6, 0), (read, &args), 3).unwrap();
        memory
            .finish(opened, (6, 0), &Value::Null, &|_| None, 3)
            .unwrap();
        assert_eq!(memory.transcript_sources("thread").get(""), Some(&6));
        // A legacy receipt has lost the origin of its incoming messages.
        let incoming = json!({"messages":[{"role":"user","text":"note"}]});
        memory.admission(opened, (3, 0), (read, &args), 3).unwrap();
        memory
            .finish(opened, (3, 0), &incoming, &|_| None, 3)
            .unwrap();
        assert_eq!(
            memory.transcript_sources("thread"),
            BTreeMap::from([("id".to_owned(), 2), (String::new(), 3)])
        );
        assert!(memory.transcript_sources("another-thread").is_empty());
    }

    #[test]
    fn a_managed_reply_only_inherits_the_exclusions_of_its_own_setup() {
        let mut memory = Memory::default();
        let earlier = open(&mut memory, "managed");
        let mut first = json!({"recent_conversation":[
            {"role":"user","text":"kept"},
            {"role":"assistant","text":"no-revision"},
            {"role":"assistant","revision":3,"text":"withheld"}
        ]});
        memory
            .withhold_transcript_quotes(earlier, &mut first, 3)
            .unwrap();
        assert_eq!(
            first["recent_conversation"],
            json!([{"role":"user","text":"kept"}])
        );
        let replies = json!([
            {"role":"assistant","revision":6,"provider_session":"managed","text":"new"},
            {"role":"assistant","revision":6,"provider_session":"personal","text":"echo"}
        ]);
        memory
            .save(earlier, &json!({"revision":6,"fragments":replies}), 2)
            .unwrap();
        let mut project = |connection: &str, from| {
            let next = open(&mut memory, connection);
            let mut saved = json!({"recent_conversation":replies});
            assert!(
                memory
                    .withhold_transcript_quotes(earlier, &mut saved, from)
                    .is_none()
            );
            memory
                .withhold_transcript_quotes(next, &mut saved, from)
                .unwrap();
            saved["recent_conversation"].take()
        };
        // The managed call may have received material from a newly
        // revoked earlier read. No session marker can excuse that.
        assert_eq!(project("stricter", 2), json!([]));
        assert_eq!(project("same", 3), json!([replies[0]]));
        assert_eq!(project("later", 4), json!([replies[0]]));
        let next = open(&mut memory, "empty");
        memory.save(next, &json!({"fragments":[]}), 3).unwrap();
        assert!(memory.threads()[0].filtered_from.is_empty());
    }
}
