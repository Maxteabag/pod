//! A decision and its optional subject belong to the same Host.
use super::*;

pub(super) fn decision_target(row: &Value) -> Option<&str> {
    let about = row.get("about")?;
    let id = about["id"].as_str()?;
    (about["kind"] == "recording"
        && id.starts_with("rec_")
        && id.len() > 4
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-')))
    .then_some(id)
}

impl Engine {
    pub(crate) fn refresh_decision_recordings(&mut self, changed: bool) {
        let ids: HashSet<_> = self
            .updates
            .attention_items
            .iter()
            .filter_map(decision_target)
            .map(str::to_owned)
            .collect();
        self.updates
            .decision_recordings
            .retain(|id, _| ids.contains(id));
        self.updates
            .recording_reads
            .retain(|id, _| ids.contains(id));
        for id in ids {
            if !changed
                && (self.updates.decision_recordings.contains_key(&id)
                    || self.updates.recording_reads.contains_key(&id))
            {
                continue;
            }
            let tag = format!("decision-recording:{}:{id}", uuid::Uuid::new_v4());
            self.api.get(
                &self.updates.artifact_tag(&tag),
                &format!("/recordings/{id}"),
                &[],
            );
            self.updates.recording_reads.insert(id, tag);
        }
    }

    pub(super) fn finish_decision_recording(&mut self, tag: &str, result: Option<&Object>) -> bool {
        let Some((_, id)) = tag
            .strip_prefix("decision-recording:")
            .and_then(|key| key.split_once(':'))
        else {
            return false;
        };
        if self.updates.recording_reads.get(id).map(String::as_str) == Some(tag) {
            self.updates.recording_reads.remove(id);
            let title = result
                .filter(|row| row.get("id").and_then(Value::as_str) == Some(id))
                .and_then(|row| row.get("title")?.as_str())
                .unwrap_or_default()
                .to_string();
            if self.updates.decision_recordings.get(id) != Some(&title) {
                self.updates
                    .decision_recordings
                    .insert(id.to_owned(), title);
                self.changes.push(Change::Updates);
            }
        }
        true
    }

    pub fn decision_recording(&self, session: &str, decision: &str) -> Option<(String, String)> {
        on_peer!(self.peer_ref(session), |engine, local| engine
            .decision_recording(local, decision));
        let row = self.updates.attention_items.iter().find(|row| {
            row["session"] == session
                && row["decision_id"] == decision
                && self.matches_item_owner(session, row)
        })?;
        let id = decision_target(row)?;
        let title = self
            .updates
            .decision_recordings
            .get(id)
            .filter(|t| !t.is_empty())?;
        Some((id.to_owned(), title.clone()))
    }

    pub fn janitor_questions(&self, session: &str) -> Vec<&Value> {
        if !self.roster().find(session).is_some_and(|a| a.janitor) {
            return Vec::new();
        }
        self.attention_items()
            .iter()
            .filter(|row| {
                row["session"] == session
                    && self.matches_item_owner(session, row)
                    && row["decision_id"].as_str().is_some_and(|id| !id.is_empty())
            })
            .collect()
    }

    pub fn answer_attention(
        &mut self,
        session: &str,
        decision: &str,
        revision: i64,
        kind: &str,
        answer: &str,
    ) {
        on_peer!(self.peer_mut(session), |engine, local| engine
            .answer_attention(local, decision, revision, kind, answer));
        let Some(row) = self.updates.attention_items.iter().find(|row| {
            row["session"] == session
                && row["decision_id"] == decision
                && row["revision"] == revision
                && self.matches_item_owner(session, row)
        }) else {
            return;
        };
        let artifact = row["artifact_id"].as_str().unwrap_or_default().to_owned();
        let (action, body) = match kind {
            "dismiss" => ("dismiss", json!({})),
            "choice" if matches!(answer, "accepted" | "rejected") => {
                ("resolve", json!({"choice":answer}))
            }
            "option" => ("resolve", json!({"answer":{"option_id":answer}})),
            "text" if !answer.trim().is_empty() => {
                ("resolve", json!({"answer":{"text":answer.trim()}}))
            }
            _ => return,
        };
        self.send_local_decision(&artifact, decision, action, body, revision);
    }
}
