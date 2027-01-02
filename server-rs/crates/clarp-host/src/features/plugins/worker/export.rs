use super::*;

impl Memory {
    pub(in super::super) fn personal_export(
        &mut self,
        app: &App,
        options: &BTreeMap<String, Value>,
        since: i64,
    ) -> Value {
        self.narrow(app, options);
        let count = self.held_count();
        let mut withheld = self.has_withheld();
        self.withheld_notebooks.clear();
        self.wakes.retain(|_, wake| !wake.held);
        if let Some(timers) = self.legacy.as_object_mut() {
            timers.retain(|key, timer| {
                let keep = timer["to"]
                    .as_str()
                    .and_then(|id| app.member(id))
                    .is_some_and(|m| eligible(app, &m, options));
                if !keep {
                    self.closed.remove(key);
                    withheld = true;
                }
                keep
            });
        }
        let mut answer = self.export(app, since);
        answer["withheld"] = json!(withheld);
        answer["held_notebooks"] = json!(count);
        answer
    }
    pub(in super::super) fn export(&self, app: &App, since: i64) -> Value {
        let mut cursors = BTreeMap::new();
        for m in &app.fleet.directory().members {
            if let Some(value) = self.cursors.get(&m.record.conversation_id) {
                cursors.insert(m.record.session.clone(), *value);
            }
        }
        json!({"notebook":self.notebook,"withheld_notebooks":self.withheld_notebooks,
            "state":{"since_ms":since,"cursors":cursors,"timers":self.legacy,"pending":null},
            "conversation_cursors":self.cursors,"pending_wakes":self.wakes,"closed":self.closed,"refusals":self.refusals})
    }
}
