//! Decision reminders use the attention feed and the owning Host's revision.

use super::*;

fn shift(
    active: &mut Vec<Value>,
    snoozed: &mut Vec<Value>,
    id: &str,
    revision: i64,
    until: Option<i64>,
    updated_revision: i64,
) {
    let (source, target) = if until.is_some() {
        (active, snoozed)
    } else {
        (snoozed, active)
    };
    let locate = |rows: &[Value]| {
        rows.iter().position(|row| {
            row["decision_id"] == id
                && row["revision"]
                    .as_i64()
                    .is_some_and(|seen| seen <= revision)
        })
    };
    let set = |row: &mut Value| {
        if let Some(fields) = row.as_object_mut() {
            fields.insert("revision".into(), json!(updated_revision));
            if let Some(until) = until {
                fields.insert("snoozed_until".into(), json!(until));
            } else {
                fields.remove("snoozed_until");
            }
        }
    };
    if let Some(index) = locate(source) {
        let mut row = source.remove(index);
        set(&mut row);
        target.push(row);
    } else if let Some(index) = locate(target) {
        set(&mut target[index]);
    }
}

impl Updates {
    pub(super) fn read_attention(&mut self, object: &Object) {
        let rows = |key| {
            object
                .get(key)
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default()
        };
        let (active, snoozed) = (rows("items"), rows("snoozed_items"));
        if self.snooze_writes.is_empty()
            && self.attention_items.as_slice() == active
            && self.snoozed_items.as_slice() == snoozed
        {
            return;
        }
        let (mut active, mut snoozed) = (active.to_vec(), snoozed.to_vec());
        for (id, write) in &self.snooze_writes {
            if write.until.is_some() {
                shift(
                    &mut active,
                    &mut snoozed,
                    id,
                    write.revision,
                    write.until,
                    write.revision,
                );
            }
        }
        if self.attention_items != active || self.snoozed_items != snoozed {
            self.attention_items = active;
            self.snoozed_items = snoozed;
            self.data_version += 1;
        }
    }

    fn move_decision(
        &mut self,
        id: &str,
        revision: i64,
        until: Option<i64>,
        updated_revision: i64,
    ) {
        shift(
            &mut self.attention_items,
            &mut self.snoozed_items,
            id,
            revision,
            until,
            updated_revision,
        );
        self.data_version += 1;
    }

    pub(super) fn retire_snoozes(&mut self) {
        if self.snooze_writes.is_empty() {
            return;
        }
        for (id, write) in std::mem::take(&mut self.snooze_writes) {
            self.pending_actions.remove(&format!("decision:{id}"));
            if write.until.is_some() {
                self.move_decision(&id, write.revision, None, write.revision);
            }
            self.items_owed.insert(write.artifact_id);
        }
        self.feed(Feed::Attention).owed = Owed::User;
    }
}

impl Engine {
    pub fn can_snooze_decision(&self, session: &str) -> bool {
        self.artifact_host(session)
            .is_some_and(|owner| owner.server_info_loaded && owner.decision_snooze_offered)
    }

    pub fn decision_is_snoozed(&self, session: &str, decision: &Value) -> bool {
        let Some(owner) = self.artifact_host(session) else {
            return decision["snoozed_until"].as_i64().is_some();
        };
        let id = decision["decision_id"].as_str().unwrap_or_default();
        let revision = decision["revision"].as_i64().unwrap_or_default();
        if let Some(row) = owner
            .updates
            .snoozed_items
            .iter()
            .chain(&owner.updates.attention_items)
            .find(|row| {
                row["decision_id"] == id && row["revision"].as_i64().is_some_and(|r| r >= revision)
            })
        {
            return row["snoozed_until"].as_i64().is_some();
        }
        owner
            .updates
            .snooze_writes
            .get(id)
            .is_some_and(|write| write.until.is_some())
            || decision["snoozed_until"].as_i64().is_some()
    }

    pub fn set_decision_snooze(
        &mut self,
        session: &str,
        artifact_id: &str,
        decision_id: &str,
        revision: i64,
        duration_secs: Option<u32>,
    ) {
        if !self.can_snooze_decision(session) || decision_id.is_empty() {
            return;
        }
        match self.peer_mut(session) {
            Some(Some((owner, _))) => {
                owner.post_decision_snooze(artifact_id, decision_id, revision, duration_secs);
                self.rebuild_merged();
                self.changes.push(Change::Updates);
            }
            None => {
                self.post_decision_snooze(artifact_id, decision_id, revision, duration_secs);
                self.rebuild_merged();
            }
            Some(None) => {}
        }
    }

    fn post_decision_snooze(
        &mut self,
        artifact_id: &str,
        id: &str,
        revision: i64,
        seconds: Option<u32>,
    ) {
        let key = format!("decision:{id}");
        if self.updates.pending_actions.contains_key(&key) {
            return;
        }
        self.updates.pending_actions.insert(key, artifact_id.to_owned());
        let mut body = json!({"expected_revision": revision});
        let until =
            seconds.map(|secs| chrono::Utc::now().timestamp_millis() + i64::from(secs) * 1_000);
        if let Some(seconds) = seconds {
            body["duration_secs"] = json!(seconds);
            self.updates.move_decision(id, revision, until, revision);
        } else {
            body["clear"] = json!(true);
        }
        self.updates.snooze_writes.insert(
            id.to_owned(),
            SnoozeWrite {
                artifact_id: artifact_id.to_owned(),
                revision,
                until,
            },
        );
        self.updates.snooze_error.clear();
        self.updates
            .put_artifact_status(artifact_id.to_owned(), (tr!("Sending…"), StatusTone::Plain));
        self.changes.push(Change::Updates);
        let path = format!(
            "/decisions/{}/snooze",
            clarp_core::endpoint::percent_encode_segment(id)
        );
        self.api.post_json(
            &self.updates.artifact_tag(&format!("decision-snooze:{id}")),
            &path,
            body,
            None,
        );
    }

    pub(super) fn finish_decision_snooze(
        &mut self,
        id: &str,
        artifact: Option<&Value>,
        error: Option<&str>,
    ) {
        let Some(write) = self.updates.snooze_writes.remove(id) else {
            return;
        };
        self.updates
            .pending_actions
            .remove(&format!("decision:{id}"));
        self.updates.remove_artifact_status(&write.artifact_id);
        let decision = artifact.map(|row| &row["decision"]);
        if let Some(decision) = decision.filter(|d| d["decision_id"] == id)
            && let Some(revision) = decision["revision"].as_i64()
        {
            self.updates
                .move_decision(id, revision, decision["snoozed_until"].as_i64(), revision);
        } else {
            if write.until.is_some() {
                self.updates
                    .move_decision(id, write.revision, None, write.revision);
            }
            // i18n: error when the computer could not change a decision's reminder.
            let message = error.map_or_else(
                || tr!("Could not confirm the snooze"),
                |detail| tr!("Could not change snooze: {}", detail),
            );
            self.updates.put_artifact_status(
                write.artifact_id.clone(),
                (message.clone(), StatusTone::Danger),
            );
            self.updates.snooze_error = message;
        }
        // Earlier GETs may still contain the old revision. Start after the write.
        if self.needs_artifacts_and_attention_feed() {
            self.start_list(Feed::Attention, Instant::now());
        }
        if !write.artifact_id.is_empty() {
            self.fetch_local_artifact(&write.artifact_id);
        }
        self.rebuild_merged();
        self.changes.push(Change::Updates);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decision_snooze_optimism_follows_feed_refresh_and_stops_at_newer_revision() {
        let mut updates = Updates::default();
        let response = json!({"items": [{"decision_id": "d", "revision": 1}]});
        let response = response.as_object().unwrap();
        updates.read_attention(response);
        updates.snooze_writes.insert(
            "d".into(),
            SnoozeWrite {
                artifact_id: "card".into(),
                revision: 1,
                until: Some(86_400_000),
            },
        );
        updates.read_attention(response);
        assert!(updates.attention().is_empty());
        assert_eq!(updates.snoozed()[0]["snoozed_until"], 86_400_000);
        updates.retire_snoozes();
        assert_eq!(updates.attention().len(), 1);
        assert!(updates.snoozed().is_empty());

        let newer = json!({"items": [{"decision_id": "d", "revision": 3}]});
        updates.read_attention(newer.as_object().unwrap());
        updates.move_decision("d", 2, Some(86_400_000), 2);
        assert_eq!(updates.attention()[0]["revision"], 3);
        assert!(updates.snoozed().is_empty());
    }
}
