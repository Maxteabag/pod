use super::*;

impl Memory {
    /// An action is begun for the words of the talk's number `revision`, at its place among
    /// the actions for them: written down once however often it is asked, and never as
    /// another action.
    pub fn admission(
        &mut self,
        opened: Opened,
        (revision, index): (i64, usize),
        (tool, arguments): (&str, &Value),
        now_ms: i64,
    ) -> Result<&Begun, &'static str> {
        self.owned(opened, true)?;
        let arguments_json = python::canonical(arguments);
        let at = |row: &Begun| {
            row.thread_id == opened.thread_id
                && row.revision == revision
                && row.action_index == index
        };
        let place = match self.begun.iter().position(at) {
            Some(place) => place,
            None => {
                self.begun.push(Begun {
                    thread_id: opened.thread_id.to_string(),
                    revision,
                    action_index: index,
                    call_id: call_id(opened.thread_id, revision, index),
                    tool: tool.to_string(),
                    arguments_json: arguments_json.clone(),
                    result_json: None,
                    transcript_agent_id: None,
                    completed: false,
                    created_at: now_ms,
                    updated_at: now_ms,
                });
                let made = self.begun.len() - 1;
                self.changed.insert((BEGUN, self.begun[made].name()));
                made
            }
        };
        let row = &self.begun[place];
        if row.tool != tool || row.arguments_json != arguments_json {
            return Err(CONFLICT);
        }
        Ok(row)
    }

    /// Work is the thread's: where it is its owner's.
    pub fn link(
        &mut self,
        opened: Opened,
        operation_id: &str,
        owner_of: &dyn Fn(&str) -> Option<String>,
        now_ms: i64,
    ) -> Result<(), &'static str> {
        self.owned(opened, true)?;
        if owner_of(operation_id).as_deref() != Some(opened.owner) {
            return Err(NOT_THEIR_WORK);
        }
        let there =
            |row: &Linked| row.thread_id == opened.thread_id && row.operation_id == operation_id;
        if !self.linked.iter().any(there) {
            let linked = Linked {
                thread_id: opened.thread_id.to_string(),
                operation_id: operation_id.to_string(),
                created_at: now_ms,
            };
            self.changed.insert((LINKED, linked.name()));
            self.linked.push(linked);
        }
        Ok(())
    }

    /// The work of a thread, as the book of delegations has it, the newest first. Work is a
    /// thread's only where it is its owner's ([`Self::link`]).
    pub fn work<'a>(
        &self,
        opened: Opened,
        book: &'a [Delegation],
    ) -> Result<Vec<&'a Delegation>, &'static str> {
        self.owned(opened, false)?;
        let of_thread = |row: &&Delegation| {
            let linked = |link: &Linked| {
                link.thread_id == opened.thread_id && link.operation_id == row.delegation_id
            };
            self.linked.iter().any(linked)
        };
        let mut work: Vec<&Delegation> = book.iter().filter(of_thread).collect();
        work.sort_by(|one, other| {
            let newest = other.created_at.cmp(&one.created_at);
            newest.then_with(|| other.delegation_id.cmp(&one.delegation_id))
        });
        Ok(work)
    }

    /// The actions that were begun in a thread, in the order of their places: all of them,
    /// or those for one number of the talk.
    pub fn admissions(
        &self,
        opened: Opened,
        revision: Option<i64>,
    ) -> Result<Vec<&Begun>, &'static str> {
        self.owned(opened, false)?;
        let wanted = |row: &&Begun| {
            row.thread_id == opened.thread_id
                && revision.is_none_or(|revision| row.revision == revision)
        };
        Ok(self.begun().into_iter().filter(wanted).collect())
    }

    /// An action whose receipt was lost is ended by the work it is known to have handed on:
    /// its name is the action's own. A stop without work to take its place is never taken
    /// for done.
    pub fn reconcile(
        &mut self,
        opened: Opened,
        book: &[Delegation],
        now_ms: i64,
    ) -> Result<(), &'static str> {
        let owner_of = |operation_id: &str| {
            let found = book.iter().find(|row| row.delegation_id == operation_id);
            found.map(|row| row.owner_principal.clone())
        };
        let finish = |memory: &mut Self, row: &Begun, work: &Delegation| {
            let place = (row.revision, row.action_index);
            let result =
                json!({ "status": work.status.word(), "operation_id": work.delegation_id });
            memory.finish(opened, place, &result, &owner_of, now_ms)
        };
        let mut begun: Vec<Begun> = self
            .admissions(opened, None)?
            .into_iter()
            .cloned()
            .collect();
        // Resolve the one outstanding action before unrelated history can
        // fail to link. A previous write may have kept the receipt itself
        // but stopped before saving the updated checkpoint.
        let pending = self
            .owned(opened, false)?
            .state
            .get("pending_operation")
            .and_then(|value| serde_json::from_value::<PendingOperation>(value.clone()).ok());
        if let Some(action) = pending {
            let mut state = self.load(opened)?;
            if let Some(fields) = state.as_object_mut() {
                fields.shift_remove("pending_operation");
            }
            if let Some(at) = begun.iter().position(|row| row.call_id == action.call_id) {
                let row = begun.remove(at);
                if let Some(work) = row.handed(opened.owner, book)
                    && action.request_hash == digest(&work.request_text)
                {
                    finish(self, &row, work)?;
                    PendingOperation::recovered(&mut state, work, row.tool == "cancel_agent", book);
                }
            }
            self.save(opened, &state, now_ms)?;
        }
        for row in begun {
            if row.completed {
                let result = row.result_json.as_deref().unwrap_or("null");
                let result: Value = serde_json::from_str(result).unwrap_or(Value::Null);
                if let Some(operation_id) =
                    result["operation_id"].as_str().filter(|id| !id.is_empty())
                {
                    self.link(opened, operation_id, &owner_of, now_ms)?;
                }
                continue;
            }
            if let Some(work) = row.handed(opened.owner, book) {
                finish(self, &row, work)?;
            }
        }
        Ok(())
    }
}
