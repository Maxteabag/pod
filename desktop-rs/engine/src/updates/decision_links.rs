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

    /// Older Hosts only include a janitor's questions on the scoped artifacts
    /// page. That page remains a chat source and never adds to Updates.
    pub fn janitor_questions(&self, session: &str) -> Vec<Value> {
        if let Some(peer) = self.peer_ref(session) {
            let Some((owner, local)) = peer else {
                return Vec::new();
            };
            let mut rows = owner.janitor_questions(&local);
            for row in &mut rows {
                row["session"] = json!(session);
            }
            return rows;
        }
        if !self.roster.find(session).is_some_and(|agent| agent.janitor) {
            return Vec::new();
        }
        let mut rows: Vec<Value> = self
            .updates
            .attention_items
            .iter()
            .filter(|row| {
                row["session"] == session
                    && self.matches_item_owner(session, row)
                    && row["decision_id"].as_str().is_some_and(|id| !id.is_empty())
            })
            .cloned()
            .collect();
        if !self.janitor_decisions {
            let now = chrono::Utc::now().timestamp_millis();
            for artifact in self.janitor_publications(session) {
                let mut card = artifact["decision"].clone();
                if artifact["session"] != session
                    || !self.matches_item_owner(session, artifact)
                    || card["status"] != "pending"
                    || !artifact["archived_at"].is_null()
                    || card["snoozed_until"]
                        .as_i64()
                        .is_some_and(|until| until > now)
                    || card["expires_at"]
                        .as_i64()
                        .is_some_and(|until| until <= now)
                    || rows
                        .iter()
                        .any(|existing| existing["decision_id"] == card["decision_id"])
                {
                    continue;
                }
                for field in [
                    "agent_id",
                    "agent_name",
                    "artifact_id",
                    "session",
                    "title",
                    "summary",
                ] {
                    card[field] = artifact[field].clone();
                }
                rows.push(card);
            }
        }
        rows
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
        let inspection = if self.janitor_decisions {
            Vec::new()
        } else {
            self.janitor_questions(session)
        };
        let Some(row) = self
            .updates
            .attention_items
            .iter()
            .chain(&inspection)
            .find(|row| {
                row["session"] == session
                    && row["decision_id"] == decision
                    && row["revision"] == revision
                    && self.matches_item_owner(session, row)
            })
        else {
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
