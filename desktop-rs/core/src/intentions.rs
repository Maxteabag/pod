//! First-class saved user intentions (`GET /intentions`, `PUT /intentions/{id}`,
//! `DELETE /intentions/{id}`, `POST /intentions/merge`, `POST /intentions/promote`).
//!
//! Lenient wire parsing, canonical status normalization, real-progress resolution
//! (never fabricated from status), filtering, and deterministic sort order matching
//! the Host and iOS client.

use serde_json::Value;

use crate::json::{self, Object};

/// Canonical lifecycle status for a saved user intention or projected activity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum IntentionStatus {
    #[default]
    Captured,
    Triaged,
    Active,
    Verify,
    /// The agent needs an answer from the user.
    WaitingOnYou,
    /// Nothing has happened on it for a while: it may have been forgotten.
    PossiblyDropped,
    Blocked,
    Done,
    Closed,
    Dismissed,
}

impl IntentionStatus {
    /// Normalizes canonical and legacy/alias status strings from the Host.
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "captured" | "open" | "new" | "inbox" | "queued" | "pending" => Self::Captured,
            "triaged" | "triage" | "planned" | "assigned" => Self::Triaged,
            "active" | "partial" | "in_progress" | "in-progress" | "running" | "working" => {
                Self::Active
            }
            "verify" | "verifying" | "review" | "in_review" | "in-review" => Self::Verify,
            "waiting_on_you" => Self::WaitingOnYou,
            "possibly_dropped" => Self::PossiblyDropped,
            "blocked" | "paused" | "failed" | "limited" | "usage_limited" | "budget_limited" => {
                Self::Blocked
            }
            "verified_done"
            | "done"
            | "completed"
            | "complete"
            | "answered"
            | "closed_with_evidence" => Self::Done,
            "closed" | "closed_superseded" | "superseded" | "cancelled" | "canceled" | "merged" => {
                Self::Closed
            }
            "dismissed" => Self::Dismissed,
            _ => Self::Captured,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Captured => "captured",
            Self::Triaged => "triaged",
            Self::Active => "active",
            Self::Verify => "verify",
            Self::WaitingOnYou => "waiting_on_you",
            Self::PossiblyDropped => "possibly_dropped",
            Self::Blocked => "blocked",
            Self::Done => "done",
            Self::Closed => "closed",
            Self::Dismissed => "dismissed",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Captured => "Captured",
            Self::Triaged => "Triaged",
            Self::Active => "Active",
            Self::Verify => "Verify",
            Self::WaitingOnYou => "Waiting for you",
            Self::PossiblyDropped => "Maybe dropped",
            Self::Blocked => "Blocked",
            Self::Done => "Done",
            Self::Closed => "Closed",
            Self::Dismissed => "Dismissed",
        }
    }

    /// Sort priority matching the Host: what is stuck or waits for the user first, finished last.
    pub const fn sort_rank(self) -> u8 {
        match self {
            Self::Blocked | Self::WaitingOnYou | Self::PossiblyDropped => 0,
            Self::Verify => 1,
            Self::Active => 2,
            Self::Triaged => 3,
            Self::Captured => 4,
            Self::Done => 5,
            Self::Closed => 6,
            Self::Dismissed => 7,
        }
    }

    pub const fn is_finished(self) -> bool {
        matches!(self, Self::Done | Self::Closed | Self::Dismissed)
    }

    /// Open work that does not move on until the user looks at it.
    pub const fn needs_attention(self) -> bool {
        matches!(
            self,
            Self::Blocked | Self::WaitingOnYou | Self::PossiblyDropped | Self::Verify
        )
    }

    /// Visual tone token for UI badges (`"danger"`, `"warning"`, `"accent"`, `"success"`, `"muted"`).
    pub const fn tone(self) -> &'static str {
        match self {
            Self::Blocked => "danger",
            Self::Verify | Self::WaitingOnYou | Self::PossiblyDropped => "warning",
            Self::Active | Self::Triaged => "accent",
            Self::Done => "success",
            Self::Captured | Self::Closed | Self::Dismissed => "muted",
        }
    }
}

/// Filter tabs on the Intentions screen (`Active` / `Needs check` / `All` / `Done`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum IntentionFilter {
    #[default]
    Active,
    NeedsCheck,
    Blocked,
    Unanswered,
    All,
    Done,
}

impl IntentionFilter {
    pub const ALL: [Self; 6] = [Self::Active, Self::NeedsCheck, Self::Blocked, Self::Unanswered, Self::Done, Self::All];

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "blocked" => Self::Blocked,
            "unanswered" => Self::Unanswered,
            "active" | "open" => Self::Active,
            "attention" | "needs_check" | "needs-check" | "check" => Self::NeedsCheck,
            "done" | "finished" | "closed" => Self::Done,
            "all" => Self::All,
            _ => Self::Active,
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Blocked => "blocked",
            Self::Unanswered => "unanswered",
            Self::Active => "active",
            Self::NeedsCheck => "attention",
            Self::All => "all",
            Self::Done => "done",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Blocked => "Blocked",
            Self::Unanswered => "Unanswered",
            Self::Active => "Open",
            Self::NeedsCheck => "Needs check",
            Self::All => "All",
            Self::Done => "Done",
        }
    }

    pub fn matches(self, item: &IntentionItem) -> bool {
        match self {
            Self::Blocked => item.status == IntentionStatus::Blocked,
            Self::Unanswered => item.question && !item.status.is_finished() && item.answer.trim().is_empty(),
            Self::Active => !item.status.is_finished(),
            Self::NeedsCheck => item.status.needs_attention(),
            Self::All => true,
            Self::Done => item.status.is_finished(),
        }
    }
}

/// One evidence link, commit, PR, build, screenshot, or verification note attached to an intention.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IntentionEvidence {
    pub kind: String,
    pub label: String,
    pub target: String,
}

impl IntentionEvidence {
    pub fn display_label(&self) -> &str {
        if !self.label.is_empty() {
            &self.label
        } else {
            &self.target
        }
    }

    pub fn web_url(&self) -> Option<&str> {
        let trimmed = self.target.trim();
        if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
            Some(trimmed)
        } else {
            None
        }
    }
}

/// One immutable user prompt captured at Host ingress and attached to an intention.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PromptEntry {
    pub id: String,
    pub text: String,
    pub session: String,
    pub timestamp_ms: i64,
    pub message_id: String,
}

/// One status transition event on an intention's audit trail.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StatusHistoryEntry {
    pub status: IntentionStatus,
    pub at_ms: i64,
    pub actor: String,
    pub note: String,
}

/// A tracked user intention (`source == "tracked"`) or projected live goal (`source == "projected"`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct IntentionItem {
    pub question: bool,
    pub answer: String,
    pub answer_message_id: String,
    pub id: String,
    pub title: String,
    pub summary: String,
    pub status: IntentionStatus,
    pub source: String,
    pub source_prompts: Vec<String>,
    pub prompt_entries: Vec<PromptEntry>,
    pub status_history: Vec<StatusHistoryEntry>,
    pub owner_session: String,
    pub owner_name: String,
    pub worker_sessions: Vec<String>,
    pub live_state: String,
    pub source_kind: String,
    pub live_summary: String,
    pub active_workers: usize,
    pub active_jobs: usize,
    pub progress: Option<f64>,
    pub completed_steps: usize,
    pub total_steps: usize,
    pub checkpoint: String,
    pub evidence: Vec<IntentionEvidence>,
    pub linked_plan_id: String,
    pub superseded_by: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// The chat to open and, when available, the exact row to reveal in it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IntentionChat {
    pub session: String,
    pub message_id: String,
}

impl IntentionItem {
    pub fn chat_target(&self) -> IntentionChat {
        let owner = self.owner_session.trim();
        let answer = self.answer_message_id.trim();
        if !answer.is_empty() {
            return IntentionChat { session: owner.into(), message_id: answer.into() };
        }
        // A reassigned item can still point into its original chat. Merges
        // can append older prompts, so break equal timestamps by entry order.
        if let Some(prompt) = self.prompt_entries.iter()
            .filter(|entry| !entry.message_id.trim().is_empty())
            .max_by_key(|entry| entry.timestamp_ms)
        {
            let session = prompt.session.trim();
            return IntentionChat {
                session: if session.is_empty() { owner } else { session }.into(),
                message_id: prompt.message_id.trim().into(),
            };
        }
        IntentionChat { session: owner.into(), message_id: String::new() }
    }

    pub fn is_tracked(&self) -> bool {
        self.source.is_empty() || self.source.eq_ignore_ascii_case("tracked")
    }

    pub fn is_live_working(&self) -> bool {
        !self.status.is_finished() && matches!(
            self.live_state.trim().to_ascii_lowercase().as_str(),
            "working" | "running" | "helper_working" | "job_running"
        )
    }

    /// Real progress clamped to `0.0..=1.0`, or `None` when no step counts, explicit progress,
    /// or evidenced completion exist. Never fabricates percentages from status alone.
    pub fn effective_progress(&self) -> Option<f64> {
        if self.total_steps > 0 {
            let ratio = self.completed_steps as f64 / self.total_steps as f64;
            Some(if ratio.is_nan() { 0.0 } else { ratio.clamp(0.0, 1.0) })
        } else if let Some(p) = self.progress {
            if p.is_finite() {
                Some(p.clamp(0.0, 1.0))
            } else {
                None
            }
        } else if self.status == IntentionStatus::Done
            && (!self.evidence.is_empty() || (self.question && !self.answer.trim().is_empty()))
        {
            Some(1.0)
        } else {
            None
        }
    }

    /// Unified immutable source prompts, falling back to `source_prompts` on older payloads.
    pub fn all_prompt_entries(&self) -> Vec<PromptEntry> {
        if !self.prompt_entries.is_empty() {
            return self.prompt_entries.clone();
        }
        self.source_prompts
            .iter()
            .enumerate()
            .map(|(idx, text)| PromptEntry {
                id: format!("legacy-{idx}"),
                text: text.clone(),
                session: self.owner_session.clone(),
                timestamp_ms: if self.created_at > 0 {
                    self.created_at
                } else {
                    self.updated_at
                },
                message_id: String::new(),
            })
            .collect()
    }

    pub fn matches_query(&self, query: &str) -> bool {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return true;
        }
        let has = |s: &str| s.to_ascii_lowercase().contains(&q);
        has(&self.id)
            || has(&self.title)
            || has(&self.summary)
            || has(&self.answer)
            || has(&self.checkpoint)
            || has(&self.owner_name)
            || has(&self.owner_session)
            || self.worker_sessions.iter().any(|w| has(w))
            || self.source_prompts.iter().any(|p| has(p))
            || self.prompt_entries.iter().any(|p| has(&p.text))
            || self
                .evidence
                .iter()
                .any(|e| has(&e.label) || has(&e.target) || has(&e.kind))
    }
}

/// Summary counts returned by `GET /intentions` (or computed locally as fallback).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IntentionsSummary {
    pub total: usize,
    pub captured: usize,
    pub triaged: usize,
    pub active: usize,
    pub verify: usize,
    pub waiting_on_you: usize,
    pub possibly_dropped: usize,
    pub blocked: usize,
    pub done: usize,
    pub closed: usize,
    pub dismissed: usize,
    pub in_flight: usize,
    pub attention: usize,
    pub uncaptured_count: usize,
}

impl IntentionsSummary {
    pub fn compute(items: &[IntentionItem], uncaptured_count: usize) -> Self {
        Self::from_items(items.iter(), uncaptured_count)
    }

    pub fn from_items<'a>(
        items: impl Iterator<Item = &'a IntentionItem>,
        uncaptured_count: usize,
    ) -> Self {
        let mut s = Self {
            uncaptured_count,
            ..Self::default()
        };
        for item in items {
            s.total += 1;
            match item.status {
                IntentionStatus::Captured => s.captured += 1,
                IntentionStatus::Triaged => s.triaged += 1,
                IntentionStatus::Active => s.active += 1,
                IntentionStatus::Verify => s.verify += 1,
                IntentionStatus::WaitingOnYou => s.waiting_on_you += 1,
                IntentionStatus::PossiblyDropped => s.possibly_dropped += 1,
                IntentionStatus::Blocked => s.blocked += 1,
                IntentionStatus::Done => s.done += 1,
                IntentionStatus::Closed => s.closed += 1,
                IntentionStatus::Dismissed => s.dismissed += 1,
            }
        }
        s.in_flight = s.triaged + s.active;
        s.attention = s.stuck() + s.verify;
        s
    }

    pub fn active_open_count(&self) -> usize {
        self.captured + self.triaged + self.active + self.verify + self.stuck()
    }

    /// What the Host counts as one number, `blocked`.
    fn stuck(&self) -> usize {
        self.blocked + self.waiting_on_you + self.possibly_dropped
    }

    pub fn finished_count(&self) -> usize {
        self.done + self.closed + self.dismissed
    }
}

/// Full `GET /intentions` payload.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct IntentionsPayload {
    pub items: Vec<IntentionItem>,
    pub uncaptured_activity: Vec<IntentionItem>,
    pub summary: IntentionsSummary,
    pub updated_at: i64,
}

/// Deterministic sort order matching the Host: status rank, newest `updated_at`, then `id`.
pub fn sort_items(items: &mut [IntentionItem]) {
    items.sort_by(|a, b| {
        a.status
            .sort_rank()
            .cmp(&b.status.sort_rank())
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| a.id.cmp(&b.id))
    });
}

/// Returns true when a Host 400 error body indicates the `evidence_required` completion gate.
pub fn is_evidence_required_error(status: u16, message: &str) -> bool {
    status == 400
        && (message.to_ascii_lowercase().contains("evidence_required")
            || message
                .to_ascii_lowercase()
                .contains("without attached evidence"))
}

fn string_list(object: &Object, key: &str) -> Vec<String> {
    object
        .get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn parse_evidence(value: &Value) -> Option<IntentionEvidence> {
    let obj = value.as_object()?;
    let kind = json::string(obj, "kind");
    let label = json::string(obj, "label");
    let target = json::string(obj, "target");
    if label.is_empty() && target.is_empty() {
        return None;
    }
    Some(IntentionEvidence {
        kind: if kind.is_empty() { "note".to_owned() } else { kind },
        label,
        target,
    })
}

fn parse_prompt_entry(value: &Value) -> Option<PromptEntry> {
    let obj = value.as_object()?;
    let text = json::string(obj, "text");
    if text.trim().is_empty() {
        return None;
    }
    let timestamp_ms = json::integer(obj, "timestamp_ms");
    let id = json::string(obj, "id");
    Some(PromptEntry {
        id: if id.is_empty() {
            format!("{timestamp_ms}-{}", text.chars().take(16).collect::<String>())
        } else {
            id
        },
        text,
        session: json::string(obj, "session"),
        timestamp_ms,
        message_id: json::string(obj, "message_id"),
    })
}

fn parse_status_history(value: &Value) -> Option<StatusHistoryEntry> {
    let obj = value.as_object()?;
    let raw = json::string(obj, "status");
    if raw.is_empty() {
        return None;
    }
    Some(StatusHistoryEntry {
        status: IntentionStatus::parse(&raw),
        at_ms: json::integer(obj, "at_ms"),
        actor: json::string(obj, "actor"),
        note: json::string(obj, "note"),
    })
}

/// Leniently parses a single `IntentionView` JSON object.
pub fn parse_item(value: &Value) -> Option<IntentionItem> {
    let obj = value.as_object()?;
    let id = json::string(obj, "id");
    if id.is_empty() {
        return None;
    }
    let title = json::string(obj, "title");
    let status = IntentionStatus::parse(&json::string(obj, "status"));
    let source = json::string(obj, "source");
    let source_prompts = string_list(obj, "source_prompts");
    let prompt_entries = obj
        .get("prompt_entries")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(parse_prompt_entry).collect())
        .unwrap_or_default();
    let status_history = obj
        .get("status_history")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(parse_status_history).collect())
        .unwrap_or_default();
    let evidence = obj
        .get("evidence")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(parse_evidence).collect())
        .unwrap_or_default();
    let progress = obj.get("progress").and_then(Value::as_f64);
    let completed_steps = json::integer(obj, "completed_steps").max(0) as usize;
    let total_steps = json::integer(obj, "total_steps").max(0) as usize;
    let superseded_by = obj
        .get("superseded_by")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    Some(IntentionItem {
        question: obj.get("kind").and_then(Value::as_str) == Some("question"),
        answer: json::string(obj, "answer"),
        answer_message_id: json::string(obj, "answer_message_id"),
        id: id.clone(),
        title: if title.is_empty() { id } else { title },
        summary: json::string(obj, "summary"),
        status,
        source: if source.is_empty() {
            "tracked".to_owned()
        } else {
            source
        },
        source_prompts,
        prompt_entries,
        status_history,
        owner_session: json::string(obj, "owner_session"),
        owner_name: json::string(obj, "owner_name"),
        worker_sessions: string_list(obj, "worker_sessions"),
        live_state: json::string(obj, "live_state"),
        source_kind: json::string(obj, "source_kind"),
        live_summary: json::string(obj, "live_summary"),
        active_workers: obj.get("active_workers").and_then(Value::as_array).map_or(0, Vec::len),
        active_jobs: obj.get("active_jobs").and_then(Value::as_array).map_or(0, Vec::len),
        progress,
        completed_steps,
        total_steps,
        checkpoint: json::string(obj, "checkpoint"),
        evidence,
        linked_plan_id: json::string(obj, "linked_plan_id"),
        superseded_by,
        created_at: json::integer(obj, "created_at"),
        updated_at: json::integer(obj, "updated_at"),
    })
}

/// The Host's `blocked` also counts what waits for the user and what may have been
/// dropped. The items say which is which, so the "Blocked" count matches its list.
fn parse_summary(object: &Object, items: &[IntentionItem]) -> IntentionsSummary {
    let u = |k: &str| json::integer(object, k).max(0) as usize;
    let count = |status| items.iter().filter(|item| item.status == status).count();
    let waiting_on_you = count(IntentionStatus::WaitingOnYou);
    let possibly_dropped = count(IntentionStatus::PossiblyDropped);
    IntentionsSummary {
        total: u("total"),
        captured: u("captured"),
        triaged: u("triaged"),
        active: u("active"),
        verify: u("verify"),
        waiting_on_you,
        possibly_dropped,
        blocked: u("blocked").saturating_sub(waiting_on_you + possibly_dropped),
        done: u("done"),
        closed: u("closed"),
        dismissed: u("dismissed"),
        in_flight: u("in_flight"),
        attention: u("attention"),
        uncaptured_count: u("uncaptured_count"),
    }
}

/// Leniently parses a `GET /intentions` response object (supports canonical `items` +
/// `uncaptured_activity` as well as legacy `intentions` envelopes).
pub fn parse_payload(object: &Object) -> IntentionsPayload {
    let mut items: Vec<IntentionItem> = Vec::new();
    let mut uncaptured: Vec<IntentionItem> = Vec::new();

    if let Some(arr) = object.get("items").and_then(Value::as_array) {
        items = arr.iter().filter_map(parse_item).collect();
        if let Some(unc) = object.get("uncaptured_activity").and_then(Value::as_array) {
            uncaptured = unc
                .iter()
                .filter_map(parse_item)
                .map(|mut item| {
                    if item.source.is_empty() || item.source == "tracked" {
                        item.source = "projected".to_owned();
                    }
                    item
                })
                .collect();
        }
    } else if let Some(arr) = object.get("intentions").and_then(Value::as_array) {
        for item in arr.iter().filter_map(parse_item) {
            if item.is_tracked() {
                items.push(item);
            } else {
                uncaptured.push(item);
            }
        }
    }

    sort_items(&mut items);
    sort_items(&mut uncaptured);

    let summary = object
        .get("summary")
        .and_then(Value::as_object)
        .map(|summary| parse_summary(summary, &items))
        .unwrap_or_else(|| IntentionsSummary::compute(&items, uncaptured.len()));

    IntentionsPayload {
        items,
        uncaptured_activity: uncaptured,
        summary,
        updated_at: json::integer(object, "updated_at"),
    }
}

#[cfg(test)]
mod tests;
