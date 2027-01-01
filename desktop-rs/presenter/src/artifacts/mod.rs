//! Pure headless presenter for Artifact cards, details, hints, and history.

// i18n-screen: artifacts

mod card;
mod detail;
mod helpers;

pub use card::project_artifact_card;
pub use detail::{
    CardHintInput, goal_history_lines, has_artifact_detail, plan_outcome, project_artifact_detail, project_card_hints,
};
pub(crate) use helpers::same_words;
pub use helpers::{
    badge, card_label, clipped_cells, clock_now, countdown, epoch, file_size, host_path, https_sources,
    is_drawn_render_spec, is_report, markdown_table, number, plan_items, plan_steps_markdown,
    preview_text, relative_ok, scalar, table, text,
};

const HISTORY_SHOWN: usize = 50;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArtifactOptionVm {
    pub id: String,
    pub label: String,
    pub detail: String,
    pub recommended: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ArtifactHintVm {
    pub key: String,
    pub label: String,
    pub action: String,
    pub chosen: bool,
}

/// Pure Rust view-model for one inline Artifact card.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ArtifactCardVm {
    pub native_metrics: Vec<crate::dashboards::DashMetricTileVm>,
    pub id: String,
    pub label: String,
    pub kind: String,
    pub outcome: String,
    pub failed: bool,
    pub badge: String,
    pub badge_failed: bool,
    pub title: String,
    pub summary: String,
    pub progress: String,
    pub form: bool,
    pub browser: bool,
    pub action: String,
    pub repo: String,
    pub current: String,
    pub current_blocked: bool,
    pub progress_value: f32,
    pub progress_count: String,
    pub revision: String,
    pub release_state: String,
    pub file_info: String,
    pub media_length: String,
    pub media_seconds: i32,
    pub media_state: String,
    pub media_started: i32,
    pub media_text: String,
    pub files: String,
    pub additions: String,
    pub deletions: String,
    pub preview: String,
    pub sources: String,
    pub spec_state: String,
    pub note: String,
    pub question: String,
    pub context: String,
    pub approval: bool,
    pub options: Vec<ArtifactOptionVm>,
    pub pending: bool,
    pub chosen: i32,
    /// A request for a typed value: the card has a field, not choices.
    pub allow_custom: bool,
    pub meta: String,
    pub resolved: String,
    pub resolved_ok: bool,
    pub answer: String,
    pub delivery: String,
    pub data_note: String,
    pub head: Vec<String>,
    pub first_row: Vec<String>,
    pub rows_count: String,
    pub countdown_note: String,
    pub countdown_cancelled: bool,
    pub countdown_set: bool,
    pub countdown_at: i32,
    pub countdown_line: String,
    /// A handed-over browser that is still open, and when it closes by
    /// itself, on the cards' clock.
    pub handoff_active: bool,
    pub handoff_until: i32,
}

