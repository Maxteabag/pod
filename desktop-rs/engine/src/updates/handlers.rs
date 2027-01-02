use std::time::Instant;

use clarp_core::json::{self, Object};
use clarp_core::tr;
use clarp_core::update_feeds::{self, Patch};
use clarp_net::SseSignal;
use serde_json::{Value, json};

use crate::artifact_summary::others;
use crate::{Change, Engine, Message};
use super::{FIRST_UPDATES_DELAY, Feed, ItemRead, Owed, SavedAnswer, StatusTone};

pub(crate) fn image_change(tag: &str) -> Change {
    if tag.starts_with("transcript-image:inline:") { Change::Media } else { Change::Updates }
}

/// The card's line for an answer the computer refused. A bare 409 means the
/// question or form is not the one that was answered.
fn not_sent(detail: &str, status: u16) -> String {
    if status == 409 && detail == clarp_core::failure_text::plain("", status) {
        // i18n: card status: the answer was not sent, because the question or form was changed after it was shown
        return tr!("Not sent: this changed in the meantime. Read it again before you answer.");
    }
    // i18n: card status: the answer, decision or form was not sent; {} is the reason
    tr!("Not sent: {}", detail)
}

impl Engine {
    fn current_artifact_tag<'a>(&self, tag: &'a str) -> Option<&'a str> {
        let Some(rest) = tag.strip_prefix("artifact-scope:") else { return Some(tag) };
        let (epoch, tag) = rest.split_once(':')?;
        (epoch.parse::<u64>().ok() == Some(self.updates.host_epoch)).then_some(tag)
    }

    pub(crate) fn updates_json(&mut self, tag: &str, object: &Object) -> bool {
        let Some(tag) = self.current_artifact_tag(tag) else { return true };
        if self.finish_decision_recording(tag, Some(object)) {
            return true;
        }
        if let Some(n) = tag.strip_prefix("media-check:") {
            self.finish_media_check(n, object.get("artifact"), false);
        } else if let Some(current) = self.current_list(tag) {
            let Some(feed) = current else { return true };
            let mut stale = false;
            match feed {
                Feed::Attention => {
                    self.updates.read_attention(object);
                    self.refresh_decision_recordings(false);
                }
                Feed::Jobs => self.apply_job_list(object),
                Feed::Artifacts => {
                    stale = self.apply_artifact_list(object);
                    self.observe_media_page();
                }
            }
            self.finish_list(feed);
            if stale {
                self.request_list(feed, false);
            }
        } else if tag.starts_with("artifact-item:") {
            let Some((artifact_id, ItemRead { again, item: read, .. })) = self.updates.take_item(tag) else { return true };
            let mut item = object.get("artifact").cloned().unwrap_or(Value::Null);
            if !self.updates.plain_artifacts {
                update_feeds::flatten(&mut item);
            }
            if let Some(read) = read {
                self.put_item(artifact_id, read, Some(others::of_version(object)));
            } else if item["artifact_id"] == artifact_id {
                if !item["deleted_at"].is_null() {
                    self.remove_deleted_artifact(artifact_id);
                    return true;
                }
                self.question_card_read(artifact_id, object);
                if let Some(number) = self.version_to_ask_about(&item) {
                    self.ask_who_wrote(item, number, again);
                    return true;
                }
                self.put_item(artifact_id, item, None);
            } else {
                self.observe_media_item(artifact_id, None);
                eprintln!("Updates: artifact {artifact_id} came without an artifact; reloading the list");
                self.request_list(Feed::Artifacts, false);
            }
            if again {
                self.fetch_local_artifact(artifact_id);
            }
        } else if let Some(job_id) = tag.strip_prefix("job-detail:") {
            self.updates.put_job_detail(job_id.to_owned(), Ok(object.clone()));
            self.changes.push(Change::Processes);
        } else if let Some(action) = tag.strip_prefix("update-action:") {
            self.updates.pending_actions.remove(action);
            if let Some(job_id) = action.strip_prefix("job:") {
                // i18n: processes, outcome beside a background job after Stop: it had already ended, or it is now stopped (past participle)
                let outcome = if object.get("changed") == Some(&Value::Bool(false)) { tr!("Already stopped") } else { tr!("job" => "Stopped") };
                self.updates.put_job_outcome(job_id.to_owned(), outcome);
                self.changes.push(Change::Processes);
            }
            self.changes.push(Change::Updates);
            self.load_updates();
        } else if let Some(id) = tag.strip_prefix("decision-snooze:") {
            self.finish_decision_snooze(id, object.get("artifact"), None);
        } else if let Some(rest) = tag.strip_prefix("decision-answer:") {
            let (artifact, decision) = rest.split_once('|').unwrap_or((rest, ""));
            self.updates.pending_actions.remove(&format!("decision:{decision}"));
            self.updates.remove_artifact_status(artifact);
            if let Some(receipt) = object.get("artifact").filter(|row| row["artifact_id"] == artifact)
                && receipt["decision"]["decision_id"] == decision
                && receipt["decision"]["status"].as_str().is_some_and(|status| status != "pending")
                && let Some(revision) = receipt["decision"]["revision"].as_i64()
            {
                self.updates.attention_items.retain(|row| row["decision_id"] != decision
                    || row["artifact_id"] != artifact || row["revision"].as_i64().is_some_and(|r| r > revision));
                self.updates.data_version += 1;
                if !self.janitor_decisions && let Some(session) = receipt["session"].as_str()
                    && self.roster.find(session).is_some_and(|a| a.janitor) {
                    self.load_publications(session);
                }
            }
            self.changes.push(Change::Updates);
            self.load_updates();
        } else if let Some(artifact) = tag.strip_prefix("handoff-end:") {
            self.updates.pending_actions.remove(&format!("handoff:{artifact}"));
            self.updates.remove_artifact_status(artifact);
            self.changes.push(Change::Updates);
            self.fetch_local_artifact(artifact);
        } else if tag.starts_with("artifact-discard:") {
            let Some(artifact_id) = self.updates.take_discard(tag) else { return true };
            self.remove_deleted_artifact(artifact_id);
            self.load_updates();
        } else if let Some(rest) = tag.strip_prefix("form-submit:") {
            let mut parts = rest.splitn(3, '|');
            let (artifact, submission, version) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
            let echoed = object.get("accepted").and_then(Value::as_bool) == Some(true)
                && json::string(object, "submission_id") == submission
                && json::string(object, "artifact_id") == artifact
                && object.get("version").map(Value::to_string).as_deref() == Some(version);
            let status = if echoed {
                // i18n: card status after sending answers: the computer took them
                (tr!("Answers accepted"), StatusTone::Success)
            } else {
                // i18n: card status: refused because the computer's receipt differs from the answers sent
                (
                    tr!("Not sent: the computer's receipt did not match these answers"),
                    StatusTone::Danger,
                )
            };
            self.updates
                .put_artifact_status(artifact.to_owned(), status);
            self.changes.push(Change::Updates);
        } else if let Some(ticket) = tag.strip_prefix("save-artifact:") {
            if let Some(message_id) = self.updates.saving_answers.remove(ticket) {
                self.updates.saved_answers.push(SavedAnswer { ticket: ticket.to_owned(), message_id });
            }
            if let Some(artifact) = object.get("artifact").cloned()
                && let Some(id) = artifact.get("artifact_id").and_then(Value::as_str).map(str::to_owned)
                && !self.artifact_gone(&id)
            {
                self.patch_artifact(&id, Some(artifact));
            }
            self.request_list(Feed::Artifacts, true);
            self.changes.push(Change::Updates);
        } else {
            return false;
        }
        true
    }

    /// A conditional Updates list fetch answered `304 Not Modified`: the
    /// Host's list matches what we already hold, so skip JSON diffing and
    /// reconciliation completely.
    pub(crate) fn updates_not_modified(&mut self, tag: &str) -> bool {
        let Some(current) = self.current_list(tag) else {
            return false;
        };
        let Some(feed) = current else {
            return true;
        };
        if feed == Feed::Artifacts {
            self.updates.item_overrides.clear();
            self.updates.artifacts_not_modified += 1;
        }
        self.finish_list(feed);
        true
    }

    /// Move the original buffer through the UI-thread pump to the decoder.
    pub(crate) fn transcript_image_bytes(&mut self, tag: &str, bytes: Vec<u8>) {
        if let Some(reply) = self.transcript_images.get_mut(tag) {
            *reply = Some(Ok(bytes));
            self.changes.push(image_change(tag));
        }
    }

    /// An artifact's bytes arrived.
    pub(crate) fn updates_bytes(&mut self, tag: &str, bytes: &[u8]) -> bool {
        let Some(tag) = self.current_artifact_tag(tag) else { return true };
        let Some(key) = artifact_bytes_key(tag) else { return false };
        self.updates.put_artifact_bytes(key, Ok(bytes.to_vec()));
        self.changes.push(Change::Updates);
        true
    }

    pub(crate) fn updates_failure(&mut self, tag: &str, message: &str, status: u16, detail: &str) -> bool {
        let Some(tag) = self.current_artifact_tag(tag) else { return true };
        if self.finish_decision_recording(tag, None) {
            return true;
        }
        if tag.starts_with("transcript-image:") {
            if let Some(reply) = self.transcript_images.get_mut(tag) {
                *reply = Some(Err((detail.to_owned(), status)));
                self.changes.push(image_change(tag));
            }
            return true;
        }
        if let Some(key) = artifact_bytes_key(tag) {
            self.updates.put_artifact_bytes(key, Err(detail.to_owned()));
            self.changes.push(Change::Updates);
            return true;
        }
        if let Some(n) = tag.strip_prefix("media-check:") {
            self.finish_media_check(n, None, status == 404);
            return true;
        }
        let unsupported = update_feeds::is_unsupported_representation(status, message);
        if let Some(current) = self.current_list(tag) {
            let Some(feed) = current else { return true };
            if feed == Feed::Artifacts && unsupported && !self.updates.plain_artifacts {
                // An older Host: the full representation, at once.
                eprintln!("Updates: the Host refused representation={}; asking for full artifacts", update_feeds::FLAT_REPRESENTATION);
                self.updates.plain_artifacts = true;
                let owed = self.updates.feed(feed).owed;
                self.start_list(feed, Instant::now());
                self.updates.feed(feed).owed = owed;
                return true;
            }
            self.updates.error = clarp_core::failure_text::list(detail, status);
            if feed == Feed::Jobs {
                self.updates.jobs_error = detail.to_owned();
                self.changes.push(Change::Processes);
            }
            self.finish_list(feed);
        } else if tag.starts_with("artifact-item:") {
            let Some((artifact_id, ItemRead { mut again, item: read, .. })) = self.updates.take_item(tag) else { return true };
            if let Some(read) = read {
                // Nobody says who wrote it. Its view asks once more, and says why it can't be read.
                self.put_item(artifact_id, read, None);
            } else if status == 404 {
                self.remove_deleted_artifact(artifact_id);
                return true;
            } else if unsupported && !self.updates.plain_artifacts {
                eprintln!("Updates: the Host refused representation={} for an artifact; asking in full", update_feeds::FLAT_REPRESENTATION);
                self.updates.plain_artifacts = true;
                again = true;
            } else {
                // The list catches up instead, within its interval.
                self.observe_media_item(artifact_id, None);
                eprintln!("Updates: artifact {artifact_id} not read ({detail}); reloading the list");
                self.request_list(Feed::Artifacts, false);
            }
            if again {
                self.fetch_local_artifact(artifact_id);
            }
        } else if let Some(job_id) = tag.strip_prefix("job-detail:") {
            self.updates.put_job_detail(job_id.to_owned(), Err(detail.to_owned()));
            self.changes.push(Change::Processes);
        } else if let Some(action) = tag.strip_prefix("update-action:") {
            self.updates.pending_actions.remove(action);
            self.updates.error = detail.to_owned();
            if let Some(job_id) = action.strip_prefix("job:") {
                // i18n: processes, outcome beside a background job whose Stop failed; {} is the reason
                self.updates.put_job_outcome(job_id.to_owned(), tr!("Not stopped: {}", detail));
                self.changes.push(Change::Processes);
            }
            self.changes.push(Change::Updates);
        } else if let Some(id) = tag.strip_prefix("decision-snooze:") {
            self.finish_decision_snooze(id, None, Some(detail));
        } else if let Some(rest) = tag.strip_prefix("decision-answer:") {
            let (artifact, decision) = rest.split_once('|').unwrap_or((rest, ""));
            self.updates.pending_actions.remove(&format!("decision:{decision}"));
            self.updates.put_artifact_status(artifact.to_owned(), (not_sent(detail, status), StatusTone::Danger));
            // A different device may have answered while this card was on screen.
            if status == 409 {
                self.request_list(Feed::Attention, true);
            }
            self.changes.push(Change::Updates);
        } else if let Some(artifact) = tag.strip_prefix("handoff-end:") {
            self.updates.pending_actions.remove(&format!("handoff:{artifact}"));
            if status == 410 {
                // It ended before this was sent: the card says how.
                self.updates.remove_artifact_status(artifact);
            } else {
                self.updates.put_artifact_status(artifact.to_owned(), (not_sent(detail, status), StatusTone::Danger));
            }
            self.changes.push(Change::Updates);
            self.fetch_local_artifact(artifact);
        } else if tag.starts_with("artifact-discard:") {
            let Some(artifact_id) = self.updates.take_discard(tag) else { return true };
            // i18n: card status: the artifact could not be deleted; {} is the reason
            self.updates.put_artifact_status(artifact_id.to_owned(), (tr!("Not deleted: {}", detail), StatusTone::Danger));
            self.updates.error = detail.to_owned();
            self.changes.push(Change::Updates);
            if status == 409 {
                // Refresh the timestamp before the next confirmation.
                // The original confirmation never retries the write.
                self.fetch_local_artifact(artifact_id);
            }
        } else if let Some(rest) = tag.strip_prefix("form-submit:") {
            let artifact = rest.split('|').next().unwrap_or_default();
            self.updates.put_artifact_status(artifact.to_owned(), (not_sent(detail, status), StatusTone::Danger));
            self.changes.push(Change::Updates);
        } else if let Some(ticket) = tag.strip_prefix("save-artifact:") {
            self.updates.saving_answers.remove(ticket);
            // i18n: error banner when saving an assistant message as an artifact failed; {} is the reason
            self.report_error(&tr!("Could not save artifact: {}", detail));
            self.changes.push(Change::Updates);
        } else {
            return false;
        }
        true
    }

    /// Watches the stream; the engine's own handling runs after.
    pub(crate) fn updates_sse(&mut self, signal: &SseSignal) {
        match signal {
            SseSignal::Connected(true) => {
                // It may be a newer Host: ask for flat artifacts again.
                self.native_updated("");
                self.updates.plain_artifacts = false;
                self.after(FIRST_UPDATES_DELAY, Message::UpdatesDue);
            }
            SseSignal::Event(event) => match event.get("type").and_then(Value::as_str).unwrap_or("") {
                "background-job-updated" => {
                    // Apply the event's job at once so rows and the header
                    // change without waiting for the refetch; the list stays
                    // authoritative.
                    if self.updates.jobs.loaded() && self.updates.jobs.apply_event(event) {
                        self.jobs_changed();
                    }
                    // Attention and artifacts did not change.
                    self.request_list(Feed::Jobs, false);
                }
                "attention-updated" => {
                    if self.needs_artifacts_and_attention_feed() {
                        self.request_list(Feed::Attention, false);
                    }
                }
                // A canvas refresh also supplies the row for this Host.
                // Otherwise read just the named item whenever it is in use.
                "artifact-created" | "artifact-updated" => {
                    let id = event.get("artifact_id").and_then(Value::as_str).unwrap_or("");
                    if self.native_updated(id) {
                        return;
                    }
                    if event.get("artifact_type").and_then(Value::as_str) == Some("native_ui")
                        && self.holds_publication_artifact(id)
                    {
                        self.fetch_local_artifact(id);
                        return;
                    }
                    if !self.needs_artifacts_and_attention_feed() && !self.watches_media(id) {
                        return;
                    }
                    match id {
                        "" => self.request_list(Feed::Artifacts, false),
                        // A native detail can populate Updates before its first list.
                        id if self.updates.feeds[Feed::Artifacts as usize].generation == 0 => {
                            if self.question_popup_on(id) || self.watches_media(id) || self.has_native_row(id) {
                                self.fetch_local_artifact(id);
                            }
                        }
                        id => self.fetch_local_artifact(id),
                    }
                }
                "artifact-deleted" => {
                    let id = event.get("artifact_id").and_then(Value::as_str).unwrap_or("");
                    match id {
                        "" => self.request_list(Feed::Artifacts, false),
                        id => self.remove_deleted_artifact(id),
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }

    pub(crate) fn updates_due(&mut self) {
        if self.connected {
            self.load_updates();
        }
    }
}

/// "purpose:artifact" from an `artifact-bytes:purpose:artifact:nonce` tag.
pub(super) fn artifact_bytes_key(tag: &str) -> Option<String> {
    let rest = tag.strip_prefix("artifact-bytes:")?;
    let (key, _nonce) = rest.rsplit_once(':')?;
    Some(key.to_owned())
}

impl Engine {
    /// Dismissing an attention item neither answers it nor deletes its artifact.
    pub fn dismiss_attention(&mut self, decision_id: &str, revision: i64) {
        // Refuse an ambiguous ID across Hosts or a recycled card. The Host
        // checks the revision again when the dismissal reaches it.
        let mut matches = self.attention_items().iter().filter(|row| row["decision_id"] == decision_id);
        let Some(row) = matches.next() else { return };
        if decision_id.is_empty() || matches.next().is_some() || row["revision"] != revision {
            return;
        }
        let session = row["session"].as_str().unwrap_or_default().to_owned();
        let owner = match self.peer_mut(&session) {
            Some(Some((peer, _))) => peer,
            Some(None) => return,
            None => self,
        };
        let key = format!("decision:{decision_id}");
        if owner.updates.pending_actions.contains_key(&key) {
            return;
        }
        let path = format!("/decisions/{}/dismiss", clarp_core::endpoint::percent_encode_segment(decision_id));
        owner.updates.pending_actions.insert(key.clone(), String::new());
        owner.changes.push(Change::Updates);
        owner.api.post_json(&format!("update-action:{key}"), &path, json!({"expected_revision": revision}), None);
    }

    /// Answers a decision: `yes`/`accepted` or `no`/`rejected`, against the
    /// revision the user saw.
    pub fn resolve_decision(&mut self, decision_id: &str, choice: &str, revision: i64) {
        self.resolve_decision_held(decision_id, choice, revision, None);
    }

    /// `resolve_decision`, with the answer held `undo_ms` before it reaches
    /// the agent (Host feature `decision_undo`), so it can be taken back.
    pub(crate) fn resolve_decision_held(&mut self, decision_id: &str, choice: &str, revision: i64, undo_ms: Option<u64>) {
        on_peer!(self.owner_mut(decision_id), |engine, _local| engine.resolve_decision_held(decision_id, choice, revision, undo_ms));
        let choice = match choice {
            "yes" | "accepted" => "accepted",
            "no" | "rejected" => "rejected",
            _ => return,
        };
        let key = format!("decision:{decision_id}");
        if decision_id.is_empty() || self.updates.pending_actions.contains_key(&key) {
            return;
        }
        self.updates.pending_actions.insert(key, String::new());
        self.changes.push(Change::Updates);
        let path = format!("/decisions/{}/resolve", clarp_core::endpoint::percent_encode_segment(decision_id));
        let mut body = json!({"choice": choice, "expected_revision": revision});
        if let Some(undo_ms) = undo_ms {
            body["undo_ms"] = json!(undo_ms);
        }
        self.ask_voice(&mut body);
        self.api.post_json(&format!("update-action:decision:{decision_id}"), &path, body, None);
    }

    pub fn cancel_background_job(&mut self, job_id: &str) {
        self.cancel_background_job_run(job_id, None);
    }

    /// Stops one run of a job (iOS `cancelBackgroundJob`): with its
    /// generation the Host leaves a newer run alone (409).
    pub fn cancel_background_job_run(&mut self, job_id: &str, generation: Option<i64>) {
        let key = format!("job:{job_id}");
        if job_id.is_empty() || self.updates.pending_actions.contains_key(&key) {
            return;
        }
        self.updates.pending_actions.insert(key, String::new());
        self.updates.put_job_outcome(job_id.to_owned(), "Stopping…".into());
        self.changes.push(Change::Updates);
        self.changes.push(Change::Processes);
        let path = format!("/background-jobs/{}", clarp_core::endpoint::percent_encode_segment(job_id));
        let tag = format!("update-action:job:{job_id}");
        match generation.filter(|g| *g > 0) {
            Some(generation) => self.api.delete_json(&tag, &path, json!({"expected_generation": generation})),
            None => self.api.delete(&tag, &path),
        }
    }

    /// Reads one job's timeline and log tail (`GET /background-jobs/<id>`).
    pub fn load_job_detail(&mut self, job_id: &str) {
        if job_id.is_empty() {
            return;
        }
        let path = format!("/background-jobs/{}", clarp_core::endpoint::percent_encode_segment(job_id));
        self.api.get(&format!("job-detail:{job_id}"), &path, &[]);
    }

    // ---- replies and events ----------------------------------------------

    /// The reply's list, when it is the one in flight.
    fn current_list(&mut self, tag: &str) -> Option<Option<Feed>> {
        let rest = tag.strip_prefix("updates:")?;
        let Some((rest, epoch)) = rest.rsplit_once(':') else { return Some(None) };
        if epoch.parse::<u64>().ok() != Some(self.updates.host_epoch) {
            return Some(None);
        }
        let (name, generation) = rest.split_once(':').unwrap_or((rest, ""));
        let feed = Feed::named(name);
        let current = feed.zip(generation.parse::<u64>().ok()).filter(|(feed, generation)| {
            let state = &self.updates.feeds[*feed as usize];
            state.pending && state.generation == *generation
        });
        Some(current.map(|(feed, _)| feed))
    }

    /// A list's reload ended: what was asked for meanwhile follows.
    fn finish_list(&mut self, feed: Feed) {
        let state = self.updates.feed(feed);
        state.pending = false;
        let owed = std::mem::take(&mut state.owed);
        self.changes.push(Change::Updates);
        match owed {
            Owed::Nothing => {}
            Owed::Event => self.request_list(feed, false),
            Owed::User if feed == Feed::Artifacts => self.request_library(),
            Owed::User => self.request_list(feed, true),
        }
    }

    /// True when an item read meanwhile left it unlike the Host's.
    fn apply_artifact_list(&mut self, object: &Object) -> bool {
        let incoming = object.get("artifacts").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
        let cap = incoming.len().max(update_feeds::ARTIFACT_LIST_LIMIT);
        let overrides = std::mem::take(&mut self.updates.item_overrides);
        if overrides.is_empty() && self.updates.artifacts.as_slice() == incoming {
            self.updates.artifact_cap = cap;
            self.artifact_list_applied();
            return false;
        }
        let mut list = incoming.to_vec();
        let mut stale = false;
        // Items read after this list was asked for are newer than it,
        // unless the list has a later version of them.
        for (id, item) in overrides {
            let listed = list.iter().find(|a| a.get("artifact_id").and_then(Value::as_str) == Some(id.as_str()));
            let stamp = |a: &Value| a.get("updated_at").and_then(Value::as_i64);
            if let (Some(listed), Some(item)) = (listed, item.as_ref())
                && stamp(listed) > stamp(item)
            {
                continue;
            }
            stale |= update_feeds::patch_artifact(&mut list, &id, item, cap).needs_reload();
        }
        for item in &mut list {
            self.reconcile_native_item(item);
        }
        if self.updates.artifacts != list {
            self.updates.artifacts = list;
            self.updates.data_version += 1;
        }
        self.updates.artifact_cap = cap;
        self.artifact_list_applied();
        stale
    }

    /// A named deletion is authoritative across both lists on this Host.
    /// Patching also records a removal over any older Updates list in flight.
    pub(crate) fn remove_deleted_artifact(&mut self, id: &str) {
        self.patch_artifact(id, None);
    }

    /// An artifact that was read for an event into the list, with who had a
    /// part in it where that was said.
    fn put_item(&mut self, artifact_id: &str, item: Value, others: Option<bool>) {
        self.note_writer(&item, others);
        let item = self.summarize_item(item, others);
        self.patch_artifact(artifact_id, Some(item));
    }

    /// One artifact as the Host has it now (`None`: gone) into the list.
    pub(crate) fn patch_artifact(&mut self, artifact_id: &str, item: Option<Value>) {
        let mut item = item.filter(|row| row["deleted_at"].is_null());
        if let Some(item) = &mut item {
            if self.updates.discards.get(artifact_id).is_some_and(|d| d.tag.is_none()) {
                self.updates.discards.remove(artifact_id);
            }
            self.reconcile_native_item(item);
        } else {
            // SSE, canvas reads, item reads, hydration and discard receipts
            // all retire the same state, even for a publication-only row.
            self.updates.items_pending.remove(artifact_id);
            self.updates.items_owed.remove(artifact_id);
            self.retire_deleted_body(artifact_id);
            self.updates.discards.remove(artifact_id);
            self.updates.remove_artifact_status(artifact_id);
            self.remove_publication_artifact(artifact_id);
            if self.native_canvas.as_ref().is_some_and(|c| c.id == artifact_id) {
                self.native_canvas = None;
            }
            self.changes.push(Change::Updates);
        }
        self.observe_media_item(artifact_id, item.as_ref());
        if self.updates.feeds[Feed::Artifacts as usize].pending {
            self.updates.item_overrides.insert(artifact_id.to_owned(), item.clone());
        }
        let cap = self.updates.artifact_cap.max(update_feeds::ARTIFACT_LIST_LIMIT);
        let patch = update_feeds::patch_artifact(&mut self.updates.artifacts, artifact_id, item, cap);
        if patch != Patch::Unchanged {
            self.updates.data_version += 1;
            self.changes.push(Change::Updates);
            self.artifact_list_applied();
        }
        // The Host's list dropped its oldest item or moved the next one
        // up; only a reload says which.
        if patch.needs_reload() {
            self.request_list(Feed::Artifacts, false);
        }
    }

    fn apply_job_list(&mut self, object: &Object) {
        let incoming = object.get("jobs").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
        if !std::mem::take(&mut self.updates.jobs_error).is_empty() {
            self.changes.push(Change::Processes);
        }
        if self.updates.background_jobs.as_slice() != incoming {
            self.updates.background_jobs = incoming.to_vec();
        }
        if self.updates.jobs.apply_list(object) {
            self.jobs_changed();
        }
    }

    /// The tracker changed: roster counts follow, and views re-read processes.
    fn jobs_changed(&mut self) {
        let counts = self.updates.jobs.loaded().then(|| self.updates.jobs.counts_by_agent());
        match counts {
            Some(counts) => self.mutate_roster(|r| r.apply_live_job_counts(counts)),
            None => self.mutate_roster(|r| r.clear_live_job_counts()),
        }
        self.updates.process_revision += 1;
        self.changes.push(Change::Processes);
    }

}
