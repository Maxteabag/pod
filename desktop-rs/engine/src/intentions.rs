//! Live Intentions state per Host, SSE live refresh, filter/search state,
//! and accountability mutations (`PUT /intentions/{id}`, `DELETE /intentions/{id}`,
//! `POST /intentions/promote`, `POST /intentions/merge`).

use std::time::{Duration, Instant};

use clarp_core::intentions::{
    self, IntentionFilter, IntentionItem, IntentionStatus, IntentionsPayload, IntentionsSummary,
};
use clarp_core::json::Object;
use clarp_core::modules::ClarpModule;
use clarp_core::tr;
use clarp_net::SseSignal;
use serde_json::{Value, json};

use crate::{Change, Engine, Message};

/// Coalescing interval for SSE-triggered `/intentions` refreshes while the
/// Intentions surface is open.
const INTENTIONS_WATCHING_SSE_MIN_INTERVAL: Duration = Duration::from_secs(3);
/// Coalescing interval for dedicated intention SSE events while the Intentions
/// surface is hidden (keeps the nav-rail attention badge updated without burst
/// refetching).
const INTENTIONS_BACKGROUND_SSE_MIN_INTERVAL: Duration = Duration::from_secs(15);

#[derive(Default)]
pub(crate) struct Intentions {
    payload: IntentionsPayload,
    filter: IntentionFilter,
    kind: Option<bool>,
    query: String,
    selected_id: String,
    loading: bool,
    mutating: bool,
    error: String,
    notice: String,
    evidence_gate_id: String,
    evidence_gate_message: String,
    generation: u64,
    loaded: bool,
    endpoint_host: String,
    include_uncaptured: bool,
    watching: bool,
    last_loaded: Option<Instant>,
    sse_reload_scheduled: bool,
    sse_dirty: bool,
}

impl Intentions {
    fn reset_for_host(&mut self, host: &str) {
        self.payload = IntentionsPayload::default();
        self.kind = None;
        self.filter = IntentionFilter::default();
        self.selected_id.clear();
        self.loading = false;
        self.mutating = false;
        self.error.clear();
        self.notice.clear();
        self.evidence_gate_id.clear();
        self.evidence_gate_message.clear();
        self.generation += 1;
        self.loaded = false;
        self.endpoint_host = host.to_owned();
        self.last_loaded = None;
        self.sse_reload_scheduled = false;
        self.sse_dirty = false;
    }
}

impl Engine {
    /// The connection is replaced: what was asked on it is never answered.
    pub(crate) fn settle_intentions(&mut self) {
        let list = &mut self.intentions;
        if !list.loading && !list.mutating {
            return;
        }
        // A list that never came is asked for once connected, like a stale one.
        list.loaded |= list.loading;
        list.loading = false;
        list.generation += 1;
        if std::mem::take(&mut list.mutating) {
            // i18n: an action whose answer was lost with the connection
            self.outage.unanswered = tr!("Connection interrupted. Check the result before retrying.");
        }
        self.changes.push(Change::Intentions);
    }

    /// Another Host: its intentions are read once it is connected, where the
    /// last one's were in use.
    pub(crate) fn forget_intentions(&mut self) {
        let used = self.intentions.loaded;
        self.intentions.reset_for_host("");
        self.intentions.loaded = used;
        self.changes.push(Change::Intentions);
    }

    // ---- queries ---------------------------------------------------------

    pub fn intentions(&self) -> &[IntentionItem] {
        &self.intentions.payload.items
    }

    pub fn uncaptured_intentions(&self) -> &[IntentionItem] {
        &self.intentions.payload.uncaptured_activity
    }

    pub fn intentions_summary(&self) -> &IntentionsSummary {
        &self.intentions.payload.summary
    }

    pub fn intentions_kind(&self) -> &'static str {
        match self.intentions.kind {
            Some(true) => "question",
            Some(false) => "task",
            None => "all",
        }
    }

    pub fn intentions_kind_summary(&self) -> IntentionsSummary {
        let Some(question) = self.intentions.kind else {
            return self.intentions_summary().clone();
        };
        IntentionsSummary::from_items(
            self.intentions()
                .iter()
                .filter(|item| item.question == question),
            if question {
                0
            } else {
                self.intentions_summary().uncaptured_count
            },
        )
    }

    pub fn set_intentions_kind(&mut self, kind: &str) {
        let next = match kind {
            "question" => Some(true),
            "task" => Some(false),
            _ => None,
        };
        if self.intentions.kind != next {
            self.intentions.kind = next;
            self.select_intention("");
            self.changes.push(Change::Intentions);
        }
    }

    pub fn intentions_filter(&self) -> IntentionFilter {
        self.intentions.filter
    }

    pub fn intentions_query(&self) -> &str {
        &self.intentions.query
    }

    pub fn selected_intention_id(&self) -> &str {
        &self.intentions.selected_id
    }

    pub fn selected_intention(&self) -> Option<&IntentionItem> {
        let id = self.intentions.selected_id.as_str();
        if id.is_empty() {
            return None;
        }
        self.intentions
            .payload
            .items
            .iter()
            .chain(self.intentions.payload.uncaptured_activity.iter())
            .find(|item| item.id == id)
    }

    pub fn filtered_intentions(&self) -> Vec<&IntentionItem> {
        let filter = self.intentions.filter;
        let query = self.intentions.query.as_str();
        self.intentions
            .payload
            .items
            .iter()
            .filter(|item| {
                self.intentions
                    .kind
                    .is_none_or(|question| question == item.question)
            })
            .filter(|item| filter.matches(item) && item.matches_query(query))
            .collect()
    }

    pub fn filtered_uncaptured_intentions(&self) -> Vec<&IntentionItem> {
        if self.intentions.kind == Some(true) {
            return Vec::new();
        }
        let filter = self.intentions.filter;
        let query = self.intentions.query.as_str();
        self.intentions
            .payload
            .uncaptured_activity
            .iter()
            .filter(|item| {
                (filter == IntentionFilter::All || filter.matches(item)) && item.matches_query(query)
            })
            .collect()
    }

    pub fn intentions_loading(&self) -> bool {
        self.intentions.loading
    }

    pub fn intentions_mutating(&self) -> bool {
        self.intentions.mutating
    }

    pub fn intentions_error(&self) -> &str {
        &self.intentions.error
    }

    pub fn intentions_notice(&self) -> &str {
        &self.intentions.notice
    }

    pub fn intentions_evidence_gate(&self) -> Option<(&str, &str)> {
        if self.intentions.evidence_gate_id.is_empty() {
            None
        } else {
            Some((
                &self.intentions.evidence_gate_id,
                &self.intentions.evidence_gate_message,
            ))
        }
    }

    pub fn intentions_attention_count(&self) -> usize {
        self.intentions.payload.summary.attention
    }

    // ---- commands --------------------------------------------------------

    pub fn load_intentions(&mut self) {
        if !self.module_enabled(ClarpModule::Intentions) {
            if self.intentions.loading || !self.intentions.payload.items.is_empty() || !self.intentions.error.is_empty() {
                let host = self.base_url.clone();
                self.intentions.reset_for_host(&host);
                self.changes.push(Change::Intentions);
            }
            return;
        }
        if self.intentions.endpoint_host != self.base_url {
            let host = self.base_url.clone();
            self.intentions.reset_for_host(&host);
        }
        self.intentions.generation += 1;
        self.intentions.loading = true;
        self.intentions.last_loaded = Some(Instant::now());
        self.intentions.sse_dirty = false;
        self.intentions.error.clear();
        self.changes.push(Change::Intentions);
        self.api.list_intentions_with_options(
            &format!("intentions-list:{}", self.intentions.generation),
            self.intentions.include_uncaptured,
        );
    }

    /// Controls whether `GET /intentions` requests projected `uncaptured_activity`
    /// rows (off by default to send `?include_uncaptured=false`).
    pub fn set_intentions_include_uncaptured(&mut self, include: bool) {
        if self.intentions.include_uncaptured != include {
            self.intentions.include_uncaptured = include;
            if self.intentions.watching || include {
                self.load_intentions();
            }
        }
    }

    pub fn intentions_include_uncaptured(&self) -> bool {
        self.intentions.include_uncaptured
    }

    /// Tracks whether the Intentions surface is currently visible so background
    /// fleet SSE bursts do not repeatedly refetch `/intentions`.
    pub fn set_intentions_watching(&mut self, watching: bool) {
        self.intentions.watching = watching;
    }

    fn schedule_intentions_sse_reload(&mut self) {
        let min_interval = if self.intentions.watching {
            INTENTIONS_WATCHING_SSE_MIN_INTERVAL
        } else {
            INTENTIONS_BACKGROUND_SSE_MIN_INTERVAL
        };
        if self.intentions.loading {
            self.intentions.sse_dirty = true;
            return;
        }
        if let Some(elapsed) = self.intentions.last_loaded.map(|t| t.elapsed())
            && elapsed < min_interval
        {
            self.intentions.sse_dirty = true;
            if !self.intentions.sse_reload_scheduled {
                self.intentions.sse_reload_scheduled = true;
                self.after(min_interval - elapsed, Message::IntentionsDue);
            }
            return;
        }
        self.load_intentions();
    }

    pub(crate) fn intentions_due(&mut self) {
        self.intentions.sse_reload_scheduled = false;
        if !self.connected || !self.intentions.loaded || !self.intentions.sse_dirty {
            return;
        }
        self.schedule_intentions_sse_reload();
    }

    pub fn set_intentions_filter(&mut self, filter: IntentionFilter) {
        if self.intentions.filter != filter {
            self.intentions.filter = filter;
            self.changes.push(Change::Intentions);
        }
    }

    pub fn set_intentions_query(&mut self, query: &str) {
        if self.intentions.query != query {
            self.intentions.query = query.to_owned();
            self.changes.push(Change::Intentions);
        }
    }

    pub fn select_intention(&mut self, id: &str) {
        if self.intentions.selected_id != id {
            self.intentions.selected_id = id.to_owned();
            self.intentions.evidence_gate_id.clear();
            self.intentions.evidence_gate_message.clear();
            self.changes.push(Change::Intentions);
        }
    }

    pub fn clear_intentions_notice(&mut self) {
        if !self.intentions.notice.is_empty() {
            self.intentions.notice.clear();
            self.changes.push(Change::Intentions);
        }
    }

    pub fn clear_intentions_evidence_gate(&mut self) {
        if !self.intentions.evidence_gate_id.is_empty() {
            self.intentions.evidence_gate_id.clear();
            self.intentions.evidence_gate_message.clear();
            self.changes.push(Change::Intentions);
        }
    }

    /// Updates an intention's lifecycle status (`PUT /intentions/{id}`).
    pub fn set_intention_status(
        &mut self,
        id: &str,
        status: IntentionStatus,
        force_without_evidence: bool,
    ) {
        let id = id.trim();
        if id.is_empty() || !self.module_enabled(ClarpModule::Intentions) {
            return;
        }
        self.intentions.mutating = true;
        self.intentions.error.clear();
        self.intentions.evidence_gate_id.clear();
        self.intentions.evidence_gate_message.clear();
        self.changes.push(Change::Intentions);
        let mut body = json!({
            "status": status.as_str(),
            "actor": "user",
        });
        if force_without_evidence {
            body["force_without_evidence"] = Value::Bool(true);
        }
        let tag = format!("intentions-action:status:{id}");
        self.api.upsert_intention(&tag, id, body);
    }

    /// Marks an intention complete (`PUT /intentions/{id}` with `status = "done"`).
    pub fn complete_intention(&mut self, id: &str, force_without_evidence: bool) {
        self.set_intention_status(id, IntentionStatus::Done, force_without_evidence);
    }

    /// Dismisses an intention cleanly (`PUT /intentions/{id}` with `status = "closed"`).
    pub fn dismiss_intention(&mut self, id: &str) {
        let id = id.trim();
        if id.is_empty() || !self.module_enabled(ClarpModule::Intentions) {
            return;
        }
        self.intentions.mutating = true;
        self.intentions.error.clear();
        self.intentions.evidence_gate_id.clear();
        self.intentions.evidence_gate_message.clear();
        self.changes.push(Change::Intentions);
        let body = json!({
            "status": "closed",
            "actor": "user",
            "note": "Dismissed from desktop",
        });
        self.api
            .upsert_intention(&format!("intentions-action:dismiss:{id}"), id, body);
    }

    /// Permanently deletes a tracked intention (`DELETE /intentions/{id}`).
    pub fn delete_intention(&mut self, id: &str) {
        let id = id.trim();
        if id.is_empty() || !self.module_enabled(ClarpModule::Intentions) {
            return;
        }
        self.intentions.mutating = true;
        self.intentions.error.clear();
        self.intentions.evidence_gate_id.clear();
        self.intentions.evidence_gate_message.clear();
        self.changes.push(Change::Intentions);
        self.api
            .delete_intention(&format!("intentions-action:delete:{id}"), id);
    }

    /// Promotes an uncaptured live goal/plan into a tracked intention (`POST /intentions/promote`).
    pub fn promote_intention(&mut self, projected_id: &str, linked_plan_id: &str) {
        let projected_id = projected_id.trim();
        if projected_id.is_empty() || !self.module_enabled(ClarpModule::Intentions) {
            return;
        }
        self.intentions.mutating = true;
        self.intentions.error.clear();
        self.changes.push(Change::Intentions);
        let mut body = json!({
            "projected_id": projected_id,
            "actor": "user",
        });
        if !linked_plan_id.trim().is_empty() {
            body["linked_plan_id"] = Value::String(linked_plan_id.trim().to_owned());
        }
        self.api
            .promote_intention(&format!("intentions-action:promote:{projected_id}"), body);
    }

    /// Merges a fragment intention into a target intention (`POST /intentions/merge`).
    pub fn merge_intentions(&mut self, source_id: &str, target_id: &str) {
        let (source_id, target_id) = (source_id.trim(), target_id.trim());
        if source_id.is_empty() || target_id.is_empty() || source_id == target_id || !self.module_enabled(ClarpModule::Intentions) {
            return;
        }
        self.intentions.mutating = true;
        self.intentions.error.clear();
        self.changes.push(Change::Intentions);
        let body = json!({
            "source_id": source_id,
            "target_id": target_id,
            "actor": "user",
        });
        self.api
            .merge_intentions(&format!("intentions-action:merge:{target_id}"), body);
    }

    pub fn intentions_actions_available(&self) -> bool {
        self.server_contract.is_some_and(|version| version >= 271)
            && self.module_enabled(ClarpModule::Intentions)
    }

    pub fn intention_action(&mut self, id: &str, action: &str, target: &str) {
        if self.intentions.mutating || !self.intentions_actions_available() || id.is_empty() {
            return;
        }
        self.intentions.mutating = true;
        self.intentions.error.clear();
        self.intentions.notice.clear();
        self.changes.push(Change::Intentions);
        let path = format!("/intentions/{}/action", clarp_core::endpoint::percent_encode_segment(id));
        let mut body = json!({"action": action});
        if !target.is_empty() {
            body["target_session"] = json!(target);
        }
        self.api.post_json(&format!("intentions-action:{action}:{id}"), &path, body, None);
    }

    // ---- replies & SSE ---------------------------------------------------

    pub(crate) fn intentions_json(&mut self, tag: &str, object: &Object) -> bool {
        if let Some(generation) = tag.strip_prefix("intentions-list:") {
            if generation.parse::<u64>().ok() != Some(self.intentions.generation) {
                return true;
            }
            let payload = intentions::parse_payload(object);
            let selected = self.intentions.selected_id.clone();
            let exists = !selected.is_empty()
                && payload
                    .items
                    .iter()
                    .chain(payload.uncaptured_activity.iter())
                    .any(|item| item.id == selected);
            self.intentions.payload = payload;
            self.intentions.loading = false;
            self.intentions.loaded = true;
            self.intentions.error.clear();
            if !exists {
                self.intentions.selected_id.clear();
            }
            self.changes.push(Change::Intentions);
            if self.intentions.sse_dirty {
                self.schedule_intentions_sse_reload();
            }
            return true;
        }
        if let Some(rest) = tag.strip_prefix("intentions-action:") {
            let (kind, target) = rest.split_once(':').unwrap_or((rest, ""));
            self.intentions.mutating = false;
            self.intentions.error.clear();
            self.intentions.evidence_gate_id.clear();
            self.intentions.evidence_gate_message.clear();
            if kind == "delete" && self.intentions.selected_id == target {
                self.intentions.selected_id.clear();
            } else if matches!(kind, "promote" | "merge")
                && let Some(new_id) = object.get("id").and_then(Value::as_str)
                && !new_id.is_empty()
            {
                self.intentions.selected_id = new_id.to_owned();
            }
            self.intentions.notice = match kind {
                // i18n: Intentions, notice after a follow-up message was sent; {0} is the agent's name
                "resume" | "reask" => {
                    match object.get("dispatched_session").and_then(Value::as_str) {
                        Some(session) if !session.is_empty() => {
                            tr!("Follow-up sent to {0}", self.chat_name(session))
                        }
                        // i18n: Intentions, notice after a follow-up message was sent
                        _ => tr!("Follow-up sent"),
                    }
                }
                // i18n: Intentions, notice after the user dismissed a request
                "dismiss" => tr!("Intention dismissed"),
                // i18n: Intentions, notice after the user deleted a request
                "delete" => tr!("Intention deleted"),
                // i18n: Intentions, notice after work found in a chat was added to the list
                "promote" => tr!("Added to your intentions"),
                // i18n: Intentions, notice after two requests became one
                "merge" => tr!("Intentions merged"),
                // i18n: Intentions, notice after a request was changed
                _ => tr!("Intention updated"),
            };
            self.changes.push(Change::Intentions);
            self.load_intentions();
            return true;
        }
        false
    }

    pub(crate) fn intentions_failure(
        &mut self,
        tag: &str,
        message: &str,
        status: u16,
        detail: &str,
    ) -> bool {
        if let Some(generation) = tag.strip_prefix("intentions-list:") {
            if generation.parse::<u64>().ok() != Some(self.intentions.generation) {
                return true;
            }
            self.intentions.loading = false;
            self.intentions.error = clarp_core::failure_text::list(detail, status);
            self.changes.push(Change::Intentions);
            return true;
        }
        if let Some(rest) = tag.strip_prefix("intentions-action:") {
            let (_kind, target) = rest.split_once(':').unwrap_or((rest, ""));
            self.intentions.mutating = false;
            if intentions::is_evidence_required_error(status, message)
                || intentions::is_evidence_required_error(status, detail)
            {
                self.intentions.evidence_gate_id = target.to_owned();
                self.intentions.evidence_gate_message =
                    // i18n: Intentions, question shown when the user marks something done and nothing shows the result yet
                    tr!("Nothing here shows the result yet. Mark it done anyway?");
            } else {
                self.intentions.error = detail.to_owned();
            }
            self.changes.push(Change::Intentions);
            return true;
        }
        false
    }

    pub(crate) fn intentions_sse(&mut self, signal: &SseSignal) {
        if !self.active_sse_event_kinds().contains("intention-updated") {
            return;
        }
        match signal {
            SseSignal::Connected(true) => {
                // Another Host's go when its list is asked for.
                if self.intentions.watching && self.intentions.loaded && !self.intentions.loading {
                    self.load_intentions();
                }
            }
            SseSignal::Event(event) => {
                if !self.intentions.loaded {
                    return;
                }
                let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
                let dedicated = matches!(
                    kind,
                    "intentions-updated"
                        | "intention-updated"
                        | "goal-updated"
                        | "plan-updated"
                );
                let visible_fleet_event = self.intentions.watching
                    && matches!(kind, "artifact-updated" | "message-sent" | "turn-completed");
                if dedicated || visible_fleet_event {
                    self.schedule_intentions_sse_reload();
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clarp_core::settings::Settings;
    use crate::Config;

    fn test_engine() -> Engine {
        Engine::new(
            Config {
                base_url: "http://127.0.0.1:1".into(),
                token: String::new(),
                settings: Settings::in_memory(),
                workspace_store: None,
                keyring: false,
                transcript_cache: None,
                form_events: None,
            },
            || {},
        )
        .expect("engine")
    }

    #[test]
    fn intentions_kind_and_status_filters_compose() {
        let mut engine = test_engine();
        engine.intentions.payload = intentions::parse_payload(json!({
            "items":[
                {"id":"t","title":"Build","status":"active"},
                {"id":"q","kind":"question","title":"Why?","status":"possibly_dropped"},
                {"id":"a","kind":"question","title":"Who?","status":"verified_done","answer":"Janitor"}
            ],
            "uncaptured_activity":[{"id":"u","title":"Plan"}]
        }).as_object().unwrap());
        assert_eq!(engine.filtered_intentions().len(), 2);
        engine.set_intentions_kind("question");
        engine.set_intentions_filter(IntentionFilter::NeedsCheck);
        assert_eq!(engine.filtered_intentions()[0].id, "q");
        assert_eq!(engine.intentions_kind_summary().attention, 1);
        assert_eq!(engine.intentions_kind_summary().total, 2);
        engine.set_intentions_filter(IntentionFilter::All);
        assert!(engine.filtered_uncaptured_intentions().is_empty());
        engine.set_intentions_filter(IntentionFilter::Done);
        engine.set_intentions_query("janitor");
        assert_eq!(engine.filtered_intentions()[0].id, "a");
        engine.set_intentions_query("");
        engine.set_intentions_kind("task");
        engine.set_intentions_filter(IntentionFilter::All);
        assert_eq!(engine.filtered_intentions()[0].id, "t");
        assert_eq!(engine.intentions_attention_count(), 1);
    }

    #[test]
    fn a_replaced_connection_leaves_nothing_under_way() {
        let mut engine = test_engine();
        engine.set_intentions_watching(true);
        engine.load_intentions();
        engine.dismiss_intention("one");
        assert!(engine.intentions_loading() && engine.intentions_mutating());
        engine.settle_intentions();
        assert!(!engine.intentions_loading() && !engine.intentions_mutating());
        assert!(engine.outage.unanswered.contains("interrupted"));
        engine.intentions_sse(&SseSignal::Connected(true));
        assert!(engine.intentions_loading(), "the list is asked for again");

        engine.settle_intentions();
        engine.intentions.payload.items = vec![IntentionItem::default()];
        engine.forget_intentions();
        assert!(engine.intentions().is_empty());
        engine.intentions_sse(&SseSignal::Connected(true));
        assert!(engine.intentions_loading(), "and another Host's too");
    }

    #[test]
    fn intentions_reply_filtering_selection_and_evidence_gate() {
        let mut engine = test_engine();
        engine.intentions.generation = 1;
        let payload = json!({
            "items": [
                {
                    "id": "int-1",
                    "title": "Fix desktop parity",
                    "status": "active",
                    "owner_session": "builder-agent",
                    "owner_name": "Builder",
                    "checkpoint": "In progress",
                    "source_prompts": ["Bring desktop up to parity"],
                    "updated_at": 200
                },
                {
                    "id": "int-2",
                    "title": "Shipped feature",
                    "status": "done",
                    "evidence": [{"kind": "commit", "label": "deadbeef", "target": "deadbeef"}],
                    "updated_at": 100
                }
            ],
            "uncaptured_activity": [],
            "updated_at": 300
        });
        assert!(engine.intentions_json("intentions-list:1", payload.as_object().unwrap()));
        assert_eq!(engine.intentions().len(), 2);
        assert_eq!(engine.filtered_intentions().len(), 1);
        assert_eq!(engine.filtered_intentions()[0].id, "int-1");

        engine.set_intentions_filter(IntentionFilter::Done);
        assert_eq!(engine.filtered_intentions().len(), 1);
        assert_eq!(engine.filtered_intentions()[0].id, "int-2");

        engine.set_intentions_filter(IntentionFilter::All);
        assert_eq!(engine.filtered_intentions().len(), 2);

        engine.select_intention("int-1");
        assert_eq!(engine.selected_intention().map(|i| i.id.as_str()), Some("int-1"));

        // Evidence-required 400 surfaces gate instead of generic error.
        assert!(engine.intentions_failure(
            "intentions-action:status:int-1",
            r#"{"error":"evidence_required"}"#,
            400,
            "evidence_required (HTTP 400)",
        ));
        assert_eq!(engine.intentions_evidence_gate().map(|(id, _)| id), Some("int-1"));
        assert!(engine.intentions_error().is_empty());
    }
}
