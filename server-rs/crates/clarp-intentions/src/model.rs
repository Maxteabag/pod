//! The records of tracked intentions, their views and the requests that change them.

use serde::{Deserialize, Serialize};

pub const ITEMS_FILE: &str = "items.json";

/// Quick follow-up prompts to the same agent within this window attach to the
/// agent's latest still-`captured` intention rather than exploding the list.
pub const FRAGMENT_GROUP_WINDOW_MS: i64 = 180_000;

pub const EVIDENCE_REQUIRED_MSG: &str = "Cannot mark intention done without attached evidence \
    (commit, PR, build, screenshot, or verification note). Attach evidence or pass \
    force_without_evidence: true for explicit user override.";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct IntentionEvidence {
    #[serde(default = "default_evidence_kind")]
    pub kind: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub target: String,
}

pub fn default_evidence_kind() -> String {
    "note".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PromptEntry {
    pub id: String,
    pub text: String,
    #[serde(default)]
    pub session: String,
    #[serde(default)]
    pub timestamp_ms: i64,
    #[serde(default)]
    pub message_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StatusHistoryEntry {
    pub status: String,
    #[serde(default)]
    pub at_ms: i64,
    #[serde(default)]
    pub actor: String,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TrackedIntentionRecord {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source_kind: String,
    #[serde(default = "default_kind")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub answer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_at: Option<i64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub answer_message_id: String,
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default = "default_captured_status")]
    pub status: String,
    #[serde(default)]
    pub source_prompts: Vec<String>,
    #[serde(default)]
    pub prompt_entries: Vec<PromptEntry>,
    #[serde(default)]
    pub status_history: Vec<StatusHistoryEntry>,
    #[serde(default)]
    pub owner_session: String,
    #[serde(default)]
    pub owner_name: String,
    #[serde(default)]
    pub worker_sessions: Vec<String>,
    #[serde(default)]
    pub progress: Option<f64>,
    #[serde(default)]
    pub completed_steps: usize,
    #[serde(default)]
    pub total_steps: usize,
    #[serde(default)]
    pub checkpoint: String,
    #[serde(default)]
    pub evidence: Vec<IntentionEvidence>,
    #[serde(default)]
    pub linked_plan_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
}

impl Default for TrackedIntentionRecord {
    fn default() -> Self {
        Self {
            source_kind: String::new(),
            kind: default_kind(),
            answer: Default::default(),
            answered_at: Default::default(),
            answer_message_id: Default::default(),
            id: Default::default(),
            title: Default::default(),
            summary: Default::default(),
            status: Default::default(),
            source_prompts: Default::default(),
            prompt_entries: Default::default(),
            status_history: Default::default(),
            owner_session: Default::default(),
            owner_name: Default::default(),
            worker_sessions: Default::default(),
            progress: Default::default(),
            completed_steps: Default::default(),
            total_steps: Default::default(),
            checkpoint: Default::default(),
            evidence: Default::default(),
            linked_plan_id: Default::default(),
            superseded_by: Default::default(),
            created_at: Default::default(),
            updated_at: Default::default(),
        }
    }
}

pub fn default_kind() -> String {
    "task".into()
}

pub fn normalized_kind(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "task" => Some("task"),
        "question" => Some("question"),
        _ => None,
    }
}

pub fn default_captured_status() -> String {
    "captured".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IntentionLiveWorker {
    pub session: String,
    pub name: String,
    pub state: String,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IntentionLiveJob {
    pub id: String,
    pub label: String,
    pub state: String,
    pub progress: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IntentionView {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source_kind: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_workers: Vec<IntentionLiveWorker>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub active_jobs: Vec<IntentionLiveJob>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub live_summary: String,
    #[serde(default = "default_kind")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub answer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_at: Option<i64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub answer_message_id: String,
    pub id: String,
    pub title: String,
    pub summary: String,
    pub status: String,
    pub source: String,
    pub source_prompts: Vec<String>,
    pub prompt_entries: Vec<PromptEntry>,
    pub status_history: Vec<StatusHistoryEntry>,
    pub owner_session: String,
    pub owner_name: String,
    pub worker_sessions: Vec<String>,
    pub live_state: String,
    pub progress: Option<f64>,
    pub completed_steps: usize,
    pub total_steps: usize,
    pub checkpoint: String,
    pub evidence: Vec<IntentionEvidence>,
    pub linked_plan_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct IntentionsSummary {
    pub total: usize,
    pub captured: usize,
    pub triaged: usize,
    pub active: usize,
    pub verify: usize,
    pub blocked: usize,
    pub done: usize,
    pub closed: usize,
    pub in_flight: usize,
    pub attention: usize,
    pub uncaptured_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IntentionsPayload {
    #[serde(default)]
    pub by_kind: KindCounts,
    pub items: Vec<IntentionView>,
    pub uncaptured_activity: Vec<IntentionView>,
    pub summary: IntentionsSummary,
    pub updated_at: i64,
}

/// Input captured at Host prompt ingress for potential intention creation/grouping.
#[derive(Debug, Clone, Default)]
pub struct IngressCapture {
    pub text: String,
    pub session: String,
    pub owner_name: String,
    pub message_id: String,
    pub timestamp_ms: i64,
    pub is_human_user: bool,
    pub last_agent_message_was_question: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptureOutcome {
    SkippedNonHuman,
    SkippedTrivial,
    SkippedNonActionable,
    Duplicate(String),
    Appended(String),
    Created(String),
}

#[derive(Debug, Deserialize)]
pub struct RegisterSeedItem {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub prompts: Vec<String>,
    #[serde(default)]
    pub evidence_or_next_action: String,
    #[serde(default)]
    pub owner: String,
}

#[derive(Debug, Deserialize, Default)]
pub struct UpsertIntentionRequest {
    pub kind: Option<String>,
    pub answer: Option<String>,
    pub answered_at: Option<i64>,
    pub answer_message_id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub source_prompts: Option<Vec<String>>,
    #[serde(default)]
    pub prompt_entries: Option<Vec<PromptEntry>>,
    #[serde(default)]
    pub owner_session: Option<String>,
    #[serde(default)]
    pub owner_name: Option<String>,
    #[serde(default)]
    pub worker_sessions: Option<Vec<String>>,
    #[serde(default)]
    pub progress: Option<f64>,
    #[serde(default)]
    pub completed_steps: Option<usize>,
    #[serde(default)]
    pub total_steps: Option<usize>,
    #[serde(default)]
    pub checkpoint: Option<String>,
    #[serde(default)]
    pub evidence: Option<Vec<IntentionEvidence>>,
    #[serde(default)]
    pub append_evidence: Option<Vec<IntentionEvidence>>,
    #[serde(default)]
    pub linked_plan_id: Option<String>,
    #[serde(default)]
    pub actor: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub force_without_evidence: Option<bool>,
}

#[derive(Debug, Deserialize, Default)]
pub struct MergeIntentionsRequest {
    #[serde(default)]
    pub source_id: String,
    #[serde(default)]
    pub target_id: String,
    #[serde(default)]
    pub actor: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Deserialize, Default)]
pub struct PromoteIntentionRequest {
    #[serde(default)]
    pub projected_id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub owner_session: Option<String>,
    #[serde(default)]
    pub owner_name: Option<String>,
    #[serde(default)]
    pub linked_plan_id: Option<String>,
    #[serde(default)]
    pub source_prompt: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub actor: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct KindCounts {
    pub task: usize,
    pub question: usize,
}
